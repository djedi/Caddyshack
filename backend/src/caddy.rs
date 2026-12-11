use std::collections::{BTreeSet, HashMap};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::extract::{Path, Query, State};
use axum::Json;
use openssl::asn1::Asn1Time;
use openssl::nid::Nid;
use openssl::ssl::{SslConnector, SslMethod, SslVerifyMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::OwnedMutexGuard;

use crate::auth::AuthUser;
use crate::caddyfile;
use crate::error::{AppError, AppResult};
use crate::AppState;

const CERT_TTL: Duration = Duration::from_secs(600);

#[derive(Default)]
pub struct CertCache(Mutex<HashMap<String, (Instant, Option<CertInfo>)>>);

#[derive(Serialize, Clone)]
pub struct CertInfo {
    pub subject: String,
    pub issuer: String,
    pub not_before: String,
    pub not_after: String,
    pub days_left: i32,
    pub sans: Vec<String>,
}

#[derive(Serialize, Clone)]
pub struct ReloadOutcome {
    pub ok: bool,
    pub message: Option<String>,
    /// Unix time the reload finished.
    pub at: i64,
}

#[derive(Serialize, Clone)]
pub struct Handler {
    pub kind: String,
    pub detail: String,
}

#[derive(Serialize, Clone)]
pub struct Upstream {
    pub dial: String,
    pub reachable: Option<bool>,
    pub latency_ms: Option<u128>,
    pub num_requests: Option<i64>,
    pub fails: Option<i64>,
    /// Unix time the upstream went down, when the health poller says it is down.
    pub down_since: Option<i64>,
}

#[derive(Serialize, Clone)]
pub struct Site {
    pub hosts: Vec<String>,
    pub server: String,
    pub paths: Vec<String>,
    pub handlers: Vec<Handler>,
    pub upstreams: Vec<Upstream>,
    pub cert: Option<CertInfo>,
    /// None when the site can be removed from the Caddyfile, otherwise why not.
    pub remove_blocked: Option<String>,
    /// The site's hosts that are served over TLS (see `serves_tls` and `tls_hosts`).
    pub tls_hosts: Vec<String>,
    /// The host whose certificate is shown; `cert` is filled from the cache only, so the client
    /// fetches it from `/caddy/cert` when missing.
    pub cert_host: Option<String>,
    /// Visual tags inferred from the site's route and TLS policy: e.g. `lan_only`, `auth`,
    /// `on_demand`, `static`, `redirect`.
    pub badges: Vec<String>,
}

pub(crate) async fn caddy_get(state: &AppState, path: &str) -> AppResult<Value> {
    let url = format!("{}{}", state.cfg.caddy_admin.trim_end_matches('/'), path);
    let resp = state
        .http
        .get(&url)
        .send()
        .await
        .map_err(|e| AppError::Upstream(format!("Cannot reach Caddy admin API at {url}: {e}")))?;
    if !resp.status().is_success() {
        return Err(AppError::Upstream(format!("Caddy admin API {url} returned {}", resp.status())));
    }
    resp.json().await.map_err(|e| AppError::Upstream(format!("Bad JSON from Caddy: {e}")))
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

/// Recursively summarise a list of handlers (descending into subroutes).
fn walk_handlers(handle: &Value, out: &mut Vec<Handler>, dials: &mut BTreeSet<String>, paths: &mut BTreeSet<String>) {
    for h in handle.as_array().into_iter().flatten() {
        let kind = h["handler"].as_str().unwrap_or("?").to_string();
        let detail = match kind.as_str() {
            "subroute" => {
                walk_routes(&h["routes"], out, dials, paths);
                continue;
            }
            "reverse_proxy" => {
                let tls = h["transport"]["tls"].is_object();
                let ups: Vec<String> = h["upstreams"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|u| u["dial"].as_str())
                    .map(|d| {
                        dials.insert(d.to_string());
                        if tls { format!("https://{d}") } else { d.to_string() }
                    })
                    .collect();
                if ups.is_empty() && h["dynamic_upstreams"].is_object() {
                    format!("dynamic ({})", h["dynamic_upstreams"]["source"].as_str().unwrap_or("?"))
                } else {
                    ups.join(", ")
                }
            }
            "file_server" => h["root"].as_str().map(|r| format!("root {r}")).unwrap_or_default(),
            "vars" => match h["root"].as_str() {
                Some(r) => {
                    out.push(Handler { kind: "root".into(), detail: r.into() });
                    continue;
                }
                None => continue,
            },
            "static_response" => {
                let code = h["status_code"].to_string().trim_matches('"').to_string();
                match h["headers"]["Location"].as_array().and_then(|a| a.first()).and_then(|l| l.as_str()) {
                    Some(loc) => format!("redirect {code} → {loc}"),
                    None => {
                        let body = h["body"].as_str().unwrap_or("");
                        let body: String = body.chars().take(60).collect();
                        format!("{} {body}", if code == "null" { "200".into() } else { code })
                    }
                }
            }
            "headers" => {
                let n = h["response"]["set"].as_object().map(|o| o.len()).unwrap_or(0)
                    + h["response"]["add"].as_object().map(|o| o.len()).unwrap_or(0)
                    + h["request"]["set"].as_object().map(|o| o.len()).unwrap_or(0);
                format!("{n} header rule(s)")
            }
            "encode" => h["encodings"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>().join(", ")).unwrap_or_default(),
            "rewrite" => h["uri"].as_str().or(h["strip_path_prefix"].as_str()).unwrap_or("").to_string(),
            "authentication" => "basic auth / provider".into(),
            _ => String::new(),
        };
        // Collapse repeated identical handlers (e.g. headers in many subroutes).
        if !out.iter().any(|x| x.kind == kind && x.detail == detail) {
            out.push(Handler { kind, detail });
        }
    }
}

fn walk_routes(routes: &Value, out: &mut Vec<Handler>, dials: &mut BTreeSet<String>, paths: &mut BTreeSet<String>) {
    for r in routes.as_array().into_iter().flatten() {
        for m in r["match"].as_array().into_iter().flatten() {
            for p in strs(&m["path"]) {
                paths.insert(p);
            }
        }
        walk_handlers(&r["handle"], out, dials, paths);
    }
}

fn route_hosts(r: &Value) -> BTreeSet<String> {
    r["match"].as_array().into_iter().flatten().flat_map(|m| strs(&m["host"])).collect()
}

/// Split a top-level route into one entry per host. Wildcard blocks like
/// `*.example.com { @a host a.example.com; handle @a {...} }` become one site per
/// nested host matcher, with anything left over staying on the wildcard.
fn split_by_host(r: &Value) -> Vec<(BTreeSet<String>, Value)> {
    let hosts = route_hosts(r);
    let handle = r["handle"].as_array().cloned().unwrap_or_default();
    let [sub] = handle.as_slice() else { return vec![(hosts, r.clone())] };
    if sub["handler"] != "subroute" {
        return vec![(hosts, r.clone())];
    }
    let nested = sub["routes"].as_array().cloned().unwrap_or_default();
    let (with_host, rest): (Vec<Value>, Vec<Value>) = nested.into_iter().partition(|n| !route_hosts(n).is_empty());
    if with_host.is_empty() {
        return vec![(hosts, r.clone())];
    }
    let mut out: Vec<(BTreeSet<String>, Value)> = with_host.into_iter().map(|n| (route_hosts(&n), n)).collect();
    if !rest.is_empty() {
        out.push((hosts, json!({ "match": r["match"], "handle": [{ "handler": "subroute", "routes": rest }] })));
    }
    out
}

pub(crate) fn tcp_probe(dial: &str) -> (Option<bool>, Option<u128>) {
    if dial.contains('{') || crate::docker::is_unix_dial(dial) {
        return (None, None); // placeholder or Unix socket: not TCP-probeable
    }
    let addr = if dial.contains(':') { dial.to_string() } else { format!("{dial}:80") };
    let start = Instant::now();
    let Ok(mut addrs) = addr.to_socket_addrs() else { return (Some(false), None) };
    match addrs.next().map(|a| TcpStream::connect_timeout(&a, Duration::from_millis(1500))) {
        Some(Ok(_)) => (Some(true), Some(start.elapsed().as_millis())),
        _ => (Some(false), None),
    }
}

fn fetch_cert(tls_addr: &str, sni: &str) -> anyhow::Result<CertInfo> {
    let mut b = SslConnector::builder(SslMethod::tls())?;
    b.set_verify(SslVerifyMode::NONE);
    let connector = b.build();
    let sa = tls_addr.to_socket_addrs()?.next().ok_or_else(|| anyhow::anyhow!("unresolvable"))?;
    let tcp = TcpStream::connect_timeout(&sa, Duration::from_secs(3))?;
    tcp.set_read_timeout(Some(Duration::from_secs(3)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut cfg = connector.configure()?;
    cfg.set_verify_hostname(false);
    let stream = cfg.connect(sni, tcp).map_err(|e| anyhow::anyhow!("{e}"))?;
    let cert = stream.ssl().peer_certificate().ok_or_else(|| anyhow::anyhow!("no cert"))?;
    let name = |n: &openssl::x509::X509NameRef| {
        let get = |nid| n.entries_by_nid(nid).next().and_then(|e| e.data().to_string().ok());
        match (get(Nid::ORGANIZATIONNAME), get(Nid::COMMONNAME)) {
            (Some(o), Some(cn)) => format!("{o} ({cn})"),
            (o, cn) => o.or(cn).unwrap_or_default(),
        }
    };
    let sans = cert
        .subject_alt_names()
        .map(|s| s.iter().filter_map(|g| g.dnsname().map(String::from)).collect())
        .unwrap_or_default();
    let days_left = Asn1Time::days_from_now(0)?.diff(cert.not_after())?.days;
    Ok(CertInfo {
        subject: name(cert.subject_name()),
        issuer: name(cert.issuer_name()),
        not_before: cert.not_before().to_string(),
        not_after: cert.not_after().to_string(),
        days_left,
        sans,
    })
}

/// Probe the certificate served for `host`, cached for `CERT_TTL` unless `force`.
/// The cached certificate for `host`: None on a miss or expired entry, Some(None) when the last
/// fetch failed.
fn cached_cert(state: &AppState, host: &str) -> Option<Option<CertInfo>> {
    let certs = state.certs.0.lock().unwrap();
    let (t, c) = certs.get(host)?;
    (t.elapsed() < CERT_TTL).then(|| c.clone())
}

#[derive(Deserialize)]
pub struct CertQuery {
    host: String,
}

/// One site's certificate, as served by Caddy for `host` (cached for CERT_TTL).
pub async fn cert(State(state): State<AppState>, _auth: AuthUser, Query(q): Query<CertQuery>) -> AppResult<Json<Value>> {
    if !is_tls_host(&q.host) {
        return Err(AppError::BadRequest("not a TLS host".into()));
    }
    Ok(Json(json!({ "cert": cert_for(&state, &q.host, false).await })))
}

pub(crate) async fn cert_for(state: &AppState, host: &str, force: bool) -> Option<CertInfo> {
    let tls_addr = state.cfg.caddy_tls_addr.clone()?;
    if let Some((t, c)) = state.certs.0.lock().unwrap().get(host).filter(|_| !force) {
        if t.elapsed() < CERT_TTL {
            return c.clone();
        }
    }
    let sni = host.replace('*', "caddyshack-probe");
    let res = tokio::task::spawn_blocking(move || fetch_cert(&tls_addr, &sni).ok()).await.ok().flatten();
    state.certs.0.lock().unwrap().insert(host.to_string(), (Instant::now(), res.clone()));
    res
}

pub(crate) fn is_tls_host(h: &str) -> bool {
    h.contains('.') && !h.parse::<std::net::IpAddr>().is_ok() && !h.contains('{')
}

/// Fetch Caddy's full running JSON config.
pub(crate) async fn load_config(state: &AppState) -> AppResult<Value> {
    caddy_get(state, "/config/").await
}

/// Whether a server serves TLS: it listens on some port other than the HTTP port (`http_port`,
/// default 80) and either has TLS connection policies or leaves automatic HTTPS enabled. A
/// Caddyfile `http://` site becomes a server listening only on the HTTP port.
pub(crate) fn serves_tls(srv: &Value, http_port: u64) -> bool {
    let listen = strs(&srv["listen"]);
    let suffix = format!(":{http_port}");
    let non_http = listen.is_empty() || listen.iter().any(|l| !l.ends_with(&suffix));
    let policies = srv["tls_connection_policies"].as_array().is_some_and(|a| !a.is_empty());
    let auto = srv["automatic_https"]["disable"].as_bool() != Some(true);
    non_http && (policies || auto)
}

/// Which of `hosts` on `srv` are served over TLS. Caddy's adapter puts an `http://` site on a
/// custom port into `automatic_https.skip`, so skipped hosts are HTTP-only, unless the server
/// has explicit TLS connection policies (the adapter emits none for `http://` sites), in which
/// case it still serves HTTPS with manually loaded certificates.
pub(crate) fn tls_hosts(srv: &Value, http_port: u64, hosts: &[String]) -> Vec<String> {
    if !serves_tls(srv, http_port) {
        return vec![];
    }
    if srv["tls_connection_policies"].as_array().is_some_and(|a| !a.is_empty()) {
        return hosts.to_vec();
    }
    let skip: Vec<String> = strs(&srv["automatic_https"]["skip"]).iter().map(|h| h.to_ascii_lowercase()).collect();
    hosts.iter().filter(|h| !skip.contains(h)).cloned().collect()
}

fn is_private_range(s: &str) -> bool {
    s == "private_ranges"
        || s.starts_with("192.168.")
        || s.starts_with("10.")
        || s.starts_with("127.")
        || s.starts_with("172.16.")
        || s.starts_with("172.17.")
        || s.starts_with("172.18.")
        || s.starts_with("172.19.")
        || s.starts_with("172.2")
        || s.starts_with("172.30.")
        || s.starts_with("172.31.")
        || s.starts_with("fc")
        || s.starts_with("fd")
        || s.starts_with("fe80:")
        || s == "::1"
}

fn matcher_has_lan_restriction(m: &Value) -> bool {
    if let Some(not_list) = m["not"].as_array() {
        for inner in not_list {
            if let Some(ranges) = inner["remote_ip"]["ranges"].as_array() {
                if ranges.iter().filter_map(|x| x.as_str()).any(is_private_range) {
                    return true;
                }
            }
        }
    }
    false
}

fn route_has_lan_restriction(r: &Value) -> bool {
    if r["match"].as_array().into_iter().flatten().any(matcher_has_lan_restriction) {
        return true;
    }
    for h in r["handle"].as_array().into_iter().flatten() {
        if h["handler"] == "subroute" {
            if h["routes"].as_array().into_iter().flatten().any(route_has_lan_restriction) {
                return true;
            }
        }
    }
    false
}

fn site_has_on_demand_tls(config: &Value, hosts: &[String], tls_hosts: &[String]) -> bool {
    let Some(policies) = config["apps"]["tls"]["automation"]["policies"].as_array() else { return false };
    let is_catch_all = hosts.iter().any(|h| h == "(any host)");
    for p in policies {
        if p["on_demand"].as_bool() != Some(true) {
            continue;
        }
        let subjects = strs(&p["subjects"]);
        if subjects.is_empty() {
            if is_catch_all {
                return true;
            }
        } else if tls_hosts.iter().any(|h| subjects.iter().any(|s| s.eq_ignore_ascii_case(h))) {
            return true;
        }
    }
    false
}

fn compute_badges(config: &Value, r: &Value, hosts: &[String], tls_hosts: &[String], handlers: &[Handler], dials: &BTreeSet<String>) -> Vec<String> {
    let mut badges = vec![];
    if route_has_lan_restriction(r) {
        badges.push("lan_only".into());
    }
    if handlers.iter().any(|h| h.kind == "authentication") {
        badges.push("auth".into());
    }
    if site_has_on_demand_tls(config, hosts, tls_hosts) {
        badges.push("on_demand".into());
    }
    let has_proxy = !dials.is_empty() || handlers.iter().any(|h| h.kind == "reverse_proxy");
    let has_static = handlers.iter().any(|h| h.kind == "file_server");
    let has_redir = handlers.iter().any(|h| h.kind == "static_response" && h.detail.starts_with("redirect "));
    if !has_proxy && has_static {
        badges.push("static".into());
    } else if !has_proxy && !has_static && has_redir {
        badges.push("redirect".into());
    }
    badges
}

/// Summarise the HTTP servers and split their routes into one `Site` per host group.
/// Returns (server summaries, [(site, upstream dials)]). Upstreams, certs and
/// `remove_blocked` are left empty for the caller to fill.
pub(crate) fn extract_sites(config: &Value) -> (Vec<Value>, Vec<(Site, BTreeSet<String>)>) {
    let servers_v = &config["apps"]["http"]["servers"];
    let http_port = config["apps"]["http"]["http_port"].as_u64().unwrap_or(80);
    let mut servers = vec![];
    let mut sites: Vec<(Site, BTreeSet<String>)> = vec![];
    for (name, srv) in servers_v.as_object().into_iter().flatten() {
        let routes = srv["routes"].as_array().cloned().unwrap_or_default();
        servers.push(json!({
            "name": name,
            "listen": strs(&srv["listen"]),
            "routes": routes.len(),
            "automatic_https": srv["automatic_https"],
            "protocols": srv["protocols"],
            "logs": srv["logs"].is_object(),
        }));
        for (hosts, r) in routes.iter().flat_map(split_by_host) {
            let mut handlers = vec![];
            let mut dials = BTreeSet::new();
            let mut paths = BTreeSet::new();
            for m in r["match"].as_array().into_iter().flatten() {
                paths.extend(strs(&m["path"]));
            }
            walk_handlers(&r["handle"], &mut handlers, &mut dials, &mut paths);
            let hosts: Vec<String> = if hosts.is_empty() { vec!["(any host)".into()] } else { hosts.into_iter().collect() };
            let tls_hosts = tls_hosts(srv, http_port, &hosts);
            let badges = compute_badges(config, &r, &hosts, &tls_hosts, &handlers, &dials);
            sites.push((
                Site { hosts, server: name.clone(), paths: paths.into_iter().collect(), handlers, upstreams: vec![], cert: None, remove_blocked: None, tls_hosts, cert_host: None, badges },
                dials,
            ));
        }
    }
    (servers, sites)
}

pub async fn overview(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let config = load_config(&state).await?;
    let upstream_stats = caddy_get(&state, "/reverse_proxy/upstreams").await.unwrap_or(Value::Null);
    let stats: HashMap<String, (i64, i64)> = upstream_stats
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| Some((u["address"].as_str()?.to_string(), (u["num_requests"].as_i64()?, u["fails"].as_i64()?))))
        .collect();

    let (servers, mut sites) = extract_sites(&config);
    let down: HashMap<String, i64> = state.db.upstream_status_all().unwrap_or_default().into_iter().filter(|u| !u.up).map(|u| (u.dial, u.since)).collect();

    // No probing here: the client probes each upstream (`/caddy/probe`) and fetches missing
    // certificates (`/caddy/cert`) in parallel, so one dead upstream can't stall the page.
    for (site, dials) in sites.iter_mut() {
        for dial in dials.iter() {
            let s = stats.get(dial);
            site.upstreams.push(Upstream {
                dial: dial.clone(),
                reachable: None,
                latency_ms: None,
                num_requests: s.map(|x| x.0),
                fails: s.map(|x| x.1),
                down_since: down.get(dial).copied(),
            });
        }
        site.cert_host = site.tls_hosts.iter().find(|h| is_tls_host(h)).cloned();
        site.cert = site.cert_host.as_deref().and_then(|h| cached_cert(&state, h)).flatten();
    }
    let mut sites: Vec<Site> = sites.into_iter().map(|(s, _)| s).collect();
    let caddyfile = match &state.cfg.caddyfile {
        Some(p) => tokio::fs::read_to_string(p).await.ok(),
        None => None,
    };
    for s in &mut sites {
        s.remove_blocked = match &caddyfile {
            None => Some("Caddyfile not available".into()),
            Some(c) => check_removable(&state, c, &s.hosts[0]).err(),
        };
    }
    sites.sort_by(|a, b| a.hosts[0].cmp(&b.hosts[0]));

    let tls = &config["apps"]["tls"];
    let policies: Vec<Value> = tls["automation"]["policies"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            json!({
                "subjects": strs(&p["subjects"]),
                "issuers": p["issuers"].as_array().into_iter().flatten().map(|i| {
                    let module = i["module"].as_str().unwrap_or("?");
                    let dns = i["challenges"]["dns"]["provider"]["name"].as_str();
                    match dns { Some(d) => format!("{module} (dns: {d})"), None => module.to_string() }
                }).collect::<Vec<_>>(),
                "on_demand": p["on_demand"].as_bool().unwrap_or(false),
            })
        })
        .collect();

    let history = state.db.upstream_history(24, 24).unwrap_or_default();
    let muted = state.db.list_muted_sites().unwrap_or_default();
    let disabled_sites = caddyfile.as_deref().map(caddyfile::list_disabled).unwrap_or_default();
    let snap = state.health.read().await;
    let containers = snap.containers.clone();
    let traffic = snap.traffic.clone();
    drop(snap);
    Ok(Json(json!({
        "admin": { "url": state.cfg.caddy_admin, "listen": config["admin"]["listen"], "origins": config["admin"]["origins"] },
        "apps": config["apps"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "servers": servers,
        "sites": sites,
        "disabled_sites": disabled_sites,
        "tls_policies": policies,
        "logging": config["logging"]["logs"].as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "caddyfile_available": state.cfg.caddyfile.is_some(),
        "cert_probe": state.cfg.caddy_tls_addr,
        "last_reload": state.last_reload.lock().unwrap().clone(),
        "history": history,
        "muted": muted,
        "containers": containers,
        "traffic": traffic,
    })))
}

pub async fn raw_config(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    Ok(Json(caddy_get(&state, "/config/").await?))
}

pub async fn caddyfile(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let path = state.cfg.caddyfile.clone().ok_or(AppError::NotFound)?;
    let text = tokio::fs::read_to_string(&path).await.map_err(|e| AppError::Upstream(format!("Cannot read {path}: {e}")))?;
    Ok(Json(json!({ "path": path, "file_hash": content_hash(&text), "content": text })))
}

pub(crate) fn check_removable(state: &AppState, content: &str, host: &str) -> Result<caddyfile::Target, String> {
    let t = caddyfile::find(content, host)?;
    if t.hosts.iter().any(|h| *h == state.cfg.rp_id) {
        return Err("This is Caddyshack's own site; removing it would lock you out".into());
    }
    Ok(t)
}

pub(crate) fn content_hash(text: &str) -> String {
    openssl::sha::sha256(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn caddyfile_path(state: &AppState) -> AppResult<String> {
    state.cfg.caddyfile.clone().ok_or_else(|| AppError::BadRequest("CADDYFILE_PATH is not configured".into()))
}

#[derive(Deserialize)]
pub struct HostQuery {
    host: String,
}

pub async fn site_block(State(state): State<AppState>, _auth: AuthUser, Query(q): Query<HostQuery>) -> AppResult<Json<Value>> {
    let content = tokio::fs::read_to_string(caddyfile_path(&state)?).await?;
    let t = check_removable(&state, &content, &q.host).map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "hosts": t.hosts, "parent": t.parent, "text": t.text, "hash": content_hash(&t.text) })))
}

pub(crate) async fn post_caddyfile(state: &AppState, endpoint: &str, body: &str) -> Result<(), String> {
    let url = format!("{}{endpoint}", state.cfg.caddy_admin.trim_end_matches('/'));
    let resp = state
        .http
        .post(&url)
        .header("Content-Type", "text/caddyfile")
        .timeout(Duration::from_secs(60))
        .body(body.to_string())
        .send()
        .await
        .map_err(|e| format!("Cannot reach Caddy at {url}: {e}"))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(resp.text().await.unwrap_or_default())
    }
}

