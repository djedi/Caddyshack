//! DNS providers (Cloudflare, Porkbun): encrypted credentials, zone routing, A-record upsert.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use async_trait::async_trait;
use axum::extract::{Path, State};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth::AuthUser;
use crate::error::{AppError, AppResult};
use crate::AppState;

const CF_BASE: &str = "https://api.cloudflare.com/client/v4";
const PB_BASE: &str = "https://api.porkbun.com/api/json/v3";
const ZONE_TTL: Duration = Duration::from_secs(600);

#[derive(Serialize, Deserialize, Clone)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Creds {
    Cloudflare { token: String },
    Porkbun { api_key: String, secret_key: String },
}

impl Creds {
    pub fn kind(&self) -> &'static str {
        match self {
            Creds::Cloudflare { .. } => "cloudflare",
            Creds::Porkbun { .. } => "porkbun",
        }
    }
    fn into_provider(self, http: reqwest::Client) -> Box<dyn Provider> {
        match self {
            Creds::Cloudflare { token } => Box::new(Cloudflare { http, token }),
            Creds::Porkbun { api_key, secret_key } => Box::new(Porkbun { http, api_key, secret_key }),
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct DnsRecord {
    pub id: String,
    pub name: String,
    pub rtype: String,
    pub content: String,
    pub ttl: u32,
    pub proxied: Option<bool>,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn kind(&self) -> &'static str;
    async fn zones(&self) -> anyhow::Result<Vec<String>>;
    async fn records(&self, zone: &str, fqdn: &str) -> anyhow::Result<Vec<DnsRecord>>;
    async fn upsert_a(&self, zone: &str, fqdn: &str, ip: IpAddr) -> anyhow::Result<DnsRecord>;
    /// Returns an account label on success.
    async fn verify(&self) -> anyhow::Result<String>;
}

// ---------- pure helpers ----------

fn norm(s: &str) -> String {
    s.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Longest zone that equals `fqdn` or is a dot-boundary suffix of it.
pub fn best_zone<'a>(zones: &'a [String], fqdn: &str) -> Option<&'a String> {
    let f = norm(fqdn);
    zones
        .iter()
        .filter(|z| {
            let z = norm(z);
            !z.is_empty() && (f == z || f.ends_with(&format!(".{z}")))
        })
        .max_by_key(|z| norm(z).len())
}

/// Subdomain of `fqdn` relative to `zone`; empty string for the apex.
pub fn split_sub(zone: &str, fqdn: &str) -> String {
    let (z, f) = (norm(zone), norm(fqdn));
    if f == z {
        String::new()
    } else {
        f.strip_suffix(&format!(".{z}")).unwrap_or(&f).to_string()
    }
}

// ---------- Cloudflare ----------

pub struct Cloudflare {
    http: reqwest::Client,
    token: String,
}

impl Cloudflare {
    async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> anyhow::Result<Value> {
        let mut rb = self.http.request(method, format!("{CF_BASE}{path}")).bearer_auth(&self.token);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let resp = rb.send().await.context("Cloudflare request failed")?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if v["success"].as_bool() != Some(true) {
            let msg = v["errors"][0]["message"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {status}"));
            bail!("Cloudflare: {msg}");
        }
        Ok(v)
    }

    async fn zone_id(&self, zone: &str) -> anyhow::Result<String> {
        let v = self.call(reqwest::Method::GET, &format!("/zones?name={}", zone), None).await?;
        v["result"][0]["id"].as_str().map(String::from).ok_or_else(|| anyhow!("Cloudflare zone {zone} not found"))
    }

    fn parse_record(r: &Value) -> DnsRecord {
        DnsRecord {
            id: r["id"].as_str().unwrap_or_default().into(),
            name: r["name"].as_str().unwrap_or_default().into(),
            rtype: r["type"].as_str().unwrap_or_default().into(),
            content: r["content"].as_str().unwrap_or_default().into(),
            ttl: r["ttl"].as_u64().unwrap_or(1) as u32,
            proxied: r["proxied"].as_bool(),
        }
    }
}

#[async_trait]
impl Provider for Cloudflare {
    fn kind(&self) -> &'static str {
        "cloudflare"
    }

    async fn zones(&self) -> anyhow::Result<Vec<String>> {
        let mut out = vec![];
        for page in 1..=20 {
            let v = self.call(reqwest::Method::GET, &format!("/zones?per_page=50&page={page}"), None).await?;
            out.extend(v["result"].as_array().into_iter().flatten().filter_map(|z| z["name"].as_str().map(String::from)));
            if page >= v["result_info"]["total_pages"].as_u64().unwrap_or(1) {
                break;
            }
        }
        Ok(out)
    }

    async fn records(&self, zone: &str, fqdn: &str) -> anyhow::Result<Vec<DnsRecord>> {
        let id = self.zone_id(zone).await?;
        let v = self.call(reqwest::Method::GET, &format!("/zones/{id}/dns_records?type=A&name={}", norm(fqdn)), None).await?;
        Ok(v["result"].as_array().into_iter().flatten().map(Self::parse_record).collect())
    }

    async fn upsert_a(&self, zone: &str, fqdn: &str, ip: IpAddr) -> anyhow::Result<DnsRecord> {
        let id = self.zone_id(zone).await?;
        let existing = self.records(zone, fqdn).await?;
        let v = match single_record(&existing, fqdn)? {
            Some(r) => {
                // Preserve the proxied flag and TTL of the existing record.
                let body = json!({
                    "type": "A", "name": norm(fqdn), "content": ip.to_string(),
                    "ttl": r.ttl, "proxied": r.proxied.unwrap_or(false),
                });
                self.call(reqwest::Method::PATCH, &format!("/zones/{id}/dns_records/{}", r.id), Some(body)).await?
            }
            None => {
                let body = json!({ "type": "A", "name": norm(fqdn), "content": ip.to_string(), "ttl": 1, "proxied": false });
                self.call(reqwest::Method::POST, &format!("/zones/{id}/dns_records"), Some(body)).await?
            }
        };
        Ok(Self::parse_record(&v["result"]))
    }

    async fn verify(&self) -> anyhow::Result<String> {
        let v = self.call(reqwest::Method::GET, "/user/tokens/verify", None).await?;
        let status = v["result"]["status"].as_str().unwrap_or("unknown");
        if status != "active" {
            bail!("Cloudflare token status: {status}");
        }
        Ok(format!("Cloudflare token ({status})"))
    }
}

// ---------- Porkbun ----------

pub struct Porkbun {
    http: reqwest::Client,
    api_key: String,
    secret_key: String,
}

impl Porkbun {
    async fn call(&self, path: &str, extra: Value) -> anyhow::Result<Value> {
        let mut body = json!({ "apikey": self.api_key, "secretapikey": self.secret_key });
        if let (Some(b), Some(e)) = (body.as_object_mut(), extra.as_object()) {
            b.extend(e.clone());
        }
        let resp = self.http.post(format!("{PB_BASE}{path}")).json(&body).send().await.context("Porkbun request failed")?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if v["status"].as_str() != Some("SUCCESS") {
            let msg = v["message"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {status}"));
            bail!("Porkbun: {msg}");
        }
        Ok(v)
    }

    fn parse_record(r: &Value) -> DnsRecord {
        let s = |k: &str| match &r[k] {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        };
        DnsRecord {
            id: s("id"),
            name: s("name"),
            rtype: s("type"),
            content: s("content"),
            ttl: s("ttl").parse().unwrap_or(600),
            proxied: None,
        }
    }
}

#[async_trait]
impl Provider for Porkbun {
    fn kind(&self) -> &'static str {
        "porkbun"
    }

    async fn zones(&self) -> anyhow::Result<Vec<String>> {
        let v = self.call("/domain/listAll", json!({})).await?;
        Ok(v["domains"].as_array().into_iter().flatten().filter_map(|d| d["domain"].as_str().map(String::from)).collect())
    }

    async fn records(&self, zone: &str, fqdn: &str) -> anyhow::Result<Vec<DnsRecord>> {
        let sub = split_sub(zone, fqdn);
        let v = self.call(&format!("/dns/retrieveByNameType/{zone}/A/{sub}"), json!({})).await?;
        Ok(v["records"].as_array().into_iter().flatten().map(Self::parse_record).collect())
    }

    async fn upsert_a(&self, zone: &str, fqdn: &str, ip: IpAddr) -> anyhow::Result<DnsRecord> {
        let sub = split_sub(zone, fqdn);
        let content = ip.to_string();
        let existing = self.records(zone, fqdn).await?;
        let mut rec = match single_record(&existing, fqdn)? {
            Some(r) => {
                self.call(&format!("/dns/editByNameType/{zone}/A/{sub}"), json!({ "content": content, "ttl": r.ttl.max(600).to_string() })).await?;
                r.clone()
            }
            None => {
                let v = self.call(&format!("/dns/create/{zone}"), json!({ "name": sub, "type": "A", "content": content, "ttl": "600" })).await?;
                DnsRecord {
                    id: match &v["id"] {
                        Value::String(s) => s.clone(),
                        Value::Number(n) => n.to_string(),
                        _ => String::new(),
                    },
                    name: norm(fqdn),
                    rtype: "A".into(),
                    content: String::new(),
                    ttl: 600,
                    proxied: None,
                }
            }
        };
        rec.content = content;
        Ok(rec)
    }

    async fn verify(&self) -> anyhow::Result<String> {
        let v = self.call("/ping", json!({})).await?;
        Ok(format!("Porkbun ({})", v["yourIp"].as_str().unwrap_or("authenticated")))
    }
}

/// The one existing A record to update, refusing when there are several.
fn single_record<'a>(existing: &'a [DnsRecord], fqdn: &str) -> anyhow::Result<Option<&'a DnsRecord>> {
    if existing.len() > 1 {
        let ips: Vec<&str> = existing.iter().map(|r| r.content.as_str()).collect();
        bail!("{} has {} A records ({}); fix them at your DNS provider", norm(fqdn), existing.len(), ips.join(", "));
    }
    Ok(existing.first())
}

