use std::time::{Duration, Instant};

use argon2::password_hash::{rand_core::OsRng, PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::Json;
use axum_extra::extract::cookie::{Cookie, SameSite};
use axum_extra::extract::CookieJar;
use rand::RngCore;
use serde::Deserialize;
use serde_json::{json, Value};
use webauthn_rs::prelude::*;

use crate::db::{now, User};
use crate::error::{AppError, AppResult};
use crate::AppState;

const COOKIE: &str = "cs_session";
const SESSION_DAYS: i64 = 30;
const CEREMONY_TTL: Duration = Duration::from_secs(300);

pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Ok(Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map_err(|e| anyhow::anyhow!("{e}"))?
        .to_string())
}

fn verify_password(pw: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| Argon2::default().verify_password(pw.as_bytes(), &h).is_ok())
        .unwrap_or(false)
}

fn random_token() -> String {
    let mut b = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn start_session(state: &AppState, jar: CookieJar, user_id: i64) -> AppResult<CookieJar> {
    let token = random_token();
    state.db.create_session(&token, user_id, now() + SESSION_DAYS * 86400)?;
    let cookie = Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(state.cfg.cookie_secure)
        .same_site(SameSite::Lax)
        .max_age(time::Duration::days(SESSION_DAYS))
        .build();
    Ok(jar.add(cookie))
}

/// Extractor: a logged-in user plus their session token.
pub struct AuthUser {
    pub user: User,
    pub token: String,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let jar = CookieJar::from_headers(&parts.headers);
        let token = jar.get(COOKIE).map(|c| c.value().to_string()).ok_or(AppError::Unauthorized)?;
        let user = state.db.session_user(&token)?.ok_or(AppError::Unauthorized)?;
        Ok(AuthUser { user, token })
    }
}

#[derive(Deserialize)]
pub struct LoginReq {
    email: String,
    password: String,
}

pub async fn login(State(state): State<AppState>, jar: CookieJar, Json(req): Json<LoginReq>) -> AppResult<(CookieJar, Json<Value>)> {
    let user = state.db.user_by_email(req.email.trim())?;
    let ok = match &user {
        Some(u) => verify_password(&req.password, &u.password_hash),
        None => {
            // Spend comparable time so unknown emails aren't distinguishable.
            let _ = hash_password(&req.password);
            false
        }
    };
    if !ok {
        tokio::time::sleep(Duration::from_millis(500)).await;
        return Err(AppError::BadRequest("Invalid email or password".into()));
    }
    let user = user.unwrap();
    let jar = start_session(&state, jar, user.id)?;
    Ok((jar, Json(json!({ "email": user.email }))))
}

pub async fn logout(State(state): State<AppState>, jar: CookieJar) -> AppResult<(CookieJar, Json<Value>)> {
    if let Some(c) = jar.get(COOKIE) {
        state.db.delete_session(c.value())?;
    }
    Ok((jar.remove(Cookie::build(COOKIE).path("/")), Json(json!({ "ok": true }))))
}

pub async fn me(auth: AuthUser) -> Json<Value> {
    Json(json!({ "email": auth.user.email }))
}

#[derive(Deserialize)]
pub struct ChangePasswordReq {
    current: String,
    new: String,
}