/// Validate a new Caddyfile with Caddy, save it, then reload Caddy in the background.
///
/// The reload is deliberately deferred: the browser's request reaches us *through* Caddy,
/// and a reload makes Caddy drain that very connection. Replying first keeps the browser's
/// request from being caught in the reload.
pub(crate) async fn apply_caddyfile(state: &AppState, guard: OwnedMutexGuard<()>, path: &str, old: &str, new: &str) -> AppResult<()> {
    let t = Instant::now();
    post_caddyfile(state, "/adapt", new).await.map_err(|m| AppError::BadRequest(format!("Caddy rejected the change: {m}")))?;
    tracing::info!("caddyfile validated by caddy in {:?}", t.elapsed());
    tokio::fs::write(path, new).await.map_err(|e| anyhow::anyhow!("writing {path}: {e}"))?;
    tracing::info!("caddyfile written to {path} ({} -> {} bytes)", old.len(), new.len());

    let (state, path, old, new) = (state.clone(), path.to_string(), old.to_string(), new.to_string());
    tokio::spawn(async move {
        let _guard = guard; // hold the edit lock until the reload has finished
        tokio::time::sleep(Duration::from_millis(750)).await;
        let t = Instant::now();
        tracing::info!("reloading caddy");
        let res = post_caddyfile(&state, "/load", &new).await;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        *state.last_reload.lock().unwrap() = Some(ReloadOutcome { ok: res.is_ok(), message: res.as_ref().err().cloned(), at });
        match res {
            Ok(()) => tracing::info!("caddy reload complete in {:?}", t.elapsed()),
            Err(m) => {
                tracing::error!("caddy reload failed after {:?}: {m}; restoring previous caddyfile", t.elapsed());
                if let Err(e) = tokio::fs::write(&path, &old).await {
                    tracing::error!("could not restore {path}: {e}");
                }
            }
        }
        state.certs.0.lock().unwrap().clear();
    });
    Ok(())
}

