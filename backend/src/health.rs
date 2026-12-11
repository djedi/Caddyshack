//! Background health poller and the problems report.
//!
//! The poller probes upstream dials every `poll_interval`, refreshes DNS and certificate
//! status every 10 minutes, lists containers on the Caddy network, ingests Caddy's TLS log
//! lines, and publishes a [`Snapshot`] into `AppState::health`. [`problems`] turns a snapshot
//! plus the stored status rows into the list served by `GET /api/problems`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::IpAddr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use axum::extract::{Path, State};
use axum::Json;
use futures_util::future::join_all;
use hickory_resolver::TokioAsyncResolver;
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::caddy::{self, CertInfo};
use crate::db::{self, TlsEvent, UpstreamStatus};
use crate::dns::{self, Provider};
use crate::docker::{self, Container, HostContainer, StaleNetns};
use crate::error::{AppError, AppResult};
use crate::AppState;

/// How often DNS and certificates are re-checked (dials are probed every tick).
const SLOW_REFRESH: Duration = Duration::from_secs(600);
/// How far back to read Caddy's logs the first time.
const TLS_LOG_LOOKBACK: i64 = 24 * 3600;
const TLS_LOG_CURSOR: &str = "tls_log_since";

#[derive(Serialize, Clone, Debug, Default)]
pub struct SiteRef {
    pub hosts: Vec<String>,
    pub dials: Vec<String>,
    /// The hosts served over TLS (so a certificate is expected).
    pub tls_hosts: Vec<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DnsStatus {
    Ok { ips: Vec<IpAddr> },
    /// Resolves to (or the provider says it is behind) Cloudflare's proxy.
    Proxied { ips: Vec<IpAddr> },
    Mismatch { ips: Vec<IpAddr>, expected: Vec<IpAddr> },
    Unresolvable { error: String },
}

#[derive(Serialize, Clone, Default)]
pub struct Snapshot {
    /// Unix time of the last completed tick; 0 before the first one.
    pub checked_at: i64,
    pub dns: HashMap<String, DnsStatus>,
    /// Only populated when certificate probing (`CADDY_TLS_ADDR`) is configured.
    pub certs: HashMap<String, Option<CertInfo>>,
    pub containers: Vec<Container>,
    pub caddy_networks: Vec<String>,
    pub host_containers: Vec<HostContainer>,
    pub stale_netns: Vec<StaleNetns>,
    pub missing_self_networks: Vec<String>,
    pub traffic: HashMap<String, docker::SiteTraffic>,
    pub docker_error: Option<String>,
    pub sites: Vec<SiteRef>,
    /// Why the most recent poll failed; None after a successful one. The rest of the
    /// snapshot is then from the last successful poll (or empty when `checked_at` is 0).
    pub poll_error: Option<String>,
    /// Why Caddy's TLS logs couldn't be read on the last poll; ACME failures are then unchecked.
    pub log_error: Option<String>,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Fix {
    pub action: &'static str,
    pub label: String,
    pub params: Value,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Problem {
    pub id: String,
    pub kind: &'static str,
    pub severity: &'static str,
    pub host: Option<String>,
    pub subject: String,
    pub detail: String,
    pub since: Option<i64>,
    pub fixes: Vec<Fix>,
    pub muted: bool,
}

// ---------- DNS ----------

fn cloudflare_ranges() -> &'static [IpNet] {
    static R: OnceLock<Vec<IpNet>> = OnceLock::new();
    R.get_or_init(|| {
        [
            "173.245.48.0/20", "103.21.244.0/22", "103.22.200.0/22", "103.31.4.0/22", "141.101.64.0/18",
            "108.162.192.0/18", "190.93.240.0/20", "188.114.96.0/20", "197.234.240.0/22", "198.41.128.0/17",
            "162.158.0.0/15", "104.16.0.0/13", "104.24.0.0/14", "172.64.0.0/13", "131.0.72.0/22",
            "2400:cb00::/32", "2606:4700::/32", "2803:f800::/32", "2405:b500::/32", "2405:8100::/32",
            "2a06:98c0::/29", "2c0f:f248::/32",
        ]
        .iter()
        .map(|s| s.parse().expect("valid CIDR"))
        .collect()
    })
}

pub fn is_cloudflare_ip(ip: &IpAddr) -> bool {
    cloudflare_ranges().iter().any(|n| n.contains(ip))
}

/// Classify resolved addresses: any address that is neither expected nor Cloudflare -> Mismatch
/// (clients may pick it); otherwise any expected IP -> Ok; otherwise Proxied.
/// With no `expected` configured nothing can mismatch.
fn classify(ips: Vec<IpAddr>, expected: &[IpAddr]) -> DnsStatus {
    if ips.is_empty() {
        return DnsStatus::Unresolvable { error: "no addresses".into() };
    }
    if expected.is_empty() {
        DnsStatus::Ok { ips }
    } else if ips.iter().any(|i| !expected.contains(i) && !is_cloudflare_ip(i)) {
        DnsStatus::Mismatch { ips, expected: expected.to_vec() }
    } else if ips.iter().any(|i| expected.contains(i)) {
        DnsStatus::Ok { ips }
    } else {
        DnsStatus::Proxied { ips }
    }
}

/// Resolve `host` via the configured public resolvers (follows CNAMEs) and classify it.
pub async fn check_dns(resolver: &TokioAsyncResolver, expected: &[IpAddr], host: &str) -> DnsStatus {
    let fqdn = format!("{}.", host.trim_end_matches('.'));
    match resolver.lookup_ip(fqdn.as_str()).await {
        Ok(l) => {
            let mut ips: Vec<IpAddr> = l.iter().collect();
            ips.sort();
            ips.dedup();
            classify(ips, expected)
        }
        Err(e) => DnsStatus::Unresolvable { error: e.to_string() },
    }
}

/// Hosts worth a DNS check: public-looking names, no wildcards, not the catch-all.
fn dns_checkable(h: &str) -> bool {
    caddy::is_tls_host(h) && !h.contains('*') && h != "(any host)"
}

/// Use the Cloudflare API's proxied flag when Cloudflare owns the zone (public resolution
/// would only show Cloudflare's edge). Unproxied records, and everything else, are checked by
/// public resolution so both address families and resolution failures are covered.
async fn dns_status(state: &AppState, providers: &[Box<dyn Provider>], host: &str) -> DnsStatus {
    if providers.iter().any(|p| p.kind() == "cloudflare") {
        if let Some((p, zone)) = dns::route_zone(providers, host).await {
            if p.kind() == "cloudflare" {
                match p.records(&zone, host).await {
                    Ok(recs) if !recs.is_empty() => {
                        if recs.iter().any(|r| r.proxied == Some(true)) {
                            let ips: Vec<IpAddr> = recs.iter().filter_map(|r| r.content.parse().ok()).collect();
                            return DnsStatus::Proxied { ips };
                        }
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("cloudflare record lookup for {host} failed: {e:#}"),
                }
            }
        }
    }
    check_dns(&state.resolver, &state.cfg.expected_ips, host).await
}

// ---------- poller ----------

#[derive(Default)]
struct TickState {
    last_slow: Option<Instant>,
    dns: HashMap<String, DnsStatus>,
    certs: HashMap<String, Option<CertInfo>>,
}

/// Serialises ticks (poller vs. manual refresh) and carries the slow-refresh cache.
fn tick_state() -> &'static tokio::sync::Mutex<TickState> {
    static S: OnceLock<tokio::sync::Mutex<TickState>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Run one poll. `force_slow` re-checks DNS and certificates regardless of age.
async fn tick(state: &AppState, force_slow: bool) -> anyhow::Result<()> {
    let mut ts = tick_state().lock().await;

    // (a) sites
    let config = caddy::load_config(state).await.map_err(|e| match e {
        AppError::Upstream(m) | AppError::BadRequest(m) => anyhow::anyhow!(m),
        AppError::Internal(e) => e,
        _ => anyhow::anyhow!("loading Caddy config failed"),
    })?;
    let (_, extracted) = caddy::extract_sites(&config);
    let sites: Vec<SiteRef> = extracted
        .into_iter()
        .map(|(s, d)| SiteRef { hosts: s.hosts, dials: d.into_iter().collect(), tls_hosts: s.tls_hosts })
        .collect();

    // (b) probe dials; Db calls are synchronous so no lock is held across an await.
    let dials: BTreeSet<String> = sites.iter().flat_map(|s| s.dials.iter().cloned()).collect();
    let probes = join_all(dials.into_iter().map(|d| async move {
        let dd = d.clone();
        let r = tokio::task::spawn_blocking(move || caddy::tcp_probe(&dd)).await.unwrap_or((None, None));
        (d, r)
    }))
    .await;
    for (dial, (up, ms)) in probes {
        let Some(up) = up else { continue };
        match state.db.record_probe(&dial, up, ms.map(|m| m as i64)) {
            Ok(true) => tracing::info!("upstream {dial} is now {}", if up { "up" } else { "down" }),
            Ok(false) => {}
            Err(e) => return Err(e.context(format!("recording probe for {dial}"))),
        }
    }

    // (c) DNS + certs: everything on a slow refresh, otherwise only newly seen hosts.
    let slow = force_slow || ts.last_slow.map_or(true, |t| t.elapsed() >= SLOW_REFRESH);
    let hosts: BTreeSet<String> = sites.iter().flat_map(|s| s.hosts.iter().cloned()).collect();
    let dns_hosts: Vec<&String> = hosts.iter().filter(|h| dns_checkable(h)).filter(|h| slow || !ts.dns.contains_key(*h)).collect();
    if !dns_hosts.is_empty() {
        let providers = match dns::load_providers(state).await {
            Ok((p, errs)) => {
                for (kind, m) in errs {
                    tracing::warn!("DNS provider {kind} unusable: {m}");
                }
                p
            }
            Err(_) => vec![],
        };
        let res = join_all(dns_hosts.iter().map(|h| {
            let providers = &providers;
            async move { ((*h).clone(), dns_status(state, providers, h).await) }
        }))
        .await;
        ts.dns.extend(res);
    }
    if state.cfg.caddy_tls_addr.is_some() {
        // cert_for has its own 10-minute cache (CertCache), matching SLOW_REFRESH; a forced refresh bypasses it.
        // Only hosts on servers that serve TLS; an HTTP-only site has no certificate to find.
        let tls_hosts: BTreeSet<&String> = sites.iter().flat_map(|s| s.tls_hosts.iter()).collect();
        let cert_hosts: Vec<&String> =
            tls_hosts.into_iter().filter(|h| caddy::is_tls_host(h)).filter(|h| slow || !ts.certs.contains_key(*h)).collect();
        let res = join_all(cert_hosts.iter().map(|h| async move { ((*h).clone(), caddy::cert_for(state, h, force_slow).await) })).await;
        ts.certs.extend(res);
    } else {
        ts.certs.clear();
    }
    ts.dns.retain(|h, _| hosts.contains(h));
    ts.certs.retain(|h, _| sites.iter().any(|s| s.tls_hosts.contains(h)));
    if slow {
        ts.last_slow = Some(Instant::now());
    }

    // (d) containers, host diagnostics, self-network check, (e) TLS log ingest & traffic summary
    let mut log_error = None;
    let prev_traffic = state.health.read().await.traffic.clone();
    let (containers, caddy_networks, host_containers, stale_netns, missing_self_networks, traffic, docker_error) = match state.docker.clone() {
        None => (vec![], vec![], vec![], vec![], vec![], HashMap::new(), Some("Docker socket unavailable".to_string())),
        Some(d) => {
            let listed = docker::list_for_caddy(&d, &state.cfg.caddy_container, &state.cfg.docker_network).await;
            if let Err(e) = ingest_tls_logs(state, &d).await {
                tracing::warn!("reading {} logs: {e:#}", state.cfg.caddy_container);
                log_error = Some(format!("Reading logs from container {}: {e:#}", state.cfg.caddy_container));
            }
            let traffic = if slow { docker::log_traffic_summary(&d, &state.cfg.caddy_container).await } else { prev_traffic };
            match listed {
                Ok((nets, l)) => {
                    let (host_c, stale) = docker::host_diagnostics(&d).await.unwrap_or_default();
                    let missing_self = docker::missing_self_networks(&d, &nets).await;
                    (l, nets, host_c, stale, missing_self, traffic, None)
                }
                Err(e) => (vec![], vec![], vec![], vec![], vec![], traffic, Some(format!("{e:#}"))),
            }
        }
    };
    if log_error.is_none() && state.docker.is_none() {
        log_error = Some("Docker socket unavailable".to_string());
    }

    let snap = Snapshot {
        checked_at: db::now(),
        dns: ts.dns.clone(),
        certs: ts.certs.clone(),
        containers,
        caddy_networks,
        host_containers,
        stale_netns,
        missing_self_networks,
        traffic,
        docker_error,
        sites,
        poll_error: None,
        log_error,
    };
    *state.health.write().await = snap.clone();
    dispatch_webhooks(state, &snap).await;
    Ok(())
}

/// Run a tick, recording a failure in the published snapshot (keeping its last good data).
async fn run_tick(state: &AppState, force_slow: bool) -> anyhow::Result<()> {
    let res = tick(state, force_slow).await;
    if let Err(e) = &res {
        state.health.write().await.poll_error = Some(format!("{e:#}"));
    }
    res
}

async fn ingest_tls_logs(state: &AppState, d: &bollard::Docker) -> anyhow::Result<()> {
    let now = db::now();
    let since = state.db.kv_get(TLS_LOG_CURSOR)?.and_then(|s| s.parse::<i64>().ok()).unwrap_or(now - TLS_LOG_LOOKBACK);
    let lines = docker::caddy_tls_logs(d, &state.cfg.caddy_container, since).await?;
    for l in lines {
        record_tls_line(&state.db, &l)?;
    }
    state.db.kv_set(TLS_LOG_CURSOR, &now.to_string())?;
    Ok(())
}

/// Store a TLS log line as an event, or clear the host's events when it reports success.
fn record_tls_line(db: &db::Db, l: &docker::LogLine) -> anyhow::Result<()> {
    let Some(host) = l.identifier.as_deref() else { return Ok(()) };
    if l.msg.contains("certificate obtained successfully") || l.msg.contains("certificate renewed successfully") {
        db.clear_tls_events(host)?;
    } else if l.level == "error" || l.level == "warn" {
        let mut msg = match &l.error {
            Some(e) => format!("{}: {e}", l.msg),
            None => l.msg.clone(),
        };
        if msg.len() > 500 {
            let mut cut = 500;
            while !msg.is_char_boundary(cut) {
                cut -= 1;
            }
            msg.truncate(cut);
        }
        db.add_tls_event(host, l.ts, &l.level, &l.logger, &msg)?;
    }
    Ok(())
}

/// Start the background poller. The first tick runs immediately.
pub fn spawn_poller(state: AppState) {
    tokio::spawn(async move {
        let mut iv = tokio::time::interval(state.cfg.poll_interval);
        iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            iv.tick().await;
            if let Err(e) = run_tick(&state, false).await {
                tracing::warn!("health poll failed: {e:#}");
            }
        }
    });
}

// ---------- problems ----------

pub struct Inputs<'a> {
    pub snapshot: &'a Snapshot,
    pub status: &'a [UpstreamStatus],
    pub tls_events: &'a [TlsEvent],
    pub providers_configured: bool,
    /// `EXPECTED_IPS`; an unresolvable host's DNS fix points at the first IPv4 one.
    pub expected_ips: &'a [IpAddr],
    pub docker_ignore: &'a [String],
    pub docker_allow_restart: bool,
    /// Whether a `remove_site` fix may be offered for this host (`check_removable` is Ok).
    pub removable: &'a dyn Fn(&str) -> bool,
}

fn fix(action: &'static str, label: &str, params: Value) -> Fix {
    Fix { action, label: label.into(), params }
}

fn severity_rank(s: &str) -> u8 {
    match s {
        "error" => 0,
        "warn" => 1,
        _ => 2,
    }
}

/// Whether a mismatch involves the A records: an unexpected, non-Cloudflare IPv4 address, or no
/// IPv4 address at all when one is expected. Otherwise only AAAA records are wrong.
fn a_records_wrong(ips: &[IpAddr], expected: &[IpAddr]) -> bool {
    let v4: Vec<&IpAddr> = ips.iter().filter(|i| i.is_ipv4()).collect();
    v4.iter().any(|i| !expected.contains(i) && !is_cloudflare_ip(i)) || (v4.is_empty() && expected.iter().any(|i| i.is_ipv4()))
}

/// Whether a certificate's DNS SANs cover `host`. A `*.` SAN covers exactly one label.
pub(crate) fn cert_covers(sans: &[String], host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    sans.iter().map(|s| s.to_ascii_lowercase()).any(|san| {
        san == host
            || san.strip_prefix("*.").is_some_and(|suf| host.split_once('.').is_some_and(|(label, rest)| rest == suf && !label.is_empty() && label != "*"))
    })
}

/// Pure rule evaluation; see PLAN.md T5 for the rules.
pub fn problems(inp: &Inputs) -> Vec<Problem> {
    let snap = inp.snapshot;
    let mut out = vec![];
    let removal = |host: &str| -> Vec<Fix> {
        if (inp.removable)(host) {
            vec![fix("remove_site", "Remove site", json!({ "host": host }))]
        } else {
            vec![]
        }
    };
    let set_dns = |host: &str| -> Option<Fix> {
        if !inp.providers_configured {
            return None;
        }
        // A records only: no fix when no IPv4 address is expected, or when only AAAA is wrong.
        let ip = match snap.dns.get(host)? {
            DnsStatus::Mismatch { ips, expected } if a_records_wrong(ips, expected) => dns::first_ipv4(expected)?,
            DnsStatus::Unresolvable { .. } => dns::first_ipv4(inp.expected_ips)?,
            _ => return None,
        };
        Some(fix("set_dns", "Set DNS record", json!({ "host": host, "ip": ip.to_string() })))
    };

    // DNS
    for (host, st) in &snap.dns {
        let (kind, detail) = match st {
            DnsStatus::Mismatch { ips, expected } => (
                "dns_mismatch",
                if a_records_wrong(ips, expected) {
                    format!("Resolves to {} but expected {}", join(ips), join(expected))
                } else {
                    format!(
                        "Resolves to {} but expected {}. The A records are correct; fix the AAAA (IPv6) records at your DNS provider",
                        join(ips),
                        join(expected)
                    )
                },
            ),
            DnsStatus::Unresolvable { error } => ("dns_unresolvable", format!("Does not resolve: {error}")),
            _ => continue,
        };
        let mut fixes: Vec<Fix> = set_dns(host).into_iter().collect();
        fixes.extend(removal(host));
        out.push(Problem { id: format!("{kind}:{host}"), kind, severity: "error", host: Some(host.clone()), subject: host.clone(), detail, since: None, fixes, muted: false });
    }

    // Certificates
    for (host, cert) in &snap.certs {
        match cert {
            None => out.push(Problem {
                id: format!("cert_missing:{host}"),
                kind: "cert_missing",
                severity: "error",
                host: Some(host.clone()),
                subject: host.clone(),
                detail: "No certificate is being served for this host".into(),
                since: None,
                fixes: removal(host),
                muted: false,
            }),
            Some(c) if !cert_covers(&c.sans, host) => out.push(Problem {
                id: format!("cert_hostname_mismatch:{host}"),
                kind: "cert_hostname_mismatch",
                severity: "error",
                host: Some(host.clone()),
                subject: host.clone(),
                detail: format!("The served certificate does not cover this host (it covers {})", if c.sans.is_empty() { "no DNS names".into() } else { c.sans.join(", ") }),
                since: None,
                fixes: removal(host),
                muted: false,
            }),
            _ => {}
        }
        match cert {
            Some(c) if c.days_left < 14 => out.push(Problem {
                id: format!("cert_expiring:{host}"),
                kind: "cert_expiring",
                severity: if c.days_left < 7 { "error" } else { "warn" },
                host: Some(host.clone()),
                subject: host.clone(),
                detail: if c.days_left < 0 {
                    format!("Certificate expired {} days ago ({})", -c.days_left, c.not_after)
                } else {
                    format!("Certificate expires in {} days ({})", c.days_left, c.not_after)
                },
                since: None,
                fixes: vec![],
                muted: false,
            }),
            _ => {}
        }
    }

    // ACME failures: newest event per host (rows arrive ordered by host, at DESC, but don't rely on it).
    let mut latest: BTreeMap<&str, (&TlsEvent, usize)> = BTreeMap::new();
    // Only hosts still served over TLS (a wildcard cert covers its nested sites).
    let active = |h: &str| {
        let ev_host = [h.to_string()];
        snap.sites.iter().flat_map(|s| s.tls_hosts.iter()).any(|s| cert_covers(&ev_host, s))
    };
    for ev in inp.tls_events.iter().filter(|ev| active(&ev.host)) {
        let e = latest.entry(ev.host.as_str()).or_insert((ev, 0));
        e.1 += 1;
        if ev.at > e.0.at {
            e.0 = ev;
        }
    }
    for (host, (ev, n)) in latest {
        let mut fixes = removal(host);
        if matches!(snap.dns.get(host), Some(DnsStatus::Mismatch { .. } | DnsStatus::Unresolvable { .. })) {
            fixes.extend(set_dns(host));
        }
        let more = if n > 1 { format!(" (+{} more)", n - 1) } else { String::new() };
        out.push(Problem {
            id: format!("acme_failure:{host}"),
            kind: "acme_failure",
            severity: "error",
            host: Some(host.to_string()),
            subject: host.to_string(),
            detail: format!("{}{more}", ev.msg),
            since: Some(ev.at),
            fixes,
            muted: false,
        });
    }

    // Upstreams: only dials still in the config.
    let site_of_dial = |dial: &str| snap.sites.iter().find(|s| s.dials.iter().any(|d| d == dial));
    // Unix socket dials aren't probed; ignore any stale rows recorded for them.
    for st in inp.status.iter().filter(|s| !s.up && !docker::is_unix_dial(&s.dial)) {
        let Some(site) = site_of_dial(&st.dial) else { continue };
        let host = site.hosts.first().cloned();
        out.push(Problem {
            id: format!("upstream_down:{}", st.dial),
            kind: "upstream_down",
            severity: "error",
            host: host.clone(),
            subject: st.dial.clone(),
            detail: format!("Upstream {} is not accepting connections", st.dial),
            since: Some(st.since),
            fixes: site_fixes(host.as_deref(), &removal),
            muted: false,
        });
    }

    // Containers (only when Docker could be listed).
    if snap.docker_error.is_none() {
        let mut seen = BTreeSet::new();
        let caddy_nets_str = if snap.caddy_networks.is_empty() {
            "the Caddy network".to_string()
        } else {
            snap.caddy_networks.join(", ")
        };
        for site in &snap.sites {
            for dial in &site.dials {
                let h = docker::dial_host(dial);
                if docker::is_container_like(h) && docker::match_dial(h, &snap.containers).is_none() && seen.insert(dial.clone()) {
                    let host = site.hosts.first().cloned();
                    let (kind, detail) = match docker::match_host_container(h, &snap.host_containers) {
                        Some(hc) if hc.state != "running" => (
                            "container_stopped",
                            format!("Container {} exists on Docker host but is {} ({})", hc.name, hc.state, hc.status),
                        ),
                        Some(hc) => {
                            let nets = if hc.networks.is_empty() { "no network".into() } else { hc.networks.join(", ") };
                            (
                                "container_wrong_network",
                                format!("Container {} is running on {}, not on Caddy's networks ({})", hc.name, nets, caddy_nets_str),
                            )
                        }
                        None => (
                            "container_missing",
                            format!("No container named {h} on {caddy_nets_str}"),
                        ),
                    };
                    let mut fixes = site_fixes(host.as_deref(), &removal);
                    if kind == "container_stopped" && inp.docker_allow_restart {
                        if let Some(hc) = docker::match_host_container(h, &snap.host_containers) {
                            fixes.insert(0, fix("restart_container", "Restart container", json!({ "container": hc.name })));
                        }
                    }
                    out.push(Problem {
                        id: format!("{kind}:{dial}"),
                        kind,
                        severity: "error",
                        host: host.clone(),
                        subject: dial.clone(),
                        detail,
                        since: None,
                        fixes,
                        muted: false,
                    });
                }
            }
        }
        for stale in &snap.stale_netns {
            let fixes = if inp.docker_allow_restart {
                vec![fix("restart_container", "Restart container", json!({ "container": stale.child }))]
            } else {
                vec![]
            };
            out.push(Problem {
                id: format!("stale_netns:{}", stale.child),
                kind: "stale_netns",
                severity: "warn",
                host: None,
                subject: stale.child.clone(),
                detail: format!(
                    "Container {} shares {}'s network namespace but started before {} restarted — restart {} to restore connectivity",
                    stale.child, stale.parent, stale.parent, stale.child
                ),
                since: None,
                fixes,
                muted: false,
            });
        }
        let used: Vec<&str> = snap.sites.iter().flat_map(|s| s.dials.iter()).map(|d| docker::dial_host(d)).collect();
        for c in &snap.containers {
            if inp.docker_ignore.iter().any(|i| *i == c.name) {
                continue;
            }
            if used.iter().any(|h| docker::match_dial(h, std::slice::from_ref(c)).is_some()) {
                continue;
            }
            out.push(Problem {
                id: format!("orphan_container:{}", c.name),
                kind: "orphan_container",
                severity: "info",
                host: None,
                subject: c.name.clone(),
                detail: format!("{} ({}) is on the network but no site proxies to it", c.name, c.image),
                since: None,
                fixes: vec![],
                muted: false,
            });
        }
    }

    out.sort_by(|a, b| {
        severity_rank(a.severity)
            .cmp(&severity_rank(b.severity))
            .then_with(|| a.host.is_none().cmp(&b.host.is_none()))
            .then_with(|| a.host.cmp(&b.host))
            .then_with(|| a.kind.cmp(b.kind))
            .then_with(|| a.subject.cmp(&b.subject))
    });
    out
}

fn site_fixes(host: Option<&str>, removal: &dyn Fn(&str) -> Vec<Fix>) -> Vec<Fix> {
    let Some(h) = host.filter(|h| *h != "(any host)") else { return vec![] };
    let mut f = vec![fix("edit_site", "Edit site", json!({ "host": h }))];
    f.extend(removal(h));
    f
}

fn join(ips: &[IpAddr]) -> String {
    if ips.is_empty() {
        return "(none)".into();
    }
    ips.iter().map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
}

// ---------- handlers ----------

/// `GET /api/problems`
pub async fn problems_handler(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let snap = state.health.read().await.clone();
    let status = state.db.upstream_status_all()?;
    let tls = state.db.tls_events()?;
    let providers_configured = state.cfg.secret_key.is_some() && !state.db.list_dns_providers()?.is_empty();
    let caddyfile = match &state.cfg.caddyfile {
        Some(p) => tokio::fs::read_to_string(p).await.ok(),
        None => None,
    };
    let removable = |h: &str| caddyfile.as_deref().is_some_and(|c| caddy::check_removable(&state, c, h).is_ok());
    let mut list = problems(&Inputs {
        snapshot: &snap,
        status: &status,
        tls_events: &tls,
        providers_configured,
        expected_ips: &state.cfg.expected_ips,
        docker_ignore: &state.cfg.docker_ignore,
        docker_allow_restart: state.cfg.docker_allow_restart,
        removable: &removable,
    });
    let muted = state.db.list_muted_sites()?;
    let muted_hosts: BTreeSet<String> = muted.iter().map(|m| m.host.to_ascii_lowercase()).collect();
    for p in &mut list {
        if let Some(h) = &p.host {
            if muted_hosts.contains(&h.to_ascii_lowercase()) {
                p.muted = true;
            }
        }
    }
    let network_warning = if snap.missing_self_networks.is_empty() {
        None
    } else {
        Some(format!(
            "Caddy is attached to {} but Caddyshack is not; upstream probes for containers on those networks may fail until Caddyshack joins them.",
            snap.missing_self_networks.join(", ")
        ))
    };
    Ok(Json(json!({
        "checked_at": snap.checked_at,
        "poll_error": snap.poll_error,
        "log_error": snap.log_error,
        "docker_error": snap.docker_error,
        "network_warning": network_warning,
        "muted": muted,
        "problems": list,
    })))
}

#[derive(Deserialize)]
pub struct MuteReq {
    pub host: String,
    pub duration_hours: Option<i64>,
    #[serde(default)]
    pub reason: String,
}

/// `POST /api/problems/mute`
pub async fn mute_site(State(state): State<AppState>, _auth: AuthUser, Json(req): Json<MuteReq>) -> AppResult<Json<Value>> {
    let host = req.host.trim();
    if host.is_empty() {
        return Err(AppError::BadRequest("host is required".into()));
    }
    let until = req.duration_hours.filter(|&h| h > 0).map(|h| db::now() + h * 3600);
    state.db.mute_site(host, until, req.reason.trim())?;
    Ok(Json(json!({ "ok": true, "host": host.to_ascii_lowercase(), "until": until })))
}

/// `DELETE /api/problems/mute/{host}`
pub async fn unmute_site(State(state): State<AppState>, _auth: AuthUser, Path(host): Path<String>) -> AppResult<Json<Value>> {
    let removed = state.db.unmute_site(&host)?;
    Ok(Json(json!({ "ok": true, "removed": removed })))
}

// ---------- alert webhooks ----------

async fn send_webhook(http: &reqwest::Client, wh: &db::Webhook, event: &str, title: &str, message: &str) -> anyhow::Result<()> {
    let req = match wh.kind.as_str() {
        "discord" => http.post(&wh.url).json(&json!({ "content": format!("**{title}**\n{message}") })),
        "slack" => http.post(&wh.url).json(&json!({ "text": format!("*{title}*\n{message}") })),
        "ntfy" => http.post(&wh.url).header("Title", title).body(message.to_string()),
        _ => http.post(&wh.url).json(&json!({
            "event": event,
            "title": title,
            "message": message,
            "timestamp": db::now(),
        })),
    };
    let resp = req.send().await?;
    if !resp.status().is_success() {
        anyhow::bail!("webhook returned HTTP {}", resp.status());
    }
    Ok(())
}

async fn dispatch_webhooks(state: &AppState, snap: &Snapshot) {
    let Ok(hooks) = state.db.list_webhooks() else { return };
    let active_hooks: Vec<db::Webhook> = hooks.into_iter().filter(|h| h.enabled).collect();
    if active_hooks.is_empty() {
        return;
    }
    let muted: BTreeSet<String> = state
        .db
        .list_muted_sites()
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.host.to_ascii_lowercase())
        .collect();
    let statuses = state.db.upstream_status_all().unwrap_or_default();
    let now = db::now();

