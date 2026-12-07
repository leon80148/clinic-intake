use std::env;
use std::path::Path;

use crate::his::HisMode;

pub const RECENT_VISITS_CONSENT_VERSION: &str = "2026-12-v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DbBackend {
    #[default]
    Postgres,
    Sqlite,
}

impl DbBackend {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "postgres" | "postgresql" | "pg" => Ok(Self::Postgres),
            "sqlite" | "sqlite3" => Ok(Self::Sqlite),
            other => Err(format!(
                "unsupported DB_BACKEND {other:?} (expected 'postgres' or 'sqlite')"
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Postgres => "postgres",
            Self::Sqlite => "sqlite",
        }
    }
}

#[derive(Debug, Clone)]
pub struct HisConfig {
    pub adapter: HisMode,
    pub bridge_base_url: String,
    pub bridge_api_key: String,
    pub bridge_timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub struct PgConfig {
    pub host: String,
    pub port: u16,
    pub database: String,
    pub user: String,
    pub password: String,
}

impl PgConfig {
    pub fn connection_url(&self) -> String {
        format!(
            "postgres://{}:{}@{}:{}/{}",
            self.user, self.password, self.host, self.port, self.database
        )
    }
}

#[derive(Debug, Clone)]
pub struct AiConfig {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub summary_model: String,
    pub step2_timeout_ms: u64,
    pub summary_timeout_ms: u64,
}

#[derive(Debug, Clone)]
pub struct StaffConfig {
    pub enabled: bool,
    pub bind: String,
    pub frontdesk_password_hash: String,
    pub admin_password_hash: String,
    pub web_dist_dir: String,
    pub cookie_secure: bool,
    pub trusted_proxy_secret: String,
    pub trusted_proxy_only: bool,
}

#[derive(Debug, Clone)]
pub struct FeedbackConfig {
    pub enabled: bool,
    pub public_base_url: String,
    pub staff_base_url: String,
    pub clinic_name: String,
    pub clinic_line_oa_url: String,
    pub google_review_url: String,
    pub delay_minutes: i64,
    pub send_window_start: (u32, u32),
    pub send_window_end: (u32, u32),
    pub min_days_between: i64,
    pub consent_version: String,
    pub line_gateway_base_url: String,
    pub line_gateway_api_key: String,
    pub sms_provider: String,
    pub sms_api_url: String,
    pub sms_user: String,
    pub sms_password: String,
    pub sms_bearer_token: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_user: String,
    pub smtp_password: String,
    pub smtp_from: String,
    pub alert_to: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub port: u16,
    pub host: String,
    pub node_env: String,
    pub cookie_secure: bool,
    pub hash_secret: String,
    pub db_backend: DbBackend,
    pub sqlite_path: String,
    pub log_file: String,
    pub pg: PgConfig,
    pub his: HisConfig,
    pub auto_migrate: bool,
    pub ai: AiConfig,
    pub retention_days: i64,
    pub consent_version: String,
    pub include_completed_registrations: bool,
    pub web_dist_dir: String,
    pub ddx_auto_enabled: bool,
    pub staff: StaffConfig,
    pub feedback: FeedbackConfig,
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default.to_string())
}

fn env_bool(key: &str, default: bool) -> bool {
    env::var(key)
        .ok()
        .map(|v| v.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(default)
}

fn parse_u64_clamped(key: &str, default: u64, min: u64, max: u64) -> u64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|n| n.clamp(min, max))
        .unwrap_or(default)
}

fn parse_hhmm(raw: &str) -> Option<(u32, u32)> {
    let mut parts = raw.trim().split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 {
        return None;
    }
    Some((h, m))
}

pub fn parse_send_window(raw: &str) -> ((u32, u32), (u32, u32)) {
    let mut parts = raw.split('-');
    if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next()) {
        if let (Some(s), Some(e)) = (parse_hhmm(a), parse_hhmm(b)) {
            if s < e {
                return (s, e);
            }
        }
    }
    ((9, 0), (21, 0))
}

pub fn parse_send_window_strict(raw: &str) -> Option<((u32, u32), (u32, u32))> {
    let mut parts = raw.trim().split('-');
    let a = parts.next()?;
    let b = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let s = parse_hhmm(a)?;
    let e = parse_hhmm(b)?;
    (s < e).then_some((s, e))
}

impl ServerConfig {
    pub fn from_env() -> Result<Self, String> {
        Self::from_env_file(None)
    }