// ---------- loading and routing ----------

fn zone_cache() -> &'static Mutex<HashMap<&'static str, (Instant, Vec<String>)>> {
    static C: OnceLock<Mutex<HashMap<&'static str, (Instant, Vec<String>)>>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn invalidate_zones(kind: &str) {
    zone_cache().lock().unwrap().retain(|k, _| *k != kind);
}

/// Providers whose credentials are usable, plus `(kind, message)` for each that is not.
/// One unreadable provider never hides the others.
pub async fn load_providers(state: &AppState) -> anyhow::Result<(Vec<Box<dyn Provider>>, Vec<(String, String)>)> {
    let key = state.cfg.secret_key.as_ref().ok_or_else(|| anyhow!("SECRET_KEY not set"))?;
    let mut out = vec![];
    let mut errors = vec![];
    for (kind, _) in state.db.list_dns_providers()? {
        let Some(enc) = state.db.dns_provider(&kind)? else { continue };
        let creds = crate::crypto::decrypt(key, &enc)
            .with_context(|| format!("{kind} credentials unreadable; re-enter them"))
            .and_then(|plain| serde_json::from_str::<Creds>(&plain).with_context(|| format!("{kind} credentials corrupt")));
        match creds {
            Ok(c) => out.push(c.into_provider(state.http.clone())),
            Err(e) => errors.push((kind, format!("{e:#}"))),
        }
    }
    Ok((out, errors))
}