    for st in &statuses {
        let Some(site) = snap.sites.iter().find(|s| s.dials.iter().any(|d| d == &st.dial)) else { continue };
        let host = site.hosts.first().cloned().unwrap_or_else(|| st.dial.clone());
        if muted.contains(&host.to_ascii_lowercase()) {
            continue;
        }
        let key = format!("down:{}", st.dial);
        let was_sent = state.db.alert_sent(&key).unwrap_or(false);
        if !st.up && !was_sent {
            let down_for = now - st.since;
            let mut fired = false;
            for wh in &active_hooks {
                if down_for >= wh.grace_secs {
                    if let Err(e) = send_webhook(
                        &state.http,
                        wh,
                        "upstream_down",
                        &format!("Caddyshack: {host} is down"),
                        &format!("Upstream {} has been unreachable for {}s.", st.dial, down_for),
                    )
                    .await
                    {
                        tracing::warn!("webhook {} failed: {e:#}", wh.name);
                    } else {
                        fired = true;
                    }
                }
            }
            if fired {
                let _ = state.db.mark_alert_sent(&key);
            }
        } else if st.up && was_sent {
            for wh in &active_hooks {
                let _ = send_webhook(
                    &state.http,
                    wh,
                    "upstream_recovered",
                    &format!("Caddyshack: {host} recovered"),
                    &format!("Upstream {} is accepting connections again.", st.dial),
                )
                .await;
            }
            let _ = state.db.clear_alert_sent(&key);
        }
    }