#[derive(Deserialize)]
pub struct RemoveReq {
    host: String,
    hash: String,
}

pub async fn remove_site(State(state): State<AppState>, auth: AuthUser, Json(req): Json<RemoveReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    tracing::info!("{} requested removal of {}", auth.user.email, req.host);
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let t = check_removable(&state, &content, &req.host).map_err(AppError::BadRequest)?;
    if content_hash(&t.text) != req.hash {
        return Err(AppError::BadRequest("The Caddyfile changed since you opened this; review it again".into()));
    }
    let new = caddyfile::remove(&content, &t);
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    let summary = t.hosts.join(", ");
    state.db.add_change(&auth.user.email, "remove", &summary, &content)?;
    tracing::info!("{} removed {summary} from the Caddyfile", auth.user.email);
    Ok(Json(json!({ "ok": true, "removed": t.hosts, "reloading": true })))
}

pub async fn history(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    Ok(Json(json!(state.db.changes()?)))
}

pub async fn restore(State(state): State<AppState>, auth: AuthUser, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    tracing::info!("{} requested restore of change #{id}", auth.user.email);
    let path = caddyfile_path(&state)?;
    let (summary, before) = state.db.change_content(id)?.ok_or(AppError::NotFound)?;
    let content = tokio::fs::read_to_string(&path).await?;
    apply_caddyfile(&state, guard, &path, &content, &before).await?;
    state.db.add_change(&auth.user.email, "restore", &format!("restored Caddyfile from before change #{id} ({summary})"), &content)?;
    Ok(Json(json!({ "ok": true, "reloading": true })))
}