pub async fn change_password(State(state): State<AppState>, auth: AuthUser, Json(req): Json<ChangePasswordReq>) -> AppResult<Json<Value>> {
    if !verify_password(&req.current, &auth.user.password_hash) {
        return Err(AppError::BadRequest("Current password is incorrect".into()));
    }
    if req.new.len() < 10 {
        return Err(AppError::BadRequest("New password must be at least 10 characters".into()));
    }
    state.db.set_password(auth.user.id, &hash_password(&req.new)?)?;
    state.db.delete_other_sessions(auth.user.id, &auth.token)?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- Passkeys ----------

fn load_passkeys(state: &AppState, user_id: i64) -> AppResult<Vec<(i64, Passkey)>> {
    Ok(state
        .db
        .passkeys(user_id)?
        .into_iter()
        .filter_map(|r| serde_json::from_str::<Passkey>(&r.credential_json).ok().map(|p| (r.id, p)))
        .collect())
}

pub async fn list_passkeys(State(state): State<AppState>, auth: AuthUser) -> AppResult<Json<Value>> {
    let rows = state.db.passkeys(auth.user.id)?;
    Ok(Json(json!(rows
        .iter()
        .map(|r| json!({ "id": r.id, "name": r.name, "created_at": r.created_at, "last_used_at": r.last_used_at }))
        .collect::<Vec<_>>())))
}

pub async fn delete_passkey(State(state): State<AppState>, auth: AuthUser, Path(id): Path<i64>) -> AppResult<Json<Value>> {
    if !state.db.delete_passkey(auth.user.id, id)? {
        return Err(AppError::NotFound);
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn register_start(State(state): State<AppState>, auth: AuthUser) -> AppResult<Json<CreationChallengeResponse>> {
    let existing: Vec<CredentialID> = load_passkeys(&state, auth.user.id)?.iter().map(|(_, p)| p.cred_id().clone()).collect();
    let uuid = Uuid::parse_str(&auth.user.uuid).map_err(|e| anyhow::anyhow!(e))?;
    let (mut ccr, reg) = state
        .webauthn
        .start_passkey_registration(uuid, &auth.user.email, &auth.user.email, Some(existing))
        .map_err(|e| AppError::BadRequest(format!("Could not start registration: {e}")))?;
    // Require a discoverable credential so it can sign in without typing an email.
    if let Some(sel) = ccr.public_key.authenticator_selection.as_mut() {
        sel.require_resident_key = true;
        sel.resident_key = Some(webauthn_rs_proto::ResidentKeyRequirement::Required);
    }
    let mut map = state.reg_states.lock().unwrap();
    map.retain(|_, (_, t)| t.elapsed() < CEREMONY_TTL);
    map.insert(auth.user.id, (reg, Instant::now()));
    Ok(Json(ccr))
}

#[derive(Deserialize)]
pub struct RegisterFinishReq {
    name: String,
    credential: RegisterPublicKeyCredential,
}

pub async fn register_finish(State(state): State<AppState>, auth: AuthUser, Json(req): Json<RegisterFinishReq>) -> AppResult<Json<Value>> {
    let (reg, _) = state
        .reg_states
        .lock()
        .unwrap()
        .remove(&auth.user.id)
        .filter(|(_, t)| t.elapsed() < CEREMONY_TTL)
        .ok_or_else(|| AppError::BadRequest("Registration expired, try again".into()))?;
    let passkey = state
        .webauthn
        .finish_passkey_registration(&req.credential, &reg)
        .map_err(|e| AppError::BadRequest(format!("Passkey registration failed: {e}")))?;
    let name = match req.name.trim() {
        "" => "Passkey".to_string(),
        n => n.chars().take(64).collect(),
    };
    state.db.add_passkey(auth.user.id, &name, &serde_json::to_string(&passkey).map_err(anyhow::Error::from)?)?;
    Ok(Json(json!({ "ok": true })))
}

pub async fn passkey_login_start(State(state): State<AppState>) -> AppResult<Json<Value>> {
    let (mut rcr, auth_state) = state
        .webauthn
        .start_discoverable_authentication()
        .map_err(|e| AppError::BadRequest(format!("Could not start passkey login: {e}")))?;
    // Used from a button click, so use the normal modal prompt rather than autofill.
    rcr.mediation = None;
    let id = random_token();
    let mut map = state.auth_states.lock().unwrap();
    map.retain(|_, (_, t)| t.elapsed() < CEREMONY_TTL);
    map.insert(id.clone(), (auth_state, Instant::now()));
    Ok(Json(json!({ "challenge_id": id, "options": rcr })))
}

#[derive(Deserialize)]
pub struct PasskeyLoginFinishReq {
    challenge_id: String,
    credential: PublicKeyCredential,
}

pub async fn passkey_login_finish(State(state): State<AppState>, jar: CookieJar, Json(req): Json<PasskeyLoginFinishReq>) -> AppResult<(CookieJar, Json<Value>)> {
    let failed = || AppError::BadRequest("Passkey verification failed".into());
    let (auth_state, _) = state
        .auth_states
        .lock()
        .unwrap()
        .remove(&req.challenge_id)
        .filter(|(_, t)| t.elapsed() < CEREMONY_TTL)
        .ok_or_else(|| AppError::BadRequest("Login expired, try again".into()))?;
    let (uuid, _) = state.webauthn.identify_discoverable_authentication(&req.credential).map_err(|_| failed())?;
    let user = state
        .db
        .user_by_uuid(&uuid.to_string())?
        .ok_or_else(|| AppError::BadRequest("This passkey isn't registered here".into()))?;
    let keys = load_passkeys(&state, user.id)?;
    let creds: Vec<DiscoverableKey> = keys.iter().map(|(_, p)| p.into()).collect();
    let result = state
        .webauthn
        .finish_discoverable_authentication(&req.credential, auth_state, &creds)
        .map_err(|_| failed())?;
    for (id, mut pk) in keys {
        if pk.cred_id() == result.cred_id() {
            let updated = pk.update_credential(&result) == Some(true);
            let json = if updated { Some(serde_json::to_string(&pk).map_err(anyhow::Error::from)?) } else { None };
            state.db.touch_passkey(id, json.as_deref())?;
        }
    }
    let jar = start_session(&state, jar, user.id)?;
    Ok((jar, Json(json!({ "email": user.email }))))
}
