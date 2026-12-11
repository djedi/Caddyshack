use std::collections::{BTreeSet, HashMap};
use std::net::IpAddr;

use axum::extract::{Path, Query, State};
use axum::Json;
use bollard::container::{ListContainersOptions, LogsOptions, RestartContainerOptions};
use bollard::Docker;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::caddy;
use crate::error::{AppError, AppResult};
use crate::AppState;

#[derive(Serialize, Clone, Debug)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub aliases: Vec<String>,
    pub networks: Vec<String>,
    pub ip: Option<String>,
    /// The endpoint's IPv6 address on the Caddy network, if any.
    pub ipv6: Option<String>,
    pub ports: Vec<u16>,
    pub created: i64,
}

#[derive(Serialize, Clone, Debug)]
pub struct HostContainer {
    pub id: String,
    pub name: String,
    pub state: String,
    pub status: String,
    pub networks: Vec<String>,
    pub aliases: Vec<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct StaleNetns {
    pub child: String,
    pub parent: String,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct SiteTraffic {
    pub requests: u64,
    pub errors_4xx: u64,
    pub errors_5xx: u64,
}

#[derive(Serialize, Clone, Debug)]
pub struct CaddyLogEntry {
    pub ts: f64,
    pub level: String,
    pub logger: String,
    pub msg: String,
    pub host: Option<String>,
    pub method: Option<String>,
    pub uri: Option<String>,
    pub status: Option<u16>,
    pub duration_ms: Option<f64>,
    pub remote_ip: Option<String>,
    pub error: Option<String>,
    pub raw: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct LogLine {
    pub ts: i64,
    pub level: String,
    pub logger: String,
    pub msg: String,
    pub identifier: Option<String>,
    pub error: Option<String>,
}

/// Resolve all Docker networks attached to `caddy_container`, falling back to `fallback_network`
/// (which may be comma-separated) if the Caddy container cannot be inspected or has no networks.
pub async fn caddy_networks(docker: &Docker, caddy_container: &str, fallback_network: &str) -> Vec<String> {
    if !caddy_container.is_empty() {
        if let Ok(info) = docker.inspect_container(caddy_container, None).await {
            let mut nets: Vec<String> = info
                .network_settings
                .and_then(|s| s.networks)
                .map(|m| m.into_keys().filter(|k| !k.is_empty()).collect())
                .unwrap_or_default();
            nets.sort();
            nets.dedup();
            if !nets.is_empty() {
                return nets;
            }
        }
    }
    let mut fallback: Vec<String> = fallback_network
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    fallback.sort();
    fallback.dedup();
    fallback
}

/// Merge container lists from multiple networks, deduplicating by container ID.
fn merge_containers(lists: Vec<Vec<Container>>) -> Vec<Container> {
    let mut by_id: HashMap<String, Container> = HashMap::new();
    for list in lists {
        for c in list {
            let key = if c.id.is_empty() { c.name.clone() } else { c.id.clone() };
            match by_id.get_mut(&key) {
                Some(existing) => {
                    existing.aliases.extend(c.aliases);
                    existing.aliases.sort();
                    existing.aliases.dedup();
                    existing.networks.extend(c.networks);
                    existing.networks.sort();
                    existing.networks.dedup();
                    existing.ports.extend(c.ports);
                    existing.ports.sort();
                    existing.ports.dedup();
                    if existing.ip.is_none() {
                        existing.ip = c.ip;
                    }
                    if existing.ipv6.is_none() {
                        existing.ipv6 = c.ipv6;
                    }
                }
                None => {
                    by_id.insert(key, c);
                }
            }
        }
    }
    let mut out: Vec<Container> = by_id.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// List containers on all networks attached to `caddy_container` (falling back to `fallback_network`).
pub async fn list_for_caddy(docker: &Docker, caddy_container: &str, fallback_network: &str) -> anyhow::Result<(Vec<String>, Vec<Container>)> {
    let networks = caddy_networks(docker, caddy_container, fallback_network).await;
    let mut lists = Vec::with_capacity(networks.len());
    for net in &networks {
        lists.push(list_on_network(docker, net).await?);
    }
    Ok((networks, merge_containers(lists)))
}

pub async fn list_on_network(docker: &Docker, network: &str) -> anyhow::Result<Vec<Container>> {
    let mut filters = HashMap::new();
    filters.insert("network".to_string(), vec![network.to_string()]);
    let list = docker
        .list_containers(Some(ListContainersOptions::<String> { all: true, filters, ..Default::default() }))
        .await?;
    let mut out = vec![];
    for c in list {
        let id = c.id.clone().unwrap_or_default();
        let name = c
            .names
            .as_ref()
            .and_then(|n| n.first())
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_else(|| id.chars().take(12).collect());
        let ep = c.network_settings.as_ref().and_then(|s| s.networks.as_ref()).and_then(|n| n.get(network));
        let mut aliases: Vec<String> = ep.and_then(|e| e.aliases.clone()).unwrap_or_default();
        let mut ip = ep.and_then(|e| e.ip_address.clone()).filter(|s| !s.is_empty());
        let mut ipv6 = ep.and_then(|e| e.global_ipv6_address.clone()).filter(|s| !s.is_empty());
        // Compose registers the service name as a DNS alias on its networks.
        aliases.extend(c.labels.as_ref().and_then(|l| l.get("com.docker.compose.service")).cloned());
        aliases.push(name.clone());

        let mut ports: BTreeSet<u16> = c.ports.iter().flatten().map(|p| p.private_port).collect();
        // The list response does not reliably include network aliases; inspect for them (and exposed ports).
        if !id.is_empty() {
            if let Ok(info) = docker.inspect_container(&id, None).await {
                if let Some(e) = info.network_settings.as_ref().and_then(|s| s.networks.as_ref()).and_then(|n| n.get(network)) {
                    aliases.extend(e.aliases.iter().flatten().cloned());
                    aliases.extend(e.dns_names.iter().flatten().cloned());
                    if ip.is_none() {
                        ip = e.ip_address.clone().filter(|s| !s.is_empty());
                    }
                    if ipv6.is_none() {
                        ipv6 = e.global_ipv6_address.clone().filter(|s| !s.is_empty());
                    }
                }
                if ports.is_empty() {
                    for k in info.config.and_then(|c| c.exposed_ports).into_iter().flat_map(|m| m.into_keys()) {
                        if let Some(p) = k.split('/').next().and_then(|p| p.parse::<u16>().ok()) {
                            ports.insert(p);
                        }
                    }
                }
            }
        }
        aliases.sort();
        aliases.dedup();
        out.push(Container {
            id,
            name,
            image: c.image.unwrap_or_default(),
            state: c.state.unwrap_or_default(),
            status: c.status.unwrap_or_default(),
            aliases,
            networks: vec![network.to_string()],
            ip,
            ipv6,
            ports: ports.into_iter().collect(),
            created: c.created.unwrap_or(0),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// Inspect all containers on the host to diagnose stopped/wrong-network containers and stale
/// `network_mode: container:<parent>` namespaces.
pub async fn host_diagnostics(docker: &Docker) -> anyhow::Result<(Vec<HostContainer>, Vec<StaleNetns>)> {
    let list = docker
        .list_containers(Some(ListContainersOptions::<String> { all: true, ..Default::default() }))
        .await?;
    let mut host_containers = Vec::with_capacity(list.len());
    let mut id_to_name: HashMap<String, String> = HashMap::new();
    let mut running_ids: Vec<(String, String)> = Vec::new();
    for c in list {
        let id = c.id.clone().unwrap_or_default();
        let name = c
            .names
            .as_ref()
            .and_then(|n| n.first())
            .map(|n| n.trim_start_matches('/').to_string())
            .unwrap_or_else(|| id.chars().take(12).collect());
        let state = c.state.clone().unwrap_or_default();
        let status = c.status.clone().unwrap_or_default();
        let mut networks: Vec<String> = c
            .network_settings
            .as_ref()
            .and_then(|s| s.networks.as_ref())
            .map(|m| m.keys().filter(|k| !k.is_empty()).cloned().collect())
            .unwrap_or_default();
        networks.sort();
        let mut aliases = vec![name.clone()];
        if let Some(svc) = c.labels.as_ref().and_then(|l| l.get("com.docker.compose.service")) {
            aliases.push(svc.clone());
        }
        aliases.sort();
        aliases.dedup();
        if !id.is_empty() {
            id_to_name.insert(id.clone(), name.clone());
            if state == "running" {
                running_ids.push((id.clone(), name.clone()));
            }
        }
        host_containers.push(HostContainer { id, name, state, status, networks, aliases });
    }

    // Check for containers sharing another container's network namespace whose parent restarted later.
    let mut started_at: HashMap<String, String> = HashMap::new();
    let mut container_net_children: Vec<(String, String, String)> = Vec::new(); // (child_name, parent_ref, child_started)
    for (id, name) in &running_ids {
        if let Ok(info) = docker.inspect_container(id, None).await {
            let st = info.state.and_then(|s| s.started_at).unwrap_or_default();
            if !st.is_empty() {
                started_at.insert(id.clone(), st.clone());
                started_at.insert(name.clone(), st.clone());
            }
            if let Some(nm) = info.host_config.and_then(|h| h.network_mode) {
                if let Some(parent_ref) = nm.strip_prefix("container:") {
                    if !st.is_empty() {
                        container_net_children.push((name.clone(), parent_ref.to_string(), st));
                    }
                }
            }
        }
    }
    let mut stale = vec![];
    for (child, parent_ref, child_started) in container_net_children {
        if let Some(parent_started) = started_at.get(&parent_ref) {
            if child_started < *parent_started {
                let parent = id_to_name.get(&parent_ref).cloned().unwrap_or(parent_ref);
                stale.push(StaleNetns { child, parent });
            }
        }
    }
    stale.sort_by(|a, b| a.parent.cmp(&b.parent).then_with(|| a.child.cmp(&b.child)));
    Ok((host_containers, stale))
}

/// Find networks attached to `caddy_container` that Caddyshack's own container is NOT attached to.
pub async fn missing_self_networks(docker: &Docker, caddy_nets: &[String]) -> Vec<String> {
    let self_ref = std::env::var("HOSTNAME").ok().filter(|s| !s.is_empty());
    let info = match self_ref {
        Some(h) => match docker.inspect_container(&h, None).await {
            Ok(i) => Ok(i),
            Err(_) => docker.inspect_container("caddyshack-app", None).await,
        },
        None => docker.inspect_container("caddyshack-app", None).await,
    };
    let Ok(info) = info else { return vec![] };
    let self_nets: BTreeSet<String> = info
        .network_settings
        .and_then(|s| s.networks)
        .map(|m| m.into_keys().collect())
        .unwrap_or_default();
    if self_nets.is_empty() {
        return vec![];
    }
    caddy_nets.iter().filter(|n| !self_nets.contains(*n)).cloned().collect()
}

/// Match a dial host against any container on the Docker host (name or compose service alias).
pub fn match_host_container<'a>(dial_host: &str, containers: &'a [HostContainer]) -> Option<&'a HostContainer> {
    if dial_host.is_empty() {
        return None;
    }
    containers.iter().find(|c| c.name == dial_host || c.aliases.iter().any(|a| a == dial_host))
}

/// Parse one Caddy log line; None unless it is a JSON object whose logger starts with `tls`.
fn parse_tls_line(line: &str) -> Option<LogLine> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let logger = v["logger"].as_str()?;
    if !logger.starts_with("tls") {
        return None;
    }
    let s = |k: &str| v[k].as_str().map(String::from);
    Some(LogLine {
        ts: v["ts"].as_f64().map(|t| t as i64).unwrap_or(0),
        level: s("level").unwrap_or_default(),
        logger: logger.to_string(),
        msg: s("msg").unwrap_or_default(),
        identifier: s("identifier"),
        error: s("error"),
    })
}

pub async fn caddy_tls_logs(docker: &Docker, container: &str, since: i64) -> anyhow::Result<Vec<LogLine>> {
    let opts = LogsOptions::<String> { stdout: true, stderr: true, since, timestamps: false, ..Default::default() };
    let mut stream = docker.logs(container, Some(opts));
    // Frames are not line-aligned, so buffer per stream type and split on newlines.
    let mut buf = String::new();
    let mut out = vec![];
    while let Some(chunk) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk?.into_bytes()));
        while let Some(i) = buf.find('\n') {
            let line: String = buf.drain(..=i).collect();
            out.extend(parse_tls_line(&line));
        }
    }
    out.extend(parse_tls_line(&buf));
    Ok(out)
}

fn parse_caddy_log_line(line: &str) -> Option<CaddyLogEntry> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return Some(CaddyLogEntry {
            ts: 0.0,
            level: "info".into(),
            logger: String::new(),
            msg: trimmed.to_string(),
            host: None,
            method: None,
            uri: None,
            status: None,
            duration_ms: None,
            remote_ip: None,
            error: None,
            raw: trimmed.to_string(),
        });
    };
    let s = |k: &str| v[k].as_str().map(String::from);
    let req = &v["request"];
    let host = req["host"]
        .as_str()
        .or_else(|| v["identifier"].as_str())
        .or_else(|| req["tls"]["server_name"].as_str())
        .map(String::from);
    let method = req["method"].as_str().map(String::from);
    let uri = req["uri"].as_str().map(String::from);
    let status = v["status"].as_u64().and_then(|n| u16::try_from(n).ok());
    let duration_ms = v["duration"].as_f64().map(|d| (d * 1000.0 * 10.0).round() / 10.0);
    let remote_ip = req["client_ip"].as_str().or_else(|| req["remote_ip"].as_str()).map(String::from);
    Some(CaddyLogEntry {
        ts: v["ts"].as_f64().unwrap_or(0.0),
        level: s("level").unwrap_or_else(|| "info".into()),
        logger: s("logger").unwrap_or_default(),
        msg: s("msg").unwrap_or_default(),
        host,
        method,
        uri,
        status,
        duration_ms,
        remote_ip,
        error: s("error"),
        raw: trimmed.to_string(),
    })
}