pub async fn pki(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    Ok(Json(caddy_get(&state, "/pki/ca/local").await.unwrap_or(Value::Null)))
}

pub async fn site_form(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let content = tokio::fs::read_to_string(caddyfile_path(&state)?).await?;
    let style = caddyfile::infer_style(&content);
    let network = state.cfg.docker_network.clone();
    let (containers, docker_error) = match state.docker.clone() {
        None => (vec![], Some("Docker socket unavailable".to_string())),
        Some(d) => match crate::docker::list_for_caddy(&d, &state.cfg.caddy_container, &network).await {
            Ok((_, l)) => (l, None),
            Err(e) => (vec![], Some(e.to_string())),
        },
    };
    let mut out = json!({
        "snippets": caddyfile::snippets(&content),
        "snippet_bodies": caddyfile::snippet_bodies(&content).into_iter().collect::<std::collections::BTreeMap<_, _>>(),
        "style": { "indent": style.indent },
        "defaults": style.import_defaults,
        "indent": style.indent,
        "containers": containers,
        "expected_ips": state.cfg.expected_ips.iter().map(|i| i.to_string()).collect::<Vec<_>>(),
        "file_hash": content_hash(&content),
        "order_overrides": caddyfile::global_order_overrides(&content),
    });
    if let Some(e) = docker_error {
        out["docker_error"] = json!(e);
    }
    Ok(Json(out))
}