    for (host, cert) in &snap.certs {
        if muted.contains(&host.to_ascii_lowercase()) {
            continue;
        }
        let key = format!("cert:{host}");
        let was_sent = state.db.alert_sent(&key).unwrap_or(false);
        let urgent = cert.as_ref().is_some_and(|c| c.days_left < 7);
        if urgent && !was_sent {
            let days = cert.as_ref().unwrap().days_left;
            for wh in &active_hooks {
                let _ = send_webhook(
                    &state.http,
                    wh,
                    "cert_expiring",
                    &format!("Caddyshack: certificate expiring for {host}"),
                    &format!("TLS certificate for {host} expires in {days} day(s)."),
                )
                .await;
            }
            let _ = state.db.mark_alert_sent(&key);
        } else if !urgent && was_sent {
            let _ = state.db.clear_alert_sent(&key);
        }
    }
}

pub async fn list_webhooks(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    Ok(Json(json!({ "webhooks": state.db.list_webhooks()? })))
}

#[derive(Deserialize)]
pub struct CreateWebhookReq {
    name: String,
    kind: String,
    url: String,
    #[serde(default = "default_grace")]
    grace_secs: i64,
}

fn default_grace() -> i64 {
    180
}

pub async fn create_webhook(State(state): State<AppState>, _auth: AuthUser, Json(req): Json<CreateWebhookReq>) -> AppResult<Json<Value>> {
    let name = req.name.trim();
    let url = req.url.trim();
    if name.is_empty() || url.is_empty() {
        return Err(AppError::BadRequest("name and url are required".into()));
    }
    if !matches!(req.kind.as_str(), "generic" | "discord" | "slack" | "ntfy") {
        return Err(AppError::BadRequest("kind must be generic, discord, slack, or ntfy".into()));
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(AppError::BadRequest("url must start with http:// or https://".into()));
    }
    let id = state.db.add_webhook(name, &req.kind, url, req.grace_secs)?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

pub async fn delete_webhook(State(state): State<AppState>, _auth: AuthUser, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let removed = state.db.delete_webhook(id)?;
    Ok(Json(json!({ "ok": true, "removed": removed })))
}

pub async fn test_webhook(State(state): State<AppState>, _auth: AuthUser, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    let Some(wh) = state.db.get_webhook(id)? else {
        return Err(AppError::NotFound);
    };
    send_webhook(&state.http, &wh, "test", "Caddyshack test alert", "Webhook notifications are working!")
        .await
        .map_err(|e| AppError::Upstream(format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}

/// `POST /api/health/refresh`: run one full tick now (waits for any tick in progress).
pub async fn refresh(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    run_tick(&state, true).await.map_err(|e| AppError::Upstream(format!("{e:#}")))?;
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn container(name: &str) -> Container {
        Container {
            id: "id".into(),
            name: name.into(),
            image: "img".into(),
            state: "running".into(),
            status: "Up".into(),
            aliases: vec![name.into()],
            networks: vec!["caddy_default".into()],
            ip: None,
            ipv6: None,
            ports: vec![],
            created: 0,
        }
    }

    fn cert(days: i32) -> CertInfo {
        CertInfo { subject: "s".into(), issuer: "i".into(), not_before: "a".into(), not_after: "b".into(), days_left: days, sans: vec!["*.example.com".into()] }
    }

    fn site(host: &str, dials: &[&str]) -> SiteRef {
        SiteRef { hosts: vec![host.into()], dials: dials.iter().map(|s| s.to_string()).collect(), tls_hosts: vec![host.into()] }
    }

    fn snapshot() -> Snapshot {
        let mut s = Snapshot { checked_at: 100, ..Default::default() };
        s.sites = vec![
            site("ok.example.com", &["web:80"]),
            site("bad.example.com", &["gone:80"]),
            site("down.example.com", &["10.0.0.9:80"]),
        ];
        s.containers = vec![container("web"), container("stray"), container("caddy")];
        s.dns.insert("ok.example.com".into(), DnsStatus::Ok { ips: vec![ip("1.2.3.4")] });
        s.dns.insert("cf.example.com".into(), DnsStatus::Proxied { ips: vec![ip("104.16.0.1")] });
        s.dns.insert("bad.example.com".into(), DnsStatus::Mismatch { ips: vec![ip("9.9.9.9")], expected: vec![ip("1.2.3.4")] });
        s.dns.insert("nx.example.com".into(), DnsStatus::Unresolvable { error: "NXDOMAIN".into() });
        s.certs.insert("ok.example.com".into(), Some(cert(60)));
        s.certs.insert("soon.example.com".into(), Some(cert(10)));
        s.certs.insert("urgent.example.com".into(), Some(cert(3)));
        s.certs.insert("bad.example.com".into(), None);
        s.certs.insert("other.example.com".into(), Some(CertInfo { sans: vec!["fallback.test".into()], ..cert(60) }));
        s
    }

    fn status() -> Vec<UpstreamStatus> {
        vec![
            UpstreamStatus { dial: "10.0.0.9:80".into(), up: false, since: 50, last_checked: 100, last_latency_ms: None },
            UpstreamStatus { dial: "web:80".into(), up: true, since: 10, last_checked: 100, last_latency_ms: Some(1) },
            UpstreamStatus { dial: "old:80".into(), up: false, since: 5, last_checked: 6, last_latency_ms: None },
        ]
    }

    fn tls() -> Vec<TlsEvent> {
        let ev = |at, msg: &str| TlsEvent { host: "bad.example.com".into(), at, level: "error".into(), logger: "tls.obtain".into(), msg: msg.into() };
        vec![ev(70, "could not get certificate: newer"), ev(60, "older")]
    }

    fn run(providers: bool, removable: &dyn Fn(&str) -> bool) -> Vec<Problem> {
        let snap = snapshot();
        let st = status();
        let ev = tls();
        let ignore = vec!["caddy".to_string()];
        problems(&Inputs { snapshot: &snap, status: &st, tls_events: &ev, providers_configured: providers, expected_ips: &[ip("1.2.3.4")], docker_ignore: &ignore, docker_allow_restart: false, removable })
    }

    fn find<'a>(ps: &'a [Problem], id: &str) -> &'a Problem {
        ps.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("missing {id}: {:#?}", ps.iter().map(|p| &p.id).collect::<Vec<_>>()))
    }

    fn actions(p: &Problem) -> Vec<&str> {
        p.fixes.iter().map(|f| f.action).collect()
    }

    #[test]
    fn every_kind_is_reported() {
        let ps = run(true, &|_| true);
        let kinds: BTreeSet<&str> = ps.iter().map(|p| p.kind).collect();
        for k in ["dns_mismatch", "dns_unresolvable", "cert_expiring", "cert_missing", "acme_failure", "upstream_down", "container_missing", "orphan_container"] {
            assert!(kinds.contains(k), "missing kind {k}");
        }
        // Nothing for healthy/proxied hosts, the up dial, the stale dial or the ignored container.
        assert!(!ps.iter().any(|p| p.host.as_deref() == Some("ok.example.com")));
        assert!(!ps.iter().any(|p| p.subject.contains("cf.example.com")));
        assert!(!ps.iter().any(|p| p.subject == "old:80" || p.subject == "web:80"));
        assert!(!ps.iter().any(|p| p.subject == "caddy"));
    }

    #[test]
    fn dns_rules() {
        let ps = run(true, &|_| true);
        let m = find(&ps, "dns_mismatch:bad.example.com");
        assert_eq!(m.severity, "error");
        assert_eq!(actions(m), ["set_dns", "remove_site"]);
        assert_eq!(m.fixes[0].params["ip"], "1.2.3.4");
        let u = find(&ps, "dns_unresolvable:nx.example.com");
        assert_eq!(actions(u), ["set_dns", "remove_site"]);
        assert_eq!(u.fixes[0].params["ip"], "1.2.3.4");
        // No usable IPv4 address to point an unresolvable host at: no set_dns fix.
        let snap = snapshot();
        for exp in [vec![], vec![ip("2001:db8::1")]] {
            let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: true, expected_ips: &exp, docker_ignore: &[], docker_allow_restart: false, removable: &|_| false });
            assert!(find(&ps, "dns_unresolvable:nx.example.com").fixes.is_empty());
        }

        let ps = run(false, &|_| false);
        assert!(find(&ps, "dns_mismatch:bad.example.com").fixes.is_empty());
    }

    #[test]
    fn cert_rules() {
        let ps = run(false, &|_| true);
        assert_eq!(find(&ps, "cert_expiring:soon.example.com").severity, "warn");
        assert_eq!(find(&ps, "cert_expiring:urgent.example.com").severity, "error");
        let m = find(&ps, "cert_missing:bad.example.com");
        assert_eq!(m.severity, "error");
        assert!(!ps.iter().any(|p| p.id == "cert_expiring:ok.example.com"));
        assert!(!ps.iter().any(|p| p.id == "cert_hostname_mismatch:ok.example.com"));
        assert_eq!(find(&ps, "cert_hostname_mismatch:other.example.com").severity, "error");
    }

    #[test]
    fn cert_hostname_coverage() {
        let sans = vec!["*.Example.com".to_string(), "example.com".to_string()];
        assert!(cert_covers(&sans, "a.example.com"));
        assert!(cert_covers(&sans, "example.com"));
        assert!(cert_covers(&sans, "*.example.com"));
        assert!(!cert_covers(&sans, "a.b.example.com"));
        assert!(!cert_covers(&sans, "example.org"));
        assert!(!cert_covers(&[], "a.example.com"));
    }

    #[test]
    fn aaaa_only_mismatch_offers_no_fix() {
        let mut snap = snapshot();
        let exp = [ip("1.2.3.4")];
        snap.dns.insert("bad.example.com".into(), DnsStatus::Mismatch { ips: vec![ip("1.2.3.4"), ip("2001:db8::9")], expected: exp.to_vec() });
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: true, expected_ips: &exp, docker_ignore: &[], docker_allow_restart: false, removable: &|_| false });
        let p = find(&ps, "dns_mismatch:bad.example.com");
        assert!(p.fixes.is_empty());
        assert!(p.detail.contains("AAAA"));
        snap.dns.insert("bad.example.com".into(), DnsStatus::Mismatch { ips: vec![ip("9.9.9.9"), ip("2001:db8::9")], expected: exp.to_vec() });
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: true, expected_ips: &exp, docker_ignore: &[], docker_allow_restart: false, removable: &|_| false });
        assert_eq!(actions(find(&ps, "dns_mismatch:bad.example.com")), ["set_dns"]);
    }

    #[test]
    fn acme_rules() {
        let ps = run(true, &|_| true);
        let a = find(&ps, "acme_failure:bad.example.com");
        assert_eq!(a.since, Some(70));
        assert!(a.detail.starts_with("could not get certificate: newer"));
        assert!(a.detail.contains("+1 more"));
        assert_eq!(actions(a), ["remove_site", "set_dns"]);
        // No set_dns without providers; no remove_site when not removable.
        let ps = run(false, &|_| false);
        assert!(find(&ps, "acme_failure:bad.example.com").fixes.is_empty());
    }

    #[test]
    fn acme_events_for_removed_hosts_are_ignored() {
        let snap = snapshot();
        let ev = |host: &str| TlsEvent { host: host.into(), at: 1, level: "error".into(), logger: "tls.obtain".into(), msg: "m".into() };
        let evs = vec![ev("gone.example.com"), ev("*.example.com")];
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &evs, providers_configured: false, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| true });
        assert!(!ps.iter().any(|p| p.id == "acme_failure:gone.example.com"));
        assert!(ps.iter().any(|p| p.id == "acme_failure:*.example.com"));
        // Switching a site to HTTP-only drops its stored failure.
        let mut snap = snapshot();
        let evs = vec![ev(&snap.sites[0].hosts[0].clone())];
        let id = format!("acme_failure:{}", evs[0].host);
        let run = |snap: &Snapshot| problems(&Inputs { snapshot: snap, status: &[], tls_events: &evs, providers_configured: false, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| true });
        assert!(run(&snap).iter().any(|p| p.id == id));
        snap.sites[0].tls_hosts.clear();
        assert!(!run(&snap).iter().any(|p| p.id == id));
    }

    #[test]
    fn ipv6_only_expected_offers_no_a_record() {
        let mut snap = snapshot();
        snap.dns.insert("bad.example.com".into(), DnsStatus::Mismatch { ips: vec![ip("9.9.9.9")], expected: vec![ip("2001:db8::1")] });
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: true, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| false });
        assert!(find(&ps, "dns_mismatch:bad.example.com").fixes.is_empty());
        snap.dns.insert("bad.example.com".into(), DnsStatus::Mismatch { ips: vec![], expected: vec![ip("2001:db8::1"), ip("192.0.2.1")] });
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: true, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| false });
        assert_eq!(find(&ps, "dns_mismatch:bad.example.com").fixes[0].params["ip"], "192.0.2.1");
    }

    #[test]
    fn renewal_success_clears_failures() {
        let db = db::Db::open(":memory:").unwrap();
        let line = |level: &str, msg: &str| docker::LogLine { ts: 1, level: level.into(), logger: "tls.renew".into(), msg: msg.into(), identifier: Some("a.example.com".into()), error: None };
        record_tls_line(&db, &line("error", "could not renew certificate")).unwrap();
        assert_eq!(db.tls_events().unwrap().len(), 1);
        record_tls_line(&db, &line("info", "certificate renewed successfully")).unwrap();
        assert!(db.tls_events().unwrap().is_empty());
    }

    #[test]
    fn upstream_and_container_rules() {
        let ps = run(false, &|h| h != "down.example.com");
        let d = find(&ps, "upstream_down:10.0.0.9:80");
        assert_eq!(d.since, Some(50));
        assert_eq!(d.host.as_deref(), Some("down.example.com"));
        assert_eq!(actions(d), ["edit_site"]); // not removable
        let c = find(&ps, "container_missing:gone:80");
        assert_eq!(c.host.as_deref(), Some("bad.example.com"));
        assert_eq!(actions(c), ["edit_site", "remove_site"]);
        let o = find(&ps, "orphan_container:stray");
        assert_eq!(o.severity, "info");
        assert!(o.fixes.is_empty() && o.host.is_none());
        assert!(!ps.iter().any(|p| p.id == "orphan_container:web"));
    }

    #[test]
    fn unix_socket_dials_are_unprobed_and_not_containers() {
        let mut snap = snapshot();
        snap.sites.push(site("php.example.com", &["unix//var/php.sock"]));
        let st = vec![UpstreamStatus { dial: "unix//var/php.sock".into(), up: false, since: 1, last_checked: 2, last_latency_ms: None }];
        let ps = problems(&Inputs { snapshot: &snap, status: &st, tls_events: &[], providers_configured: false, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| true });
        assert!(!ps.iter().any(|p| p.subject.contains("unix")));
    }

    #[test]
    fn docker_error_suppresses_container_rules() {
        let mut snap = snapshot();
        snap.docker_error = Some("no socket".into());
        snap.containers.clear();
        let ps = problems(&Inputs { snapshot: &snap, status: &[], tls_events: &[], providers_configured: false, expected_ips: &[], docker_ignore: &[], docker_allow_restart: false, removable: &|_| true });
        assert!(!ps.iter().any(|p| p.kind == "container_missing" || p.kind == "orphan_container"));
    }

    #[test]
    fn sorted_by_severity_then_host() {
        let ps = run(true, &|_| true);
        let ranks: Vec<u8> = ps.iter().map(|p| severity_rank(p.severity)).collect();
        assert!(ranks.windows(2).all(|w| w[0] <= w[1]));
        let errors: Vec<&Option<String>> = ps.iter().filter(|p| p.severity == "error").map(|p| &p.host).collect();
        assert!(errors.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(ps.last().unwrap().kind, "orphan_container");
    }

    #[test]
    fn classify_dns() {
        let exp = [ip("1.2.3.4")];
        assert!(matches!(classify(vec![ip("1.2.3.4"), ip("::1")], &exp), DnsStatus::Mismatch { .. }));
        assert!(matches!(classify(vec![ip("1.2.3.4"), ip("5.6.7.8")], &exp), DnsStatus::Mismatch { .. }));
        assert!(matches!(classify(vec![ip("1.2.3.4"), ip("104.16.1.1")], &exp), DnsStatus::Ok { .. }));
        assert!(matches!(classify(vec![ip("104.16.1.1"), ip("2606:4700::1")], &exp), DnsStatus::Proxied { .. }));
        assert!(matches!(classify(vec![ip("9.9.9.9")], &exp), DnsStatus::Mismatch { .. }));
        assert!(matches!(classify(vec![ip("9.9.9.9")], &[]), DnsStatus::Ok { .. }));
        assert!(matches!(classify(vec![], &exp), DnsStatus::Unresolvable { .. }));
        assert!(dns_checkable("a.example.com"));
        assert!(!dns_checkable("*.example.com"));
        assert!(!dns_checkable("(any host)"));
        assert!(!dns_checkable("localhost"));
    }

    #[test]
    fn http_only_servers_expect_no_tls() {
        let tls = |v: Value| caddy::serves_tls(&v, 80);
        assert!(tls(json!({ "listen": [":443"] })));
        assert!(!tls(json!({ "listen": [":80"] })));
        assert!(!tls(json!({ "listen": [":443"], "automatic_https": { "disable": true } })));
        assert!(tls(json!({ "listen": [":443"], "automatic_https": { "disable": true }, "tls_connection_policies": [{}] })));
        let cfg = json!({ "apps": { "http": { "servers": {
            "srv0": { "listen": [":80"], "routes": [{ "match": [{ "host": ["app.example.com"] }], "handle": [] }] },
            "srv1": { "listen": [":443"], "routes": [{ "match": [{ "host": ["s.example.com"] }], "handle": [] }] },
        } } } });
        let (_, sites) = caddy::extract_sites(&cfg);
        let tls_of = |sites: &[(caddy::Site, BTreeSet<String>)], h: &str| sites.iter().any(|(s, _)| s.tls_hosts.iter().any(|x| x == h));
        assert!(!tls_of(&sites, "app.example.com"));
        assert!(tls_of(&sites, "s.example.com"));
        // http:// on a custom port is skipped; a configured http_port is HTTP-only.
        let cfg = json!({ "apps": { "http": { "http_port": 8081, "servers": {
            "srv0": { "listen": [":8080"], "automatic_https": { "skip": ["app.example.com"] },
                      "routes": [{ "match": [{ "host": ["app.example.com", "s.example.com"] }], "handle": [] }] },
            "srv1": { "listen": [":8081"], "routes": [{ "match": [{ "host": ["h.example.com"] }], "handle": [] }] },
        } } } });
        let (_, sites) = caddy::extract_sites(&cfg);
        assert!(!tls_of(&sites, "app.example.com"));
        assert!(tls_of(&sites, "s.example.com"));
        assert!(!tls_of(&sites, "h.example.com"));
        // Explicit TLS policies (manual certificates) keep skipped hosts on TLS.
        let cfg = json!({ "apps": { "http": { "servers": {
            "srv0": { "listen": [":8443"], "automatic_https": { "skip": ["m.example.com"] }, "tls_connection_policies": [{}],
                      "routes": [{ "match": [{ "host": ["m.example.com"] }], "handle": [] }] },
        } } } });
        let (_, sites) = caddy::extract_sites(&cfg);
        assert!(tls_of(&sites, "m.example.com"));
    }

    #[test]
    fn dial_host_parsing() {
        assert_eq!(docker::dial_host("app:8080"), "app");
        assert_eq!(docker::dial_host("https://app:443"), "app");
        assert_eq!(docker::dial_host("[::1]:80"), "::1");
    }
}