#[derive(Deserialize)]
pub struct LogsQuery {
    #[serde(default = "default_tail")]
    pub tail: usize,
    pub host: Option<String>,
    pub level: Option<String>,
    pub status: Option<String>,
    pub q: Option<String>,
}

fn default_tail() -> usize {
    300
}

pub async fn caddy_logs_handler(
    State(state): State<AppState>,
    _auth: AuthUser,
    Query(q): Query<LogsQuery>,
) -> AppResult<Json<Value>> {
    let Some(docker) = state.docker.clone() else {
        return Ok(Json(json!({ "entries": [], "error": "Docker socket unavailable" })));
    };
    let tail = q.tail.clamp(10, 2000).to_string();
    let opts = LogsOptions::<String> { stdout: true, stderr: true, tail, timestamps: false, ..Default::default() };
    let mut stream = docker.logs(&state.cfg.caddy_container, Some(opts));
    let mut buf = String::new();
    let mut all = vec![];
    while let Some(chunk) = stream.next().await {
        match chunk {
            Ok(c) => {
                buf.push_str(&String::from_utf8_lossy(&c.into_bytes()));
                while let Some(i) = buf.find('\n') {
                    let line: String = buf.drain(..=i).collect();
                    all.extend(parse_caddy_log_line(&line));
                }
            }
            Err(e) => {
                return Ok(Json(json!({ "entries": [], "error": e.to_string() })));
            }
        }
    }
    all.extend(parse_caddy_log_line(&buf));

    let host_f = q.host.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let level_f = q.level.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let status_f = q.status.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());
    let text_f = q.q.as_deref().map(|s| s.trim().to_ascii_lowercase()).filter(|s| !s.is_empty());

    let mut hosts: BTreeSet<String> = BTreeSet::new();
    for e in &all {
        if let Some(h) = &e.host {
            hosts.insert(h.clone());
        }
    }

    let mut filtered: Vec<CaddyLogEntry> = all
        .into_iter()
        .filter(|e| {
            if let Some(hf) = &host_f {
                if !e.host.as_deref().is_some_and(|h| h.to_ascii_lowercase().contains(hf)) {
                    return false;
                }
            }
            if let Some(lf) = &level_f {
                if e.level.to_ascii_lowercase() != *lf {
                    return false;
                }
            }
            if let Some(sf) = &status_f {
                let Some(code) = e.status else { return false };
                let ok = match sf.as_str() {
                    "2xx" => (200..300).contains(&code),
                    "3xx" => (300..400).contains(&code),
                    "4xx" => (400..500).contains(&code),
                    "5xx" => (500..600).contains(&code),
                    "errors" => code >= 400,
                    n => n.parse::<u16>().ok() == Some(code),
                };
                if !ok {
                    return false;
                }
            }
            if let Some(tf) = &text_f {
                if !e.raw.to_ascii_lowercase().contains(tf) {
                    return false;
                }
            }
            true
        })
        .collect();
    filtered.reverse(); // newest first

    Ok(Json(json!({
        "container": state.cfg.caddy_container,
        "entries": filtered,
        "hosts": hosts.into_iter().collect::<Vec<_>>(),
    })))
}