#[derive(Deserialize)]
pub struct ParseReq {
    text: String,
    #[serde(default)]
    nested: bool,
}

fn parse_core(text: &str, nested: bool, fallback_indent: &str) -> Result<crate::site_model::SiteModel, String> {
    caddyfile::unsupported_syntax(text)?;
    crate::site_model::parse_block(text, nested, fallback_indent)
}

pub async fn parse_site(State(state): State<AppState>, _auth: AuthUser, Json(req): Json<ParseReq>) -> AppResult<Json<Value>> {
    let indent = match caddyfile_path(&state) {
        Ok(p) => match tokio::fs::read_to_string(p).await {
            Ok(c) => caddyfile::infer_style(&c).indent,
            Err(_) => "\t".to_string(),
        },
        Err(_) => "\t".to_string(),
    };
    let model = parse_core(&req.text, req.nested, &indent).map_err(AppError::BadRequest)?;
    Ok(Json(json!({ "model": model })))
}

/// Renders a whole model, or (with `item` + `style`) one item as it appears in the site.
pub async fn render_site(_auth: AuthUser, Json(req): Json<RenderReq>) -> AppResult<Json<Value>> {
    use crate::site_model::{check_items, render_block, render_one};
    let text = match req {
        RenderReq { model: Some(m), .. } => {
            check_items(&m.items).map_err(AppError::BadRequest)?;
            render_block(&m)
        }
        RenderReq { item: Some(it), style: Some(st), .. } => {
            check_items(std::slice::from_ref(&it)).map_err(AppError::BadRequest)?;
            render_one(&it, &st)
        }
        _ => return Err(AppError::BadRequest("Send a model, or an item and a style".into())),
    };
    Ok(Json(json!({ "text": text })))
}