async fn cached_zones(p: &dyn Provider) -> anyhow::Result<Vec<String>> {
    let kind = p.kind();
    if let Some((at, z)) = zone_cache().lock().unwrap().get(kind) {
        if at.elapsed() < ZONE_TTL {
            return Ok(z.clone());
        }
    }
    let z = p.zones().await?;
    zone_cache().lock().unwrap().insert(kind, (Instant::now(), z.clone()));
    Ok(z)
}

/// Longest-suffix zone match across all providers. Providers whose zone lookup fails are skipped.
pub async fn route_zone<'a>(providers: &'a [Box<dyn Provider>], fqdn: &str) -> Option<(&'a dyn Provider, String)> {
    let mut best: Option<(&'a dyn Provider, String)> = None;
    for p in providers {
        let zones = match cached_zones(p.as_ref()).await {
            Ok(z) => z,
            Err(e) => {
                tracing::warn!("listing {} zones failed: {e:#}", p.kind());
                continue;
            }
        };
        if let Some(z) = best_zone(&zones, fqdn) {
            if best.as_ref().map_or(true, |(_, b)| norm(z).len() > norm(b).len()) {
                best = Some((p.as_ref(), norm(z)));
            }
        }
    }
    best
}

// ---------- handlers ----------

fn secret_key(state: &AppState) -> AppResult<&[u8; 32]> {
    state.cfg.secret_key.as_ref().ok_or_else(|| AppError::BadRequest("SECRET_KEY not set; set it in the environment to store DNS credentials".into()))
}

/// GET /api/dns/providers -> [{kind, configured: true, updated_at}]
pub async fn list_providers(State(state): State<AppState>, _auth: AuthUser) -> AppResult<Json<Value>> {
    let rows = state.db.list_dns_providers()?;
    // Without SECRET_KEY nothing can be decrypted; Settings already shows that banner.
    let errors = if state.cfg.secret_key.is_some() { load_providers(&state).await?.1 } else { vec![] };
    Ok(Json(Value::Array(
        rows.into_iter()
            .map(|(k, t)| {
                let error = errors.iter().find(|(ek, _)| *ek == k).map(|(_, m)| m.clone());
                json!({ "kind": k, "configured": true, "updated_at": t, "error": error })
            })
            .collect(),
    )))
}

/// PUT /api/dns/providers/{kind}; body: {"token"} or {"api_key","secret_key"} -> {ok, label}
pub async fn set_provider(State(state): State<AppState>, _auth: AuthUser, Path(kind): Path<String>, Json(body): Json<Value>) -> AppResult<Json<Value>> {
    let key = secret_key(&state)?;
    let mut body = body;
    body["kind"] = json!(kind);
    let creds: Creds = serde_json::from_value(body).map_err(|e| AppError::BadRequest(format!("Invalid credentials for {kind}: {e}")))?;
    let label = creds.clone().into_provider(state.http.clone()).verify().await.map_err(|e| AppError::BadRequest(format!("{e:#}")))?;
    let enc = crate::crypto::encrypt(key, &serde_json::to_string(&creds).map_err(anyhow::Error::from)?);
    state.db.set_dns_provider(creds.kind(), &enc)?;
    invalidate_zones(creds.kind());
    Ok(Json(json!({ "ok": true, "label": label })))
}

/// DELETE /api/dns/providers/{kind} -> {ok: true}
pub async fn delete_provider(State(state): State<AppState>, _auth: AuthUser, Path(kind): Path<String>) -> AppResult<Json<Value>> {
    if !state.db.delete_dns_provider(&kind)? {
        return Err(AppError::NotFound);
    }
    invalidate_zones(&kind);
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
pub struct FixReq {
    pub host: String,
    pub ip: Option<String>,
}

/// POST /api/dns/fix body {host, ip?} -> {ok, record: DnsRecord, provider}
pub async fn fix(State(state): State<AppState>, auth: AuthUser, Json(req): Json<FixReq>) -> AppResult<Json<Value>> {
    secret_key(&state)?;
    let host = norm(&req.host);
    if host.is_empty() || host.contains('*') || host.contains(char::is_whitespace) {
        return Err(AppError::BadRequest("Invalid host".into()));
    }
    let ip: IpAddr = match req.ip.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => s.parse().map_err(|_| AppError::BadRequest(format!("Invalid IP: {s}")))?,
        None => first_ipv4(&state.cfg.expected_ips).ok_or_else(|| AppError::BadRequest("No ip given and EXPECTED_IPS has no IPv4 address".into()))?,
    };
    if !ip.is_ipv4() {
        return Err(AppError::BadRequest("Only IPv4 (A record) is supported".into()));
    }
    let (providers, errors) = load_providers(&state).await.map_err(|e| AppError::BadRequest(format!("{e:#}")))?;
    let (p, zone) = route_zone(&providers, &host).await.ok_or_else(|| {
        let bad: Vec<String> = errors.into_iter().map(|(_, m)| m).collect();
        let extra = if bad.is_empty() { String::new() } else { format!(" ({})", bad.join("; ")) };
        AppError::BadRequest(format!("No configured DNS provider manages a zone for {host}{extra}"))
    })?;
    let rec = p.upsert_a(&zone, &host, ip).await.map_err(|e| AppError::Upstream(format!("{e:#}")))?;
    tracing::info!("{} set A {host} -> {ip} via {} (zone {zone})", auth.user.email, p.kind());
    Ok(Json(json!({ "ok": true, "record": rec, "provider": p.kind() })))
}

/// The first IPv4 address in `ips`, the only kind an A-record fix can use.
pub fn first_ipv4(ips: &[IpAddr]) -> Option<IpAddr> {
    ips.iter().copied().find(IpAddr::is_ipv4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn z(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn longest_suffix_wins() {
        let zones = z(&["example.com", "sub.example.com", "other.org"]);
        assert_eq!(best_zone(&zones, "a.sub.example.com").unwrap(), "sub.example.com");
        assert_eq!(best_zone(&zones, "www.example.com").unwrap(), "example.com");
        assert_eq!(best_zone(&zones, "EXAMPLE.com.").unwrap(), "example.com");
    }

    #[test]
    fn no_partial_label_match() {
        let zones = z(&["example.com"]);
        assert!(best_zone(&zones, "notexample.com").is_none());
        assert!(best_zone(&zones, "example.org").is_none());
        assert!(best_zone(&[], "a.com").is_none());
    }

    #[test]
    fn subdomain_splitting() {
        assert_eq!(split_sub("example.com", "example.com"), "");
        assert_eq!(split_sub("example.com", "www.example.com"), "www");
        assert_eq!(split_sub("example.com", "a.b.Example.com."), "a.b");
        // multi-label registered domain: uses the routed zone, not a public-suffix guess
        assert_eq!(split_sub("example.co.uk", "app.example.co.uk"), "app");
        assert_eq!(split_sub("example.co.uk", "example.co.uk"), "");
    }

    struct Fake(&'static str, Vec<String>);
    #[async_trait]
    impl Provider for Fake {
        fn kind(&self) -> &'static str { self.0 }
        async fn zones(&self) -> anyhow::Result<Vec<String>> { Ok(self.1.clone()) }
        async fn records(&self, _: &str, _: &str) -> anyhow::Result<Vec<DnsRecord>> { Ok(vec![]) }
        async fn upsert_a(&self, _: &str, _: &str, _: IpAddr) -> anyhow::Result<DnsRecord> { bail!("no") }
        async fn verify(&self) -> anyhow::Result<String> { Ok("x".into()) }
    }

    #[tokio::test]
    async fn route_picks_longest_across_providers() {
        // Distinct kinds from the real ones so the shared cache is not polluted.
        let ps: Vec<Box<dyn Provider>> = vec![
            Box::new(Fake("test_a", z(&["example.com"]))),
            Box::new(Fake("test_b", z(&["app.example.com"]))),
        ];
        let (p, zone) = route_zone(&ps, "x.app.example.com").await.unwrap();
        assert_eq!((p.kind(), zone.as_str()), ("test_b", "app.example.com"));
        let (p, zone) = route_zone(&ps, "www.example.com").await.unwrap();
        assert_eq!((p.kind(), zone.as_str()), ("test_a", "example.com"));
        assert!(route_zone(&ps, "foo.net").await.is_none());
    }

    #[test]
    fn picks_ipv4_and_refuses_multiple_records() {
        let ips: Vec<IpAddr> = vec!["2001:db8::1".parse().unwrap(), "192.0.2.1".parse().unwrap()];
        assert_eq!(first_ipv4(&ips), Some("192.0.2.1".parse().unwrap()));
        assert_eq!(first_ipv4(&ips[..1]), None);
        let rec = |c: &str| DnsRecord { id: c.into(), name: "a.com".into(), rtype: "A".into(), content: c.into(), ttl: 1, proxied: None };
        assert!(single_record(&[], "a.com").unwrap().is_none());
        assert_eq!(single_record(&[rec("1.1.1.1")], "a.com").unwrap().unwrap().id, "1.1.1.1");
        let e = single_record(&[rec("1.1.1.1"), rec("2.2.2.2")], "a.com").unwrap_err().to_string();
        assert!(e.contains("1.1.1.1, 2.2.2.2"), "{e}");
    }

    #[test]
    fn creds_deserialize_by_kind() {
        let c: Creds = serde_json::from_value(json!({"kind":"porkbun","api_key":"a","secret_key":"b"})).unwrap();
        assert_eq!(c.kind(), "porkbun");
        let c: Creds = serde_json::from_value(json!({"kind":"cloudflare","token":"t"})).unwrap();
        assert_eq!(c.kind(), "cloudflare");
    }
}