/// Summarise recent HTTP requests and 4xx/5xx error counts per host from Caddy's JSON access logs.
pub async fn log_traffic_summary(docker: &Docker, container: &str) -> HashMap<String, SiteTraffic> {
    let since = crate::db::now() - 24 * 3600;
    let opts = LogsOptions::<String> {
        stdout: true,
        stderr: true,
        since,
        tail: "2000".into(),
        timestamps: false,
        ..Default::default()
    };
    let mut stream = docker.logs(container, Some(opts));
    let mut buf = String::new();
    let mut out: HashMap<String, SiteTraffic> = HashMap::new();
    let mut ingest = |line: &str| {
        let Some(e) = parse_caddy_log_line(line) else { return };
        let (Some(host), Some(status)) = (e.host, e.status) else { return };
        let entry = out.entry(host.to_ascii_lowercase()).or_default();
        entry.requests += 1;
        if (400..500).contains(&status) {
            entry.errors_4xx += 1;
        } else if status >= 500 {
            entry.errors_5xx += 1;
        }
    };
    while let Some(Ok(chunk)) = stream.next().await {
        buf.push_str(&String::from_utf8_lossy(&chunk.into_bytes()));
        while let Some(i) = buf.find('\n') {
            let line: String = buf.drain(..=i).collect();
            ingest(&line);
        }
    }
    ingest(&buf);
    out
}

