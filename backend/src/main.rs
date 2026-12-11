mod auth;
mod caddy;
mod caddyfile;
mod site_model;
mod crypto;
mod db;
mod dns;
mod docker;
mod error;
mod health;

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use serde_json::{json, Value};
use tracing::Level;
use webauthn_rs::prelude::*;

pub struct Config {
    pub caddy_admin: String,
    pub caddy_tls_addr: Option<String>,
    pub caddyfile: Option<String>,
    pub cookie_secure: bool,
    pub rp_id: String,
    pub expected_ips: Vec<IpAddr>,
    pub secret_key: Option<[u8; 32]>,
    pub docker_network: String,
    pub caddy_container: String,
    pub docker_ignore: Vec<String>,
    pub docker_allow_restart: bool,
    pub poll_interval: Duration,
    pub dns_resolvers: Vec<IpAddr>,
}

#[derive(Clone)]
pub struct AppState {
    pub db: db::Db,
    pub cfg: Arc<Config>,
    pub http: reqwest::Client,
    pub webauthn: Arc<Webauthn>,
    pub reg_states: Arc<Mutex<HashMap<i64, (PasskeyRegistration, Instant)>>>,
    pub auth_states: Arc<Mutex<HashMap<String, (DiscoverableAuthentication, Instant)>>>,
    pub certs: Arc<caddy::CertCache>,
    pub edit_lock: Arc<tokio::sync::Mutex<()>>,
    /// None when the Docker socket is unavailable.
    pub docker: Option<Arc<bollard::Docker>>,
    pub resolver: Arc<hickory_resolver::TokioAsyncResolver>,
    pub health: Arc<tokio::sync::RwLock<health::Snapshot>>,
    /// Outcome of the most recent deferred Caddy reload.
    pub last_reload: Arc<Mutex<Option<caddy::ReloadOutcome>>>,
}

fn env(k: &str, default: &str) -> String {
    std::env::var(k).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}

fn env_opt(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.is_empty())
}

fn env_list(k: &str, default: &str) -> Vec<String> {
    env(k, default).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

fn env_ips(k: &str, default: &str) -> anyhow::Result<Vec<IpAddr>> {
    env_list(k, default)
        .iter()
        .map(|s| s.parse().map_err(|e| anyhow::anyhow!("{k}: bad IP {s:?}: {e}")))
        .collect()
}

fn connect_docker() -> Option<Arc<bollard::Docker>> {
    // bollard connects lazily, so check for the default socket ourselves.
    if env_opt("DOCKER_HOST").is_none() && !std::path::Path::new("/var/run/docker.sock").exists() {
        tracing::warn!("Docker socket /var/run/docker.sock not found; container features disabled");
        return None;
    }
    match bollard::Docker::connect_with_defaults() {
        Ok(d) => Some(Arc::new(d)),
        Err(e) => {
            tracing::warn!("Docker unavailable ({e}); container features disabled");
            None
        }
    }
}

/// `GET /api/settings`: non-secret configuration the UI needs to display.
async fn settings(State(state): State<AppState>, _auth: auth::AuthUser) -> Json<Value> {
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "expected_ips": state.cfg.expected_ips.iter().map(|ip| ip.to_string()).collect::<Vec<_>>(),
        "docker": state.docker.is_some(),
        "docker_allow_restart": state.cfg.docker_allow_restart,
        "caddy_container": state.cfg.caddy_container,
        "secret_key_set": state.cfg.secret_key.is_some(),
    }))
}

