use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection, OptionalExtension};

#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

pub struct User {
    pub id: i64,
    pub email: String,
    pub password_hash: String,
    pub uuid: String,
}

pub struct PasskeyRow {
    pub id: i64,
    pub name: String,
    pub credential_json: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct UpstreamStatus {
    pub dial: String,
    pub up: bool,
    pub since: i64,
    pub last_checked: i64,
    pub last_latency_ms: Option<i64>,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Transition {
    pub at: i64,
    pub up: bool,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct TlsEvent {
    pub host: String,
    pub at: i64,
    pub level: String,
    pub logger: String,
    pub msg: String,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct MutedSite {
    pub host: String,
    pub until: Option<i64>,
    pub reason: String,
    pub created_at: i64,
}

#[derive(serde::Serialize, Clone, Debug, Default)]
pub struct HistoryBucket {
    pub up: u32,
    pub down: u32,
    pub avg_ms: Option<i64>,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct UpstreamHistory {
    pub uptime_pct: f64,
    pub avg_latency_ms: Option<i64>,
    pub samples: u32,
    pub buckets: Vec<HistoryBucket>,
}

#[derive(serde::Serialize, Clone, Debug)]
pub struct Webhook {
    pub id: i64,
    pub name: String,
    pub kind: String,
    pub url: String,
    pub grace_secs: i64,
    pub enabled: bool,
    pub created_at: i64,
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

impl Db {
    pub fn open(path: &str) -> anyhow::Result<Self> {
        let conn = Connection::open(path)?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS users (
                id INTEGER PRIMARY KEY,
                email TEXT NOT NULL UNIQUE COLLATE NOCASE,
                password_hash TEXT NOT NULL,
                uuid TEXT NOT NULL UNIQUE,
                created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS passkeys (
                id INTEGER PRIMARY KEY,
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                name TEXT NOT NULL,
                credential_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                last_used_at INTEGER
             );
             CREATE TABLE IF NOT EXISTS caddy_changes (
                id INTEGER PRIMARY KEY,
                created_at INTEGER NOT NULL,
                user_email TEXT NOT NULL,
                action TEXT NOT NULL,
                summary TEXT NOT NULL,
                content_before TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS sessions (
                token TEXT PRIMARY KEY,
                user_id INTEGER NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                expires_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS upstream_status (dial TEXT PRIMARY KEY, up INTEGER NOT NULL, since INTEGER NOT NULL, last_checked INTEGER NOT NULL, last_latency_ms INTEGER);
             CREATE TABLE IF NOT EXISTS upstream_transitions (id INTEGER PRIMARY KEY, dial TEXT NOT NULL, at INTEGER NOT NULL, up INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS tls_events (id INTEGER PRIMARY KEY, host TEXT NOT NULL, at INTEGER NOT NULL, level TEXT NOT NULL, logger TEXT NOT NULL, msg TEXT NOT NULL, UNIQUE(host, msg));
             CREATE TABLE IF NOT EXISTS dns_providers (id INTEGER PRIMARY KEY, kind TEXT NOT NULL UNIQUE CHECK(kind IN ('cloudflare','porkbun')), creds_enc TEXT NOT NULL, created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS muted_sites (host TEXT PRIMARY KEY COLLATE NOCASE, until INTEGER, reason TEXT NOT NULL DEFAULT '', created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS upstream_samples (id INTEGER PRIMARY KEY, dial TEXT NOT NULL, at INTEGER NOT NULL, up INTEGER NOT NULL, latency_ms INTEGER);
             CREATE INDEX IF NOT EXISTS idx_upstream_samples_dial_at ON upstream_samples (dial, at);
             CREATE INDEX IF NOT EXISTS idx_upstream_samples_at ON upstream_samples (at);
             CREATE TABLE IF NOT EXISTS webhooks (id INTEGER PRIMARY KEY, name TEXT NOT NULL, kind TEXT NOT NULL CHECK(kind IN ('generic','discord','slack','ntfy')), url TEXT NOT NULL, grace_secs INTEGER NOT NULL DEFAULT 180, enabled INTEGER NOT NULL DEFAULT 1, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS alert_state (alert_key TEXT PRIMARY KEY, sent_at INTEGER NOT NULL);",
        )?;
        Ok(Db(Arc::new(Mutex::new(conn))))
    }

    fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.0.lock().unwrap()
    }

    fn map_user(r: &rusqlite::Row) -> rusqlite::Result<User> {
        Ok(User { id: r.get(0)?, email: r.get(1)?, password_hash: r.get(2)?, uuid: r.get(3)? })
    }

    pub fn user_count(&self) -> anyhow::Result<i64> {
        Ok(self.conn().query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?)
    }

    pub fn create_user(&self, email: &str, hash: &str, uuid: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT INTO users (email, password_hash, uuid, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![email, hash, uuid, now()],
        )?;
        Ok(())
    }

    pub fn user_by_email(&self, email: &str) -> anyhow::Result<Option<User>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, email, password_hash, uuid FROM users WHERE email = ?1",
                [email],
                Self::map_user,
            )
            .optional()?)
    }

    pub fn user_by_id(&self, id: i64) -> anyhow::Result<Option<User>> {
        Ok(self
            .conn()
            .query_row("SELECT id, email, password_hash, uuid FROM users WHERE id = ?1", [id], Self::map_user)
            .optional()?)
    }

    pub fn user_by_uuid(&self, uuid: &str) -> anyhow::Result<Option<User>> {
        Ok(self
            .conn()
            .query_row("SELECT id, email, password_hash, uuid FROM users WHERE uuid = ?1", [uuid], Self::map_user)
            .optional()?)
    }

    pub fn set_password(&self, user_id: i64, hash: &str) -> anyhow::Result<()> {
        self.conn().execute("UPDATE users SET password_hash = ?1 WHERE id = ?2", params![hash, user_id])?;
        Ok(())
    }

    pub fn create_session(&self, token: &str, user_id: i64, expires_at: i64) -> anyhow::Result<()> {
        let c = self.conn();
        c.execute("DELETE FROM sessions WHERE expires_at < ?1", [now()])?;
        c.execute(
            "INSERT INTO sessions (token, user_id, expires_at) VALUES (?1, ?2, ?3)",
            params![token, user_id, expires_at],
        )?;
        Ok(())
    }

    pub fn session_user(&self, token: &str) -> anyhow::Result<Option<User>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT u.id, u.email, u.password_hash, u.uuid FROM sessions s
                 JOIN users u ON u.id = s.user_id WHERE s.token = ?1 AND s.expires_at > ?2",
                params![token, now()],
                Self::map_user,
            )
            .optional()?)
    }

    pub fn delete_session(&self, token: &str) -> anyhow::Result<()> {
        self.conn().execute("DELETE FROM sessions WHERE token = ?1", [token])?;
        Ok(())
    }

    pub fn delete_other_sessions(&self, user_id: i64, keep: &str) -> anyhow::Result<()> {
        self.conn()
            .execute("DELETE FROM sessions WHERE user_id = ?1 AND token != ?2", params![user_id, keep])?;
        Ok(())
    }

    pub fn passkeys(&self, user_id: i64) -> anyhow::Result<Vec<PasskeyRow>> {
        let c = self.conn();
        let mut st = c.prepare(
            "SELECT id, name, credential_json, created_at, last_used_at FROM passkeys
             WHERE user_id = ?1 ORDER BY created_at",
        )?;
        let rows = st
            .query_map([user_id], |r| {
                Ok(PasskeyRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    credential_json: r.get(2)?,
                    created_at: r.get(3)?,
                    last_used_at: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn add_passkey(&self, user_id: i64, name: &str, json: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT INTO passkeys (user_id, name, credential_json, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![user_id, name, json, now()],
        )?;
        Ok(())
    }

    pub fn touch_passkey(&self, id: i64, json: Option<&str>) -> anyhow::Result<()> {
        let c = self.conn();
        c.execute("UPDATE passkeys SET last_used_at = ?1 WHERE id = ?2", params![now(), id])?;
        if let Some(j) = json {
            c.execute("UPDATE passkeys SET credential_json = ?1 WHERE id = ?2", params![j, id])?;
        }
        Ok(())
    }

    pub fn delete_passkey(&self, user_id: i64, id: i64) -> anyhow::Result<bool> {
        Ok(self
            .conn()
            .execute("DELETE FROM passkeys WHERE id = ?1 AND user_id = ?2", params![id, user_id])?
            > 0)
    }

    pub fn add_change(&self, user: &str, action: &str, summary: &str, before: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT INTO caddy_changes (created_at, user_email, action, summary, content_before) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![now(), user, action, summary, before],
        )?;
        Ok(())
    }

    pub fn changes(&self) -> anyhow::Result<Vec<serde_json::Value>> {
        let c = self.conn();
        let mut st = c.prepare(
            "SELECT id, created_at, user_email, action, summary FROM caddy_changes ORDER BY id DESC LIMIT 100",
        )?;
        let rows = st
            .query_map([], |r| {
                Ok(serde_json::json!({
                    "id": r.get::<_, i64>(0)?, "created_at": r.get::<_, i64>(1)?, "user": r.get::<_, String>(2)?,
                    "action": r.get::<_, String>(3)?, "summary": r.get::<_, String>(4)?,
                }))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn change_content(&self, id: i64) -> anyhow::Result<Option<(String, String)>> {
        Ok(self
            .conn()
            .query_row("SELECT summary, content_before FROM caddy_changes WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    // --- upstream health ---

    pub fn upstream_status_all(&self) -> anyhow::Result<Vec<UpstreamStatus>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT dial, up, since, last_checked, last_latency_ms FROM upstream_status ORDER BY dial")?;
        let rows = st
            .query_map([], |r| {
                Ok(UpstreamStatus {
                    dial: r.get(0)?,
                    up: r.get::<_, i64>(1)? != 0,
                    since: r.get(2)?,
                    last_checked: r.get(3)?,
                    last_latency_ms: r.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Record a probe result. Returns true if the up/down state changed (or the dial is new);
    /// only then is a transition row written and `since` reset.
    pub fn record_probe(&self, dial: &str, up: bool, latency: Option<i64>) -> anyhow::Result<bool> {
        let mut c = self.conn();
        let tx = c.transaction()?;
        let t = now();
        let prev: Option<i64> =
            tx.query_row("SELECT up FROM upstream_status WHERE dial = ?1", [dial], |r| r.get(0)).optional()?;
        let changed = prev.map(|p| (p != 0) != up).unwrap_or(true);
        if changed {
            tx.execute(
                "INSERT INTO upstream_status (dial, up, since, last_checked, last_latency_ms) VALUES (?1, ?2, ?3, ?3, ?4)
                 ON CONFLICT(dial) DO UPDATE SET up = ?2, since = ?3, last_checked = ?3, last_latency_ms = ?4",
                params![dial, up as i64, t, latency],
            )?;
            tx.execute("INSERT INTO upstream_transitions (dial, at, up) VALUES (?1, ?2, ?3)", params![dial, t, up as i64])?;
        } else {
            tx.execute(
                "UPDATE upstream_status SET last_checked = ?2, last_latency_ms = ?3 WHERE dial = ?1",
                params![dial, t, latency],
            )?;
        }
        tx.execute(
            "INSERT INTO upstream_samples (dial, at, up, latency_ms) VALUES (?1, ?2, ?3, ?4)",
            params![dial, t, up as i64, latency],
        )?;
        // Keep 7 days of probe history.
        tx.execute("DELETE FROM upstream_samples WHERE at < ?1", [t - 7 * 86400])?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn upstream_history(&self, hours: i64, bucket_count: usize) -> anyhow::Result<HashMap<String, UpstreamHistory>> {
        let bucket_count = bucket_count.clamp(6, 96);
        let end = now();
        let span = (hours.max(1) * 3600) as f64;
        let start = end - (hours.max(1) * 3600);
        let c = self.conn();
        let mut st = c.prepare("SELECT dial, at, up, latency_ms FROM upstream_samples WHERE at >= ?1 ORDER BY at")?;
        struct Acc {
            up: u32,
            down: u32,
            lat_sum: i64,
            lat_n: i64,
            buckets: Vec<(u32, u32, i64, i64)>,
        }
        let mut by_dial: HashMap<String, Acc> = HashMap::new();
        let rows = st.query_map([start], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)? != 0,
                r.get::<_, Option<i64>>(3)?,
            ))
        })?;
        for row in rows {
            let (dial, at, up, lat) = row?;
            let acc = by_dial.entry(dial).or_insert_with(|| Acc {
                up: 0,
                down: 0,
                lat_sum: 0,
                lat_n: 0,
                buckets: vec![(0, 0, 0, 0); bucket_count],
            });
            let idx = ((((at - start).max(0) as f64) / span) * (bucket_count as f64)).floor() as usize;
            let idx = idx.min(bucket_count - 1);
            if up {
                acc.up += 1;
                acc.buckets[idx].0 += 1;
            } else {
                acc.down += 1;
                acc.buckets[idx].1 += 1;
            }
            if let Some(ms) = lat {
                acc.lat_sum += ms;
                acc.lat_n += 1;
                acc.buckets[idx].2 += ms;
                acc.buckets[idx].3 += 1;
            }
        }
        let mut out = HashMap::with_capacity(by_dial.len());
        for (dial, acc) in by_dial {
            let total = acc.up + acc.down;
            let uptime_pct = if total == 0 { 100.0 } else { ((acc.up as f64) * 100.0 / (total as f64) * 10.0).round() / 10.0 };
            let avg_latency_ms = if acc.lat_n > 0 { Some(acc.lat_sum / acc.lat_n) } else { None };
            let buckets = acc
                .buckets
                .into_iter()
                .map(|(u, d, ls, ln)| HistoryBucket {
                    up: u,
                    down: d,
                    avg_ms: if ln > 0 { Some(ls / ln) } else { None },
                })
                .collect();
            out.insert(dial, UpstreamHistory { uptime_pct, avg_latency_ms, samples: total, buckets });
        }
        Ok(out)
    }

    // --- muted sites ---

    pub fn list_muted_sites(&self) -> anyhow::Result<Vec<MutedSite>> {
        let c = self.conn();
        let t = now();
        c.execute("DELETE FROM muted_sites WHERE until IS NOT NULL AND until <= ?1", [t])?;
        let mut st = c.prepare("SELECT host, until, reason, created_at FROM muted_sites ORDER BY host")?;
        let rows = st
            .query_map([], |r| {
                Ok(MutedSite { host: r.get(0)?, until: r.get(1)?, reason: r.get(2)?, created_at: r.get(3)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn mute_site(&self, host: &str, until: Option<i64>, reason: &str) -> anyhow::Result<()> {
        let t = now();
        self.conn().execute(
            "INSERT INTO muted_sites (host, until, reason, created_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(host) DO UPDATE SET until = ?2, reason = ?3, created_at = ?4",
            params![host.trim().to_ascii_lowercase(), until, reason, t],
        )?;
        Ok(())
    }

    pub fn unmute_site(&self, host: &str) -> anyhow::Result<bool> {
        Ok(self.conn().execute("DELETE FROM muted_sites WHERE host = ?1", [host.trim().to_ascii_lowercase()])? > 0)
    }

    // --- alert webhooks ---

    pub fn list_webhooks(&self) -> anyhow::Result<Vec<Webhook>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT id, name, kind, url, grace_secs, enabled, created_at FROM webhooks ORDER BY id")?;
        let rows = st
            .query_map([], |r| {
                Ok(Webhook {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                    url: r.get(3)?,
                    grace_secs: r.get(4)?,
                    enabled: r.get::<_, i64>(5)? != 0,
                    created_at: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn get_webhook(&self, id: i64) -> anyhow::Result<Option<Webhook>> {
        Ok(self
            .conn()
            .query_row(
                "SELECT id, name, kind, url, grace_secs, enabled, created_at FROM webhooks WHERE id = ?1",
                [id],
                |r| {
                    Ok(Webhook {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        kind: r.get(2)?,
                        url: r.get(3)?,
                        grace_secs: r.get(4)?,
                        enabled: r.get::<_, i64>(5)? != 0,
                        created_at: r.get(6)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn add_webhook(&self, name: &str, kind: &str, url: &str, grace_secs: i64) -> anyhow::Result<i64> {
        let c = self.conn();
        c.execute(
            "INSERT INTO webhooks (name, kind, url, grace_secs, enabled, created_at) VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![name, kind, url, grace_secs.max(0), now()],
        )?;
        Ok(c.last_insert_rowid())
    }

    pub fn delete_webhook(&self, id: i64) -> anyhow::Result<bool> {
        Ok(self.conn().execute("DELETE FROM webhooks WHERE id = ?1", [id])? > 0)
    }

    pub fn alert_sent(&self, key: &str) -> anyhow::Result<bool> {
        Ok(self
            .conn()
            .query_row("SELECT 1 FROM alert_state WHERE alert_key = ?1", [key], |_| Ok(true))
            .optional()?
            .unwrap_or(false))
    }

    pub fn mark_alert_sent(&self, key: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO alert_state (alert_key, sent_at) VALUES (?1, ?2)",
            params![key, now()],
        )?;
        Ok(())
    }

    pub fn clear_alert_sent(&self, key: &str) -> anyhow::Result<()> {
        self.conn().execute("DELETE FROM alert_state WHERE alert_key = ?1", [key])?;
        Ok(())
    }

    pub fn upstream_transitions(&self, dial: &str, limit: i64) -> anyhow::Result<Vec<Transition>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT at, up FROM upstream_transitions WHERE dial = ?1 ORDER BY id DESC LIMIT ?2")?;
        let rows = st
            .query_map(params![dial, limit], |r| Ok(Transition { at: r.get(0)?, up: r.get::<_, i64>(1)? != 0 }))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // --- TLS / ACME events ---

    pub fn add_tls_event(&self, host: &str, at: i64, level: &str, logger: &str, msg: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT OR REPLACE INTO tls_events (host, at, level, logger, msg) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![host, at, level, logger, msg],
        )?;
        Ok(())
    }

    pub fn clear_tls_events(&self, host: &str) -> anyhow::Result<()> {
        self.conn().execute("DELETE FROM tls_events WHERE host = ?1", [host])?;
        Ok(())
    }

    pub fn tls_events(&self) -> anyhow::Result<Vec<TlsEvent>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT host, at, level, logger, msg FROM tls_events ORDER BY host, at DESC")?;
        let rows = st
            .query_map([], |r| {
                Ok(TlsEvent { host: r.get(0)?, at: r.get(1)?, level: r.get(2)?, logger: r.get(3)?, msg: r.get(4)? })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // --- DNS provider credentials (encrypted) ---

    pub fn dns_provider(&self, kind: &str) -> anyhow::Result<Option<String>> {
        Ok(self
            .conn()
            .query_row("SELECT creds_enc FROM dns_providers WHERE kind = ?1", [kind], |r| r.get(0))
            .optional()?)
    }

    pub fn set_dns_provider(&self, kind: &str, creds_enc: &str) -> anyhow::Result<()> {
        let t = now();
        self.conn().execute(
            "INSERT INTO dns_providers (kind, creds_enc, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT(kind) DO UPDATE SET creds_enc = ?2, updated_at = ?3",
            params![kind, creds_enc, t],
        )?;
        Ok(())
    }

    pub fn delete_dns_provider(&self, kind: &str) -> anyhow::Result<bool> {
        Ok(self.conn().execute("DELETE FROM dns_providers WHERE kind = ?1", [kind])? > 0)
    }

    /// (kind, updated_at) for each configured provider.
    pub fn list_dns_providers(&self) -> anyhow::Result<Vec<(String, i64)>> {
        let c = self.conn();
        let mut st = c.prepare("SELECT kind, updated_at FROM dns_providers ORDER BY kind")?;
        let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // --- key/value (poller cursors) ---

    pub fn kv_get(&self, key: &str) -> anyhow::Result<Option<String>> {
        Ok(self.conn().query_row("SELECT value FROM kv WHERE key = ?1", [key], |r| r.get(0)).optional()?)
    }

    pub fn kv_set(&self, key: &str, value: &str) -> anyhow::Result<()> {
        self.conn().execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_transitions() {
        let db = Db::open(":memory:").unwrap();
        assert!(db.record_probe("a:80", true, Some(3)).unwrap());
        assert!(!db.record_probe("a:80", true, Some(4)).unwrap());
        assert!(db.record_probe("a:80", false, None).unwrap());
        assert_eq!(db.upstream_transitions("a:80", 10).unwrap().len(), 2);
        let s = &db.upstream_status_all().unwrap()[0];
        assert!(!s.up);
        assert_eq!(s.last_latency_ms, None);
    }

    #[test]
    fn kv_tls_dns() {
        let db = Db::open(":memory:").unwrap();
        db.kv_set("k", "1").unwrap();
        db.kv_set("k", "2").unwrap();
        assert_eq!(db.kv_get("k").unwrap().as_deref(), Some("2"));
        db.add_tls_event("h", 1, "error", "tls.obtain", "m").unwrap();
        db.add_tls_event("h", 2, "error", "tls.obtain", "m").unwrap();
        assert_eq!(db.tls_events().unwrap().len(), 1);
        db.clear_tls_events("h").unwrap();
        assert!(db.tls_events().unwrap().is_empty());
        db.set_dns_provider("porkbun", "x").unwrap();
        db.set_dns_provider("porkbun", "y").unwrap();
        assert_eq!(db.dns_provider("porkbun").unwrap().as_deref(), Some("y"));
        assert!(db.set_dns_provider("bogus", "z").is_err());
        assert_eq!(db.list_dns_providers().unwrap().len(), 1);
        assert!(db.delete_dns_provider("porkbun").unwrap());
    }

    #[test]
    fn mutes_and_history() {
        let db = Db::open(":memory:").unwrap();
        db.mute_site("Game.Example.COM", None, "stopped").unwrap();
        db.mute_site("expired.test", Some(1), "old").unwrap();
        let muted = db.list_muted_sites().unwrap();
        assert_eq!(muted.len(), 1);
        assert_eq!(muted[0].host, "game.example.com");
        assert!(db.unmute_site("game.example.com").unwrap());
        assert!(db.list_muted_sites().unwrap().is_empty());

        db.record_probe("web:80", true, Some(10)).unwrap();
        db.record_probe("web:80", true, Some(20)).unwrap();
        db.record_probe("web:80", false, None).unwrap();
        let hist = db.upstream_history(24, 12).unwrap();
        let h = hist.get("web:80").unwrap();
        assert_eq!(h.samples, 3);
        assert_eq!(h.avg_latency_ms, Some(15));
        assert!((h.uptime_pct - 66.7).abs() < 0.2);
        assert_eq!(h.buckets.len(), 12);
    }
}