/// Opt-in container restart (`DOCKER_ALLOW_RESTART=true`).
pub async fn restart_container_handler(
    State(state): State<AppState>,
    auth: AuthUser,
    Path(name): Path<String>,
) -> AppResult<Json<Value>> {
    if !state.cfg.docker_allow_restart {
        return Err(AppError::BadRequest("Container restarts are disabled (set DOCKER_ALLOW_RESTART=true to enable)".into()));
    }
    let Some(docker) = state.docker.clone() else {
        return Err(AppError::Upstream("Docker socket unavailable".into()));
    };
    let clean = name.trim();
    if clean.is_empty() || clean.contains('/') || clean.contains("..") {
        return Err(AppError::BadRequest("Invalid container name".into()));
    }
    tracing::info!("{} restarting container {clean}", auth.user.email);
    docker
        .restart_container(clean, Some(RestartContainerOptions { t: 10 }))
        .await
        .map_err(|e| AppError::Upstream(format!("Failed to restart {clean}: {e}")))?;
    Ok(Json(json!({ "ok": true, "container": clean })))
}

/// Match a dial host (no port) to a container by name, network alias or network IP (v4 or v6).
pub fn match_dial<'a>(dial_host: &str, containers: &'a [Container]) -> Option<&'a Container> {
    if dial_host.is_empty() {
        return None;
    }
    let dial_ip = dial_host.parse::<IpAddr>().ok();
    let parse = |i: &Option<String>| i.as_deref().and_then(|i| i.split('/').next()?.parse::<IpAddr>().ok());
    containers.iter().find(|c| {
        c.name == dial_host
            || c.aliases.iter().any(|a| a == dial_host)
            || dial_ip.is_some_and(|d| parse(&c.ip) == Some(d) || parse(&c.ipv6) == Some(d))
    })
}