fn build_resolver(ips: &[IpAddr]) -> hickory_resolver::TokioAsyncResolver {
    use hickory_resolver::config::{LookupIpStrategy, NameServerConfigGroup, ResolverConfig, ResolverOpts};
    let group = NameServerConfigGroup::from_ips_clear(ips, 53, true);
    let mut opts = ResolverOpts::default();
    opts.ip_strategy = LookupIpStrategy::Ipv4AndIpv6; // the default skips AAAA when A resolves
    opts.cache_size = 0; // always fresh answers for "set record then re-check"
    hickory_resolver::TokioAsyncResolver::tokio(ResolverConfig::from_parts(None, vec![], group), opts)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(env("RUST_LOG", "caddyshack=info,tower_http=info"))
        .init();

    let db = db::Db::open(&env("DATABASE_PATH", "caddyshack.db"))?;

    // Bootstrap the first account from env so there's no open sign-up page.
    if db.user_count()? == 0 {
        match (env_opt("ADMIN_EMAIL"), env_opt("ADMIN_PASSWORD")) {
            (Some(email), Some(pw)) => {
                db.create_user(&email, &auth::hash_password(&pw)?, &Uuid::new_v4().to_string())?;
                tracing::info!("created initial user {email}");
            }
            _ => tracing::warn!("no users exist; set ADMIN_EMAIL and ADMIN_PASSWORD to create one"),
        }
    }

    let origin = Url::parse(&env("RP_ORIGIN", "http://localhost:8080"))?;
    let rp_id = env("RP_ID", origin.host_str().unwrap_or("localhost"));
    let webauthn = WebauthnBuilder::new(&rp_id, &origin)?.rp_name("Caddyshack").build()?;

    let cfg = Config {
        caddy_admin: env("CADDY_ADMIN_URL", "http://localhost:2019"),
        caddy_tls_addr: env_opt("CADDY_TLS_ADDR"),
        caddyfile: env_opt("CADDYFILE_PATH"),
        cookie_secure: origin.scheme() == "https",
        rp_id: rp_id.to_ascii_lowercase(),
        expected_ips: env_ips("EXPECTED_IPS", "")?,
        secret_key: env_opt("SECRET_KEY").map(|s| crypto::key_from_secret(&s)),
        docker_network: env("DOCKER_NETWORK", "caddy_default"),
        caddy_container: env("CADDY_CONTAINER", "caddy"),
        docker_ignore: env_list("DOCKER_IGNORE", "caddy,caddyshack-app"),
        docker_allow_restart: matches!(env("DOCKER_ALLOW_RESTART", "false").to_ascii_lowercase().as_str(), "true" | "1" | "yes"),
        poll_interval: Duration::from_secs(env("POLL_INTERVAL_SECS", "60").parse::<u64>().unwrap_or(60).max(5)),
        dns_resolvers: env_ips("DNS_RESOLVERS", "1.1.1.1,8.8.8.8")?,
    };
    if cfg.secret_key.is_none() {
        tracing::warn!("SECRET_KEY not set; DNS provider credentials cannot be stored");
    }
    let resolver = build_resolver(&cfg.dns_resolvers);

    let state = AppState {
        db,
        cfg: Arc::new(cfg),
        http: reqwest::Client::builder().timeout(Duration::from_secs(10)).build()?,
        webauthn: Arc::new(webauthn),
        reg_states: Default::default(),
        auth_states: Default::default(),
        certs: Default::default(),
        edit_lock: Default::default(),
        docker: connect_docker(),
        resolver: Arc::new(resolver),
        health: Default::default(),
        last_reload: Default::default(),
    };
    health::spawn_poller(state.clone());

    let api = Router::new()
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/auth/me", get(auth::me))
        .route("/auth/password", post(auth::change_password))
        .route("/auth/passkey/login/start", post(auth::passkey_login_start))
        .route("/auth/passkey/login/finish", post(auth::passkey_login_finish))
        .route("/passkeys", get(auth::list_passkeys))
        .route("/passkeys/{id}", delete(auth::delete_passkey))
        .route("/passkeys/register/start", post(auth::register_start))
        .route("/passkeys/register/finish", post(auth::register_finish))
        .route("/caddy/overview", get(caddy::overview))
        .route("/caddy/config", get(caddy::raw_config))
        .route("/caddy/caddyfile", get(caddy::caddyfile))
        .route("/caddy/pki", get(caddy::pki))
        .route("/caddy/site-block", get(caddy::site_block))
        .route("/caddy/sites/remove", post(caddy::remove_site))
        .route("/caddy/history", get(caddy::history))
        .route("/caddy/history/{id}/restore", post(caddy::restore))
        .route("/caddy/site-form", get(caddy::site_form))
        .route("/caddy/sites/parse", post(caddy::parse_site))
        .route("/caddy/sites/render", post(caddy::render_site))
        .route("/caddy/hash-password", post(caddy::hash_password))
        .route("/caddy/probe", post(caddy::probe))
        .route("/caddy/cert", get(caddy::cert))
        .route("/caddy/sites/validate", post(caddy::validate_site))
        .route("/caddy/sites/add", post(caddy::add_site))
        .route("/caddy/sites/edit", post(caddy::edit_site))
        .route("/caddy/sites/disable", post(caddy::disable_site))
        .route("/caddy/sites/enable", post(caddy::enable_site))
        .route("/caddy/globals", get(caddy::globals_and_snippets).post(caddy::save_globals))
        .route("/caddy/snippets", post(caddy::save_snippet))
        .route("/caddy/snippets/{name}", delete(caddy::delete_snippet))
        .route("/caddy/logs", get(docker::caddy_logs_handler))
        .route("/docker/containers", get(docker::containers))
        .route("/docker/containers/{name}/restart", post(docker::restart_container_handler))
        .route("/problems", get(health::problems_handler))
        .route("/problems/mute", post(health::mute_site))
        .route("/problems/mute/{host}", delete(health::unmute_site))
        .route("/webhooks", get(health::list_webhooks).post(health::create_webhook))
        .route("/webhooks/{id}", delete(health::delete_webhook))
        .route("/webhooks/{id}/test", post(health::test_webhook))
        .route("/health/refresh", post(health::refresh))
        .route("/dns/providers", get(dns::list_providers))
        .route("/dns/providers/{kind}", put(dns::set_provider).delete(dns::delete_provider))
        .route("/dns/fix", post(dns::fix))
        .route("/settings", get(settings));

    let static_dir = env("STATIC_DIR", "../frontend/dist");
    let spa = ServeDir::new(&static_dir).fallback(ServeFile::new(format!("{static_dir}/index.html")));

    let app = Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .nest("/api", api)
        .fallback_service(spa)
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO).latency_unit(tower_http::LatencyUnit::Millis)),
        )
        .with_state(state);

    let bind = env("BIND", "0.0.0.0:8080");
    tracing::info!("listening on {bind}");
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
