use std::collections::HashMap;
use std::sync::Mutex;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

pub fn sha256_hex(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    hex::encode(hasher.finalize())
}

/// 計算 HMAC-SHA256 雜湊（與外部醫師端認領契約位元組一致）
pub fn hmac_hash(secret: &str, namespace: &str, value: &str) -> String {
    let mut mac =
        HmacSha256::new_from_slice(secret.as_bytes()).expect("HMAC-SHA256 accepts any key size");
    mac.update(format!("{}:{}", namespace, value.trim()).as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

pub fn generate_session_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 姓名遮蔽（保留首尾字元）
pub fn mask_display_name(name: &str) -> String {
    let chars: Vec<char> = name.trim().chars().collect();
    match chars.len() {
        0 => String::new(),
        1 => chars[0].to_string(),
        2 => format!("{}○", chars[0]),
        n => {
            let mut out = String::new();
            out.push(chars[0]);
            for _ in 0..(n - 2) {
                out.push('○');
            }
            out.push(chars[n - 1]);
            out
        }
    }
}

/// 正規化台灣手機號碼為 `09xxxxxxxx`（10 碼），不符回傳 None。
/// 支援 `0912-345-678`、`0912 345 678`、`+886912345678`、`886912345678`。
pub fn normalize_tw_mobile(raw: &str) -> Option<String> {
    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    let local = if let Some(rest) = digits.strip_prefix("886") {
        if rest.starts_with('9') && rest.len() == 9 {
            format!("0{rest}")
        } else {
            return None;
        }
    } else {
        digits
    };

    if local.len() == 10 && local.starts_with("09") {
        Some(local)
    } else {
        None
    }
}

/// 遮蔽台灣手機號碼為 `0912***678`
pub fn mask_mobile(mobile: &str) -> String {
    let chars: Vec<char> = mobile.trim().chars().collect();
    if chars.len() == 10 {
        let head: String = chars[0..4].iter().collect();
        let tail: String = chars[7..10].iter().collect();
        format!("{head}***{tail}")
    } else {
        "****".to_string()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitResult {
    pub allowed: bool,
    pub retry_after_seconds: u64,
}

pub struct SlidingWindowRateLimiter {
    max_requests: usize,
    window_ms: i64,
    buckets: Mutex<HashMap<String, Vec<i64>>>,
}

impl SlidingWindowRateLimiter {
    pub fn new(max_requests: usize, window_ms: i64) -> Self {
        Self {
            max_requests,
            window_ms,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    pub fn check(&self, key: &str, now_ms: i64) -> RateLimitResult {
        let mut map = self.buckets.lock().expect("rate limiter mutex poisoned");
        let cutoff = now_ms - self.window_ms;
        let entry = map.entry(key.to_string()).or_default();
        entry.retain(|&ts| ts > cutoff);

        if entry.len() >= self.max_requests {
            let oldest = entry.first().copied().unwrap_or(now_ms);
            let wait_ms = (oldest + self.window_ms - now_ms).max(1000);
            return RateLimitResult {
                allowed: false,
                retry_after_seconds: ((wait_ms + 999) / 1000) as u64,
            };
        }

        entry.push(now_ms);
        RateLimitResult {
            allowed: true,
            retry_after_seconds: 0,
        }
    }
}