    pub fn from_env_file(env_file: Option<&Path>) -> Result<Self, String> {
        if let Some(p) = env_file {
            if let Err(err) = dotenvy::from_path(p) {
                return Err(format!("failed to load env file {}: {err}", p.display()));
            }
        } else {
            let _ = dotenvy::dotenv();
        }
        let db_backend = DbBackend::parse(&env_or("DB_BACKEND", "postgres"))?;
        let sqlite_path = env_or("SQLITE_PATH", "intake.db");
        let log_file = env_or("INTAKE_LOG_FILE", "");
        let his_adapter = HisMode::parse(&env_or("HIS_ADAPTER", "standalone"));
        if db_backend == DbBackend::Sqlite && his_adapter == HisMode::VisionPg {
            return Err(
                "DB_BACKEND=sqlite cannot be combined with HIS_ADAPTER=vision_pg (use HIS_ADAPTER=standalone or http)"
                    .into(),
            );
        }
        let node_env = env_or("NODE_ENV", "development");
        let hash_secret = env_or(
            "INTAKE_HASH_SECRET",
            "dev-only-insecure-secret-change-in-prod",
        );

        if node_env == "production" && hash_secret.len() < 32 {
            return Err("INTAKE_HASH_SECRET must be at least 32 characters in production".into());
        }

        let cookie_secure = env::var("COOKIE_SECURE")
            .ok()
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or_else(|| node_env == "production");

        let include_completed_registrations = env_bool("INCLUDE_COMPLETED_REGISTRATIONS", false);

        let sms_provider = env_or("SMS_PROVIDER", "").to_lowercase();
        let default_sms_url = if sms_provider == "mitake" {
            "https://smsapi.mitake.com.tw/api/mtk/SmSend"
        } else {
            ""
        };
        let smtp_user = env_or("SMTP_USER", "");
        let smtp_from = env_or("SMTP_FROM", &smtp_user);
        let alert_to: Vec<String> = env_or("FEEDBACK_ALERT_TO", "")
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let trusted_proxy_secret = env::var("STAFF_TRUSTED_PROXY_SECRET").unwrap_or_default();
        let trusted_proxy_only = env_bool("STAFF_TRUSTED_PROXY_ONLY", false);
        if !trusted_proxy_secret.is_empty() {
            let valid_len = (32..=256).contains(&trusted_proxy_secret.len());
            let valid_chars = trusted_proxy_secret
                .bytes()
                .all(|b| (0x21..=0x7E).contains(&b));
            if !valid_len || !valid_chars {
                return Err(
                    "STAFF_TRUSTED_PROXY_SECRET must be 32-256 printable non-whitespace ASCII characters"
                        .into(),
                );
            }
        }
        if trusted_proxy_only && trusted_proxy_secret.is_empty() {
            return Err("STAFF_TRUSTED_PROXY_ONLY=true requires STAFF_TRUSTED_PROXY_SECRET".into());
        }

        let (send_window_start, send_window_end) =
            parse_send_window(&env_or("FEEDBACK_SEND_WINDOW", "09:00-21:00"));

        Ok(Self {
            port: parse_u64_clamped("PORT", 5410, 1, 65535) as u16,
            host: env_or("HOST", "127.0.0.1"),
            node_env,
            cookie_secure,
            hash_secret,
            db_backend,
            sqlite_path,
            log_file,
            pg: PgConfig {
                host: env_or("PG_HOST", "127.0.0.1"),
                port: parse_u64_clamped("PG_PORT", 5432, 1, 65535) as u16,
                database: env_or("PG_DATABASE", "clinic_intake"),
                user: env_or("PG_USER", "postgres"),
                password: env::var("PG_PASSWORD").unwrap_or_default(),
            },
            his: HisConfig {
                adapter: his_adapter,
                bridge_base_url: env_or("HIS_BRIDGE_BASE_URL", "")
                    .trim_end_matches('/')
                    .to_string(),
                bridge_api_key: env_or("HIS_BRIDGE_API_KEY", ""),
                bridge_timeout_ms: parse_u64_clamped("HIS_BRIDGE_TIMEOUT_MS", 3000, 500, 15000),
            },
            auto_migrate: env_bool("AUTO_MIGRATE", true),
            ai: {
                let model = env_or("AI_MODEL", "gpt-4o-mini");
                let summary_model = env_or("AI_SUMMARY_MODEL", &model);
                AiConfig {
                    provider: env_or("AI_PROVIDER", "openai"),
                    base_url: env_or("AI_BASE_URL", "https://api.openai.com/v1")
                        .trim_end_matches('/')
                        .to_string(),
                    api_key: env::var("AI_API_KEY")
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    model,
                    summary_model,
                    step2_timeout_ms: parse_u64_clamped("AI_STEP2_TIMEOUT_MS", 8000, 1000, 30000),
                    summary_timeout_ms: parse_u64_clamped(
                        "AI_SUMMARY_TIMEOUT_MS",
                        20000,
                        3000,
                        60000,
                    ),
                }
            },
            retention_days: parse_u64_clamped("INTAKE_RETENTION_DAYS", 30, 7, 90) as i64,
            consent_version: env_or("INTAKE_CONSENT_VERSION", "2026-12-v1"),
            include_completed_registrations,
            web_dist_dir: env_or("WEB_DIST_DIR", "web/dist"),
            ddx_auto_enabled: env_bool("INTAKE_DDX_AUTO_ENABLED", false),
            staff: StaffConfig {
                enabled: env_bool("STAFF_ENABLED", false),
                bind: env_or("STAFF_BIND", "127.0.0.1:5411"),
                frontdesk_password_hash: env_or("STAFF_FRONTDESK_PASSWORD_HASH", ""),
                admin_password_hash: env_or("STAFF_ADMIN_PASSWORD_HASH", ""),
                web_dist_dir: env_or("STAFF_WEB_DIST_DIR", "web/dist-staff"),
                cookie_secure: env_bool("STAFF_COOKIE_SECURE", false),
                trusted_proxy_secret,
                trusted_proxy_only,
            },
            feedback: FeedbackConfig {
                enabled: env_bool("FEEDBACK_ENABLED", false),
                public_base_url: env_or("PUBLIC_BASE_URL", "http://localhost:5410")
                    .trim_end_matches('/')
                    .to_string(),
                staff_base_url: env_or("STAFF_PUBLIC_BASE_URL", "http://127.0.0.1:5411")
                    .trim_end_matches('/')
                    .to_string(),
                clinic_name: env_or("CLINIC_NAME", "本診所"),
                clinic_line_oa_url: env_or("CLINIC_LINE_OA_URL", ""),
                google_review_url: env_or("GOOGLE_REVIEW_URL", ""),
                delay_minutes: parse_u64_clamped("FEEDBACK_DELAY_MINUTES", 30, 0, 1440) as i64,
                send_window_start,
                send_window_end,
                min_days_between: parse_u64_clamped("FEEDBACK_MIN_DAYS_BETWEEN", 30, 1, 365) as i64,
                consent_version: env_or("FEEDBACK_CONSENT_VERSION", "2026-12-feedback-v1"),
                line_gateway_base_url: env_or("LINE_GATEWAY_BASE_URL", "")
                    .trim_end_matches('/')
                    .to_string(),
                line_gateway_api_key: env_or("LINE_GATEWAY_API_KEY", ""),
                sms_provider,
                sms_api_url: env_or("SMS_API_URL", default_sms_url),
                sms_user: env_or("SMS_USER", ""),
                sms_password: env_or("SMS_PASSWORD", ""),
                sms_bearer_token: env_or("SMS_BEARER_TOKEN", ""),
                smtp_host: env_or("SMTP_HOST", "smtp.gmail.com"),
                smtp_port: parse_u64_clamped("SMTP_PORT", 587, 1, 65535) as u16,
                smtp_user,
                smtp_password: env_or("SMTP_PASSWORD", ""),
                smtp_from,
                alert_to,
            },
        })
    }