#[derive(Deserialize)]
pub struct RenderReq {
    #[serde(default)]
    model: Option<crate::site_model::SiteModel>,
    #[serde(default)]
    item: Option<crate::site_model::Item>,
    #[serde(default)]
    style: Option<crate::site_model::BlockStyle>,
}

#[derive(Deserialize)]
pub struct HashReq {
    password: String,
}

pub async fn hash_password(_auth: AuthUser, Json(req): Json<HashReq>) -> AppResult<Json<Value>> {
    if req.password.is_empty() {
        return Err(AppError::BadRequest("Password must not be empty".into()));
    }
    let pw = req.password;
    let hash = tokio::task::spawn_blocking(move || bcrypt::hash(pw, 14)).await??;
    Ok(Json(json!({ "hash": hash })))
}

#[derive(Deserialize)]
pub struct ProbeReq {
    dial: String,
}

pub async fn probe(_auth: AuthUser, Json(req): Json<ProbeReq>) -> AppResult<Json<Value>> {
    let dial = req.dial.trim().to_string();
    if dial.is_empty() {
        return Err(AppError::BadRequest("dial must not be empty".into()));
    }
    let (reachable, ms) = if dial.contains('{') { (None, None) } else { tokio::task::spawn_blocking(move || tcp_probe(&dial)).await? };
    Ok(Json(json!({ "reachable": reachable, "latency_ms": ms })))
}

#[derive(Deserialize)]
pub struct ValidateReq {
    text: String,
    host: Option<String>,
}