/// True for Unix socket dials such as `unix//var/php.sock` (also `unixgram/`, `unixpacket/`).
pub fn is_unix_dial(dial: &str) -> bool {
    ["unix/", "unixgram/", "unixpacket/"].iter().any(|p| dial.starts_with(p))
}

/// True for bare names like `app` (no dot, not an IP, not localhost, no placeholder).
pub fn is_container_like(host: &str) -> bool {
    !host.is_empty()
        && !host.contains('.')
        && !host.contains('{')
        && host.parse::<IpAddr>().is_err()
        && !host.eq_ignore_ascii_case("localhost")
}

/// Host part of a dial like `app:8080`, `https://app:443` or `[::1]:80`; empty for a Unix socket.
pub fn dial_host(dial: &str) -> &str {
    if is_unix_dial(dial) {
        return "";
    }
    let d = dial.split_once("://").map(|x| x.1).unwrap_or(dial);
    if let Some(r) = d.strip_prefix('[') {
        return r.split(']').next().unwrap_or(r);
    }
    if d.matches(':').count() > 1 {
        return d; // bare IPv6
    }
    d.split(':').next().unwrap_or(d)
}

pub async fn containers(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let fallback = state.cfg.docker_network.clone();
    let Some(docker) = state.docker.clone() else {
        return Ok(Json(json!({ "containers": [], "orphans": [], "network": fallback, "networks": [], "error": "Docker socket unavailable" })));
    };
    let (networks, list) = match list_for_caddy(&docker, &state.cfg.caddy_container, &fallback).await {
        Ok(res) => res,
        Err(e) => {
            return Ok(Json(json!({ "containers": [], "orphans": [], "network": fallback, "networks": [], "error": e.to_string() })));
        }
    };
    let network = networks.join(", ");
    let config = caddy::load_config(&state).await?;
    let (_, sites) = caddy::extract_sites(&config);
    let used: Vec<String> = sites.iter().flat_map(|(_, d)| d.iter()).map(|d| dial_host(d).to_string()).collect();
    let orphans: Vec<&str> = list
        .iter()
        .filter(|c| !state.cfg.docker_ignore.iter().any(|i| *i == c.name))
        .filter(|c| !used.iter().any(|h| match_dial(h, std::slice::from_ref(c)).is_some()))
        .map(|c| c.name.as_str())
        .collect();
    Ok(Json(json!({ "containers": list, "orphans": orphans, "network": network, "networks": networks })))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, aliases: &[&str]) -> Container {
        Container {
            id: "x".into(),
            name: name.into(),
            image: "img".into(),
            state: "running".into(),
            status: "Up".into(),
            aliases: aliases.iter().map(|s| s.to_string()).collect(),
            networks: vec!["caddy_default".into()],
            ip: None,
            ipv6: None,
            ports: vec![],
            created: 0,
        }
    }

    #[test]
    fn match_by_name_and_alias() {
        let cs = vec![c("web", &["web", "site"]), c("db", &[])];
        assert_eq!(match_dial("web", &cs).unwrap().name, "web");
        assert_eq!(match_dial("site", &cs).unwrap().name, "web");
        assert_eq!(match_dial("db", &cs).unwrap().name, "db");
        assert!(match_dial("nope", &cs).is_none());
        assert!(match_dial("web", &[]).is_none());
        let mut ipc = c("api", &[]);
        ipc.ip = Some("172.20.0.5".into());
        let cs = vec![ipc];
        assert_eq!(match_dial(dial_host("172.20.0.5:8080"), &cs).unwrap().name, "api");
        assert!(match_dial("172.20.0.6", &cs).is_none());
        let mut v6 = c("api6", &[]);
        v6.ip = Some("172.20.0.7".into());
        v6.ipv6 = Some("fd00::7".into());
        let cs = vec![v6];
        assert_eq!(match_dial(dial_host("[fd00::7]:8080"), &cs).unwrap().name, "api6");
        assert!(match_dial(dial_host("[fd00::8]:8080"), &cs).is_none());
    }

    #[test]
    fn unix_dials_are_not_containers() {
        assert!(is_unix_dial("unix//var/php.sock"));
        assert_eq!(dial_host("unix//var/php.sock"), "");
        assert!(!is_container_like(dial_host("unix//run/app.sock")));
        assert!(match_dial(dial_host("unix//var/php.sock"), &[c("x", &[""])]).is_none());
        assert_eq!(crate::caddy::tcp_probe("unix//var/php.sock"), (None, None));
    }

    #[test]
    fn container_like() {
        assert!(is_container_like("app"));
        assert!(is_container_like("my-app_1"));
        assert!(!is_container_like("example.com"));
        assert!(!is_container_like("10.0.0.5"));
        assert!(!is_container_like("::1"));
        assert!(!is_container_like("localhost"));
        assert!(!is_container_like("LocalHost"));
        assert!(!is_container_like("{upstream}"));
        assert!(!is_container_like(""));
    }

    #[test]
    fn dial_hosts_and_tls_lines() {
        assert_eq!(dial_host("app:8080"), "app");
        assert_eq!(dial_host("https://app:443"), "app");
        assert_eq!(dial_host("app"), "app");
        assert!(parse_tls_line("not json").is_none());
        assert!(parse_tls_line(r#"{"logger":"http.log","msg":"x"}"#).is_none());
        let l = parse_tls_line(r#"{"level":"error","ts":1.7e9,"logger":"tls.obtain","msg":"m","identifier":"a.b"}"#).unwrap();
        assert_eq!(l.identifier.as_deref(), Some("a.b"));
        assert_eq!(l.ts, 1_700_000_000);
    }

    #[test]
    fn merge_containers_deduplicates_across_networks() {
        let mut a = c("caddy", &["caddy"]);
        a.id = "id-caddy".into();
        a.ports = vec![80, 443];
        a.ip = Some("172.24.0.2".into());

        let mut a2 = c("caddy", &["caddy", "proxy"]);
        a2.id = "id-caddy".into();
        a2.ports = vec![443, 2019];
        a2.ip = Some("172.25.0.2".into());

        let mut vpn = c("vpn", &["vpn"]);
        vpn.id = "id-vpn".into();

        let merged = merge_containers(vec![vec![a], vec![a2, vpn]]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].name, "caddy");
        assert_eq!(merged[0].aliases, vec!["caddy", "proxy"]);
        assert_eq!(merged[0].ports, vec![80, 443, 2019]);
        assert_eq!(merged[0].ip.as_deref(), Some("172.24.0.2"));
        assert_eq!(merged[1].name, "vpn");
    }
}