    pub fn for_test() -> Self {
        Self {
            port: 5410,
            host: "127.0.0.1".into(),
            node_env: "test".into(),
            cookie_secure: false,
            hash_secret: "test-secret-key-1234567890-abcdef".into(),
            db_backend: DbBackend::Postgres,
            sqlite_path: "intake.db".into(),
            log_file: String::new(),
            pg: PgConfig {
                host: "127.0.0.1".into(),
                port: 5432,
                database: "clinic_intake".into(),
                user: "postgres".into(),
                password: String::new(),
            },
            his: HisConfig {
                adapter: HisMode::VisionPg,
                bridge_base_url: String::new(),
                bridge_api_key: String::new(),
                bridge_timeout_ms: 3000,
            },
            auto_migrate: false,
            ai: AiConfig {
                provider: "openai".into(),
                base_url: "https://api.openai.com/v1".into(),
                api_key: String::new(),
                model: "gpt-4o-mini".into(),
                summary_model: "gpt-4o-mini".into(),
                step2_timeout_ms: 8000,
                summary_timeout_ms: 20000,
            },
            retention_days: 30,
            consent_version: "2026-12-v1".into(),
            include_completed_registrations: false,
            web_dist_dir: "web/dist".into(),
            ddx_auto_enabled: false,
            staff: StaffConfig {
                enabled: false,
                bind: "127.0.0.1:5411".into(),
                frontdesk_password_hash: String::new(),
                admin_password_hash: String::new(),
                web_dist_dir: "web/dist-staff".into(),
                cookie_secure: false,
                trusted_proxy_secret: String::new(),
                trusted_proxy_only: false,
            },
            feedback: FeedbackConfig {
                enabled: true,
                public_base_url: "http://localhost:5410".into(),
                staff_base_url: "http://127.0.0.1:5411".into(),
                clinic_name: "範例診所".into(),
                clinic_line_oa_url: String::new(),
                google_review_url: "https://search.google.com/local/writereview?placeid=TEST"
                    .into(),
                delay_minutes: 30,
                send_window_start: (9, 0),
                send_window_end: (21, 0),
                min_days_between: 30,
                consent_version: "2026-12-feedback-v1".into(),
                line_gateway_base_url: String::new(),
                line_gateway_api_key: String::new(),
                sms_provider: String::new(),
                sms_api_url: String::new(),
                sms_user: String::new(),
                sms_password: String::new(),
                sms_bearer_token: String::new(),
                smtp_host: "smtp.gmail.com".into(),
                smtp_port: 587,
                smtp_user: String::new(),
                smtp_password: String::new(),
                smtp_from: String::new(),
                alert_to: Vec::new(),
            },
        }
    }
}