pub async fn validate_site(State(state): State<AppState>, _auth: AuthUser, Json(req): Json<ValidateReq>) -> AppResult<Json<Value>> {
    let content = tokio::fs::read_to_string(caddyfile_path(&state)?).await?;
    let new = match &req.host {
        None => caddyfile::append(&content, &req.text),
        Some(h) => {
            let t = check_removable(&state, &content, h).map_err(AppError::BadRequest)?;
            caddyfile::replace(&content, &t, &req.text).map_err(AppError::BadRequest)?
        }
    };
    post_caddyfile(&state, "/adapt", &new).await.map_err(|m| AppError::BadRequest(format!("Caddy rejected the change: {m}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// Validate a submitted site block for add or edit: balanced braces, exactly one site block
/// (or, for a `nested` replacement, one host-restricted matcher and its handle), and no host
/// that is Caddyshack's own host. A nested matcher shares a block with other handles, so it
/// may not use a wildcard covering that host either. Returns every host the block names.
fn validate_block(state: &AppState, text: &str, nested: bool) -> Result<Vec<String>, String> {
    check_block(&state.cfg.rp_id, text, nested)
}

fn check_block(rp_id: &str, text: &str, nested: bool) -> Result<Vec<String>, String> {
    if !caddyfile::balanced(text) {
        return Err("Unbalanced braces in the block".into());
    }
    caddyfile::unsupported_syntax(text)?;
    if nested && caddyfile::matcher_imports(text) {
        return Err("Imports inside a matcher aren't supported here; edit the Caddyfile directly".into());
    }
    let hs = if nested { caddyfile::single_nested_hosts(text)? } else { caddyfile::single_site_hosts(text)? };
    if hs.iter().any(|h| h.contains('{')) {
        return Err("Host values can't contain placeholders (`{...}`)".into());
    }
    let rp_id = rp_id.to_ascii_lowercase();
    if hs.iter().any(|h| *h == rp_id || (nested && host_pattern_matches(h, &rp_id))) {
        return Err("Cannot assign Caddyshack's own host to another block".into());
    }
    Ok(hs)
}

/// Whether a Caddy `host` matcher pattern matches `host`, as Caddy's host matcher does:
/// case-insensitive, any label may be `*`, a `*` matches exactly one label, and the label
/// counts must be equal.
pub(crate) fn host_pattern_matches(pattern: &str, host: &str) -> bool {
    let (p, h) = (pattern.to_ascii_lowercase(), host.to_ascii_lowercase());
    let (pl, hl): (Vec<&str>, Vec<&str>) = (p.split('.').collect(), h.split('.').collect());
    pl.len() == hl.len() && pl.iter().zip(&hl).all(|(a, b)| *a == "*" || a == b)
}

#[derive(Deserialize)]
pub struct AddReq {
    text: String,
    file_hash: String,
}

pub async fn add_site(State(state): State<AppState>, auth: AuthUser, Json(req): Json<AddReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    if content_hash(&content) != req.file_hash {
        return Err(AppError::BadRequest("The Caddyfile changed since you opened this; review it again".into()));
    }
    let hosts = validate_block(&state, &req.text, false).map_err(AppError::BadRequest)?;
    for h in &hosts {
        if caddyfile::find(&content, h).is_ok() {
            return Err(AppError::BadRequest(format!("{h} already exists in the Caddyfile")));
        }
    }
    let new = caddyfile::append(&content, &req.text);
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    state.db.add_change(&auth.user.email, "add", &hosts.join(", "), &content)?;
    tracing::info!("{} added {} to the Caddyfile", auth.user.email, hosts.join(", "));
    Ok(Json(json!({ "ok": true, "hosts": hosts, "reloading": true })))
}

#[derive(Deserialize)]
pub struct EditReq {
    host: String,
    hash: String,
    text: String,
}

pub async fn edit_site(State(state): State<AppState>, auth: AuthUser, Json(req): Json<EditReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let t = check_removable(&state, &content, &req.host).map_err(AppError::BadRequest)?;
    if content_hash(&t.text) != req.hash {
        return Err(AppError::BadRequest("The Caddyfile changed since you opened this; review it again".into()));
    }
    validate_block(&state, &req.text, t.parent.is_some()).map_err(AppError::BadRequest)?;
    let new = caddyfile::replace(&content, &t, &req.text).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    let summary = t.hosts.join(", ");
    state.db.add_change(&auth.user.email, "edit", &summary, &content)?;
    tracing::info!("{} edited {summary} in the Caddyfile", auth.user.email);
    Ok(Json(json!({ "ok": true, "hosts": t.hosts, "reloading": true })))
}

#[derive(Deserialize)]
pub struct HostReq {
    host: String,
}

pub async fn disable_site(State(state): State<AppState>, auth: AuthUser, Json(req): Json<HostReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let t = check_removable(&state, &content, &req.host).map_err(AppError::BadRequest)?;
    let new = caddyfile::disable_block(&content, &t).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    let summary = t.hosts.join(", ");
    state.db.add_change(&auth.user.email, "disable", &summary, &content)?;
    tracing::info!("{} disabled {summary} in the Caddyfile", auth.user.email);
    Ok(Json(json!({ "ok": true, "hosts": t.hosts, "reloading": true })))
}

pub async fn enable_site(State(state): State<AppState>, auth: AuthUser, Json(req): Json<HostReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let new = caddyfile::enable_site(&content, &req.host).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    state.db.add_change(&auth.user.email, "enable", &req.host, &content)?;
    tracing::info!("{} enabled {} in the Caddyfile", auth.user.email, req.host);
    Ok(Json(json!({ "ok": true, "host": req.host, "reloading": true })))
}

pub async fn globals_and_snippets(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let globals = caddyfile::get_globals(&content).map(|(_, b)| b).unwrap_or_default();
    let snippets: Vec<Value> = caddyfile::snippet_bodies(&content)
        .into_iter()
        .map(|(name, body)| json!({ "name": name, "body": body }))
        .collect();
    Ok(Json(json!({
        "globals": globals,
        "snippets": snippets,
        "file_hash": content_hash(&content),
    })))
}

#[derive(Deserialize)]
pub struct SaveGlobalsReq {
    body: String,
    file_hash: String,
}

pub async fn save_globals(State(state): State<AppState>, auth: AuthUser, Json(req): Json<SaveGlobalsReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    if content_hash(&content) != req.file_hash {
        return Err(AppError::BadRequest("The Caddyfile changed since you opened this; reload and try again".into()));
    }
    let new = caddyfile::save_globals(&content, &req.body).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    state.db.add_change(&auth.user.email, "edit", "global options", &content)?;
    tracing::info!("{} updated global options", auth.user.email);
    Ok(Json(json!({ "ok": true, "reloading": true })))
}

#[derive(Deserialize)]
pub struct SaveSnippetReq {
    name: String,
    body: String,
    file_hash: String,
}

pub async fn save_snippet(State(state): State<AppState>, auth: AuthUser, Json(req): Json<SaveSnippetReq>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    if content_hash(&content) != req.file_hash {
        return Err(AppError::BadRequest("The Caddyfile changed since you opened this; reload and try again".into()));
    }
    let new = caddyfile::save_snippet(&content, &req.name, &req.body).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    state.db.add_change(&auth.user.email, "edit", &format!("snippet ({})", req.name.trim()), &content)?;
    tracing::info!("{} saved snippet ({})", auth.user.email, req.name.trim());
    Ok(Json(json!({ "ok": true, "reloading": true })))
}

pub async fn delete_snippet(State(state): State<AppState>, auth: AuthUser, Path(name): Path<String>) -> AppResult<Json<Value>> {
    let guard = state.edit_lock.clone().lock_owned().await;
    let path = caddyfile_path(&state)?;
    let content = tokio::fs::read_to_string(&path).await?;
    let new = caddyfile::delete_snippet(&content, &name).map_err(AppError::BadRequest)?;
    apply_caddyfile(&state, guard, &path, &content, &new).await?;
    state.db.add_change(&auth.user.email, "remove", &format!("snippet ({name})"), &content)?;
    tracing::info!("{} deleted snippet ({name})", auth.user.email);
    Ok(Json(json!({ "ok": true, "reloading": true })))
}

#[cfg(test)]
mod block_tests {
    use super::check_block;

    #[test]
    fn tokenized_directives_cannot_bypass_lockout() {
        let rp = "cs.ex.com";
        // A quoted directive name is still `host`, and multiple host lines merge.
        let quoted = "@a {\n  host a.ex.com\n  \"host\" cs.ex.com\n}\nhandle @a {\n  respond blocked\n}";
        assert!(check_block(rp, quoted, true).is_err());
        // An imported snippet could add hosts we can't see, so imports in a matcher are refused.
        let imported = "@a {\n  host a.ex.com\n  import protected\n}\nhandle @a {\n  import proxy_headers\n}";
        assert!(check_block(rp, imported, true).unwrap_err().contains("Imports"));
        let body_import = "@a host a.ex.com\nhandle @a {\n  import proxy_headers\n}";
        assert!(check_block(rp, body_import, true).is_ok());
        let merged = "@a {\n  host a.ex.com\n  host b.ex.com # more\n}\nhandle @a {\n}";
        assert_eq!(check_block(rp, merged, true).unwrap(), vec!["a.ex.com", "b.ex.com"]);
        assert!(check_block(rp, "@a {\n  host a.ex.com\n  host cs.ex.com\n}\nhandle @a {\n}", true).is_err());
        // Backtick-quoted hosts, inline and in headers.
        assert!(check_block(rp, "@a host `cs.ex.com`\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "`cs.ex.com` {\n}", false).is_err());
        assert!(check_block(rp, "a.ex.com {\n  @a `host` \"cs.ex.com\"\n}", false).is_err());
        // Continuations and heredocs are refused outright.
        let cont = "@a host a.ex.com \\\n  cs.ex.com\nhandle @a {\n}";
        assert!(check_block(rp, cont, true).unwrap_err().contains("edit the Caddyfile directly"));
        assert!(check_block(rp, "a.ex.com {\n  respond <<EOF\n  hi\n  EOF\n}", false).unwrap_err().contains("edit the Caddyfile directly"));
    }

    #[test]
    fn add_and_edit_share_block_checks() {
        let rp = "cs.ex.com";
        assert_eq!(check_block(rp, "a.ex.com {\n  respond ok\n}", false).unwrap(), vec!["a.ex.com"]);
        // A second block for the protected host is refused, as is the host itself.
        assert!(check_block(rp, "a.ex.com {\n}\ncs.ex.com {\n  respond hi\n}", false).is_err());
        assert!(check_block(rp, "CS.ex.com {\n}", false).is_err());
        // Quotes around an address are not part of it.
        assert!(check_block(rp, "\"cs.ex.com\" {\n}", false).is_err());
        assert!(check_block(rp, "@a host \"cs.ex.com\"\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "a.ex.com {\n", false).is_err());
        // Nested: must be host-restricted, and not to the protected host or a wildcard over it.
        assert!(check_block(rp, "@a method GET\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "@a host cs.ex.com\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "@a host *.ex.com\nhandle @a {\n}", true).is_err());
        assert_eq!(check_block(rp, "@a host a.ex.com\nhandle @a {\n}", true).unwrap(), vec!["a.ex.com"]);
        // Placeholders are refused anywhere; any wildcard label that matches the host is refused.
        assert!(check_block(rp, "@a host {http.request.host}\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "@a {\n  host \"{http.request.host}\"\n}\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "{http.request.host} {\n}", false).is_err());
        assert!(check_block(rp, "@a host cs.*.com\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "@a host *.*.*\nhandle @a {\n}", true).is_err());
        assert!(check_block(rp, "@a host *.cs.ex.com\nhandle @a {\n}", true).is_ok());
        assert!(check_block(rp, "@a host *.com\nhandle @a {\n}", true).is_ok());
    }

    #[test]
    fn host_patterns_follow_caddy() {
        use super::host_pattern_matches as m;
        assert!(m("cs.ex.com", "CS.ex.com"));
        assert!(m("*.ex.com", "cs.ex.com"));
        assert!(m("cs.*.com", "cs.ex.com"));
        assert!(m("*.*.*", "cs.ex.com"));
        assert!(!m("*.com", "cs.ex.com"));
        assert!(!m("*.ex.com", "a.cs.ex.com"));
        assert!(!m("*.ex.com", "ex.com"));
    }
}

#[cfg(test)]
mod visual_tests {
    use super::parse_core;

    #[test]
    fn parse_render_round_trip_and_errors() {
        let text = "x.example.com {\n\timport sec\n\treverse_proxy app:80\n}";
        let m = parse_core(text, false, "\t").unwrap();
        let json = serde_json::to_value(&m).unwrap();
        let back: crate::site_model::SiteModel = serde_json::from_value(json).unwrap();
        assert_eq!(crate::site_model::render_block(&back), text);
        // unsupported syntax is rejected with a reason
        assert!(parse_core("x.example.com {\n\treverse_proxy app:80\n", false, "\t").is_err() || parse_core("a {\n}\nb {\n}", false, "\t").is_err());
    }

    #[test]
    fn tcp_probe_placeholder_is_null() {
        assert_eq!(super::tcp_probe("{upstream}:80"), (None, None));
    }

    #[test]
    fn bcrypt_cost_and_prefix() {
        let h = bcrypt::hash("pw", 4).unwrap();
        assert!(h.starts_with("$2b$04$") && bcrypt::verify("pw", &h).unwrap());
    }
}
