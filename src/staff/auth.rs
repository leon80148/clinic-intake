use std::collections::HashMap;
use std::sync::Mutex;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use axum::http::HeaderMap;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::security::{generate_session_token, sha256_hex};

type HmacSha256 = Hmac<Sha256>;

pub const STAFF_SESSION_COOKIE_NAME: &str = "clinic_staff_sid";
pub const STAFF_PROXY_USER_HEADER: &str = "x-vb-staff-user";
pub const STAFF_PROXY_ROLE_HEADER: &str = "x-vb-staff-role";
pub const STAFF_PROXY_TIMESTAMP_HEADER: &str = "x-vb-staff-timestamp";
pub const STAFF_PROXY_SIGNATURE_HEADER: &str = "x-vb-staff-signature";
pub const STAFF_PROXY_MAX_SKEW_SECS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StaffAuthMode {
    Cookie,
    TrustedProxy,
}

impl StaffAuthMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Cookie => "cookie",
            Self::TrustedProxy => "trusted_proxy",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaffPrincipal {
    pub role: StaffRole,
    pub actor_id: Option<String>,
    pub auth_mode: StaffAuthMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StaffRole {
    Frontdesk,
    Admin,
}

impl StaffRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Frontdesk => "frontdesk",
            Self::Admin => "admin",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "frontdesk" => Some(Self::Frontdesk),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

pub fn hash_password(plain: &str) -> Result<String, String> {
    let trimmed = plain.trim();
    if trimmed.len() < 8 {
        return Err("密碼長度至少需要 8 個字元".into());
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(trimmed.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("password hash failed: {e}"))
}

pub fn verify_password(plain: &str, phc_hash: &str) -> bool {
    let phc = phc_hash.trim();
    if phc.is_empty() || plain.is_empty() {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(plain.as_bytes(), &parsed)
        .is_ok()
}

#[derive(Debug, Clone)]
pub struct StaffSession {
    pub role: StaffRole,
    pub expires_at: DateTime<Utc>,
}

#[derive(Default)]
pub struct StaffSessionStore {
    sessions: Mutex<HashMap<String, StaffSession>>,
}

impl StaffSessionStore {
    pub fn create(&self, role: StaffRole, now: DateTime<Utc>) -> String {
        let raw_token = generate_session_token();
        let token_hash = sha256_hex(&raw_token);
        let mut map = self.sessions.lock().expect("staff session mutex");
        map.retain(|_, s| s.expires_at > now);
        map.insert(
            token_hash,
            StaffSession {
                role,
                expires_at: now + Duration::hours(8),
            },
        );
        raw_token
    }

    pub fn get(&self, raw_token: &str, now: DateTime<Utc>) -> Option<StaffSession> {
        let token_hash = sha256_hex(raw_token);
        let mut map = self.sessions.lock().expect("staff session mutex");
        let session = map.get(&token_hash)?.clone();
        if session.expires_at <= now {
            map.remove(&token_hash);
            return None;
        }
        Some(session)
    }

    pub fn remove(&self, raw_token: &str) {
        let token_hash = sha256_hex(raw_token);
        self.sessions
            .lock()
            .expect("staff session mutex")
            .remove(&token_hash);
    }
}

pub fn is_valid_proxy_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 128
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'-'))
}

pub fn compute_trusted_proxy_signature(
    secret: &str,
    timestamp: i64,
    role: StaffRole,
    user: &str,
) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC-SHA256 accepts any key size");
    let canonical = format!("vb-staff-v1\n{}\n{}\n{}", timestamp, role.as_str(), user);
    mac.update(canonical.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn verify_trusted_proxy_headers(
    headers: &HeaderMap,
    secret: &str,
    now: DateTime<Utc>,
) -> Result<Option<StaffPrincipal>, &'static str> {
    let any_present = [
        STAFF_PROXY_USER_HEADER,
        STAFF_PROXY_ROLE_HEADER,
        STAFF_PROXY_TIMESTAMP_HEADER,
        STAFF_PROXY_SIGNATURE_HEADER,
    ]
    .iter()
    .any(|name| headers.contains_key(*name));

    if !any_present {
        return Ok(None);
    }

    let invalid = "無效的中樞代理認證標頭";
    let get_str = |name: &str| -> Result<&str, &'static str> {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .ok_or(invalid)
    };

    let user = get_str(STAFF_PROXY_USER_HEADER)?;
    if !is_valid_proxy_user(user) {
        return Err(invalid);
    }
    let role_raw = get_str(STAFF_PROXY_ROLE_HEADER)?;
    let role = StaffRole::parse(role_raw).ok_or(invalid)?;

    let ts_raw = get_str(STAFF_PROXY_TIMESTAMP_HEADER)?;
    let ts: i64 = ts_raw.parse().map_err(|_| invalid)?;
    if (now.timestamp() - ts).abs() > STAFF_PROXY_MAX_SKEW_SECS {
        return Err(invalid);
    }

    let sig_hex = get_str(STAFF_PROXY_SIGNATURE_HEADER)?;
    if sig_hex.len() != 64
        || !sig_hex
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid);
    }
    let sig_bytes = hex::decode(sig_hex).map_err(|_| invalid)?;

    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC-SHA256 accepts any key size");
    let canonical = format!("vb-staff-v1\n{}\n{}\n{}", ts, role.as_str(), user);
    mac.update(canonical.as_bytes());
    mac.verify_slice(&sig_bytes).map_err(|_| invalid)?;

    Ok(Some(StaffPrincipal {
        role,
        actor_id: Some(user.to_string()),
        auth_mode: StaffAuthMode::TrustedProxy,
    }))
}
