use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::{
    parse_send_window_strict, AiConfig, FeedbackConfig, ServerConfig, StaffConfig,
};
use crate::settings_crypto::{decrypt_secret, encrypt_secret};
use crate::staff::auth::StaffRole;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EditableSettings {
    pub clinic_name: String,
    pub feedback_enabled: bool,
    pub google_review_url: String,
    pub feedback_delay_minutes: i64,
    pub feedback_send_window: String,
    pub feedback_min_days_between: i64,
    pub feedback_alert_to: String,
    pub clinic_line_oa_url: String,
    pub hide_phone_when_no_sms: bool,

    // Operational settings
    pub retention_days: i64,
    pub include_completed_registrations: bool,
    pub public_base_url: String,
    pub staff_base_url: String,
    pub ddx_auto_enabled: bool,

    // AI settings
    pub ai_provider: String,
    pub ai_base_url: String,
    pub ai_model: String,
    pub ai_summary_model: String,
    pub ai_step2_timeout_ms: u64,
    pub ai_summary_timeout_ms: u64,

    // Channel non-secret settings
    pub line_gateway_base_url: String,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub smtp_user: String,
    pub smtp_from: String,
    pub sms_provider: String,
    pub sms_api_url: String,
    pub sms_user: String,
}

impl Default for EditableSettings {
    fn default() -> Self {
        Self {
            clinic_name: "本診所".to_string(),
            feedback_enabled: true,
            google_review_url: String::new(),
            feedback_delay_minutes: 30,
            feedback_send_window: "09:00-21:00".to_string(),
            feedback_min_days_between: 30,
            feedback_alert_to: String::new(),
            clinic_line_oa_url: String::new(),
            hide_phone_when_no_sms: true,
            retention_days: 90,
            include_completed_registrations: true,
            public_base_url: String::new(),
            staff_base_url: String::new(),
            ddx_auto_enabled: false,
            ai_provider: "openai".to_string(),
            ai_base_url: String::new(),
            ai_model: String::new(),
            ai_summary_model: String::new(),
            ai_step2_timeout_ms: 8000,
            ai_summary_timeout_ms: 12000,
            line_gateway_base_url: String::new(),
            smtp_host: "smtp.gmail.com".to_string(),
            smtp_port: 587,
            smtp_user: String::new(),
            smtp_from: String::new(),
            sms_provider: "none".to_string(),
            sms_api_url: String::new(),
            sms_user: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SecretState {
    #[default]
    Unset,
    Set(String),
    Cleared,
}

#[derive(Debug, Clone, Default)]
pub struct SecretOverrides {
    pub ai_api_key: SecretState,
    pub smtp_password: SecretState,
    pub line_gateway_api_key: SecretState,
    pub sms_password: SecretState,
    pub sms_bearer_token: SecretState,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum StoredSecretOverride {
    Set { encrypted: String },
    Cleared,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum SecretPatchAction {
    Keep,
    Set { value: String },
    Clear,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretsPatch {
    pub ai_api_key: Option<SecretPatchAction>,
    pub smtp_password: Option<SecretPatchAction>,
    pub line_gateway_api_key: Option<SecretPatchAction>,
    pub sms_password: Option<SecretPatchAction>,
    pub sms_bearer_token: Option<SecretPatchAction>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretStatusSummary {
    pub ai_api_key: &'static str,
    pub smtp_password: &'static str,
    pub line_gateway_api_key: &'static str,
    pub sms_password: &'static str,
    pub sms_bearer_token: &'static str,
}

pub type PreparedSecretsPatch = (SecretOverrides, Vec<(&'static str, Value)>);

#[derive(Debug, Clone)]
pub struct RuntimeSettings {
    pub editable: EditableSettings,
    pub frontdesk_password_hash_override: Option<String>,
    pub admin_password_hash_override: Option<String>,
    pub secrets: SecretOverrides,
}

fn format_window(start: (u32, u32), end: (u32, u32)) -> String {
    format!("{:02}:{:02}-{:02}:{:02}", start.0, start.1, end.0, end.1)
}

fn resolve_secret(state: &SecretState, env_fallback: &str) -> String {
    match state {
        SecretState::Set(val) => val.clone(),
        SecretState::Cleared => String::new(),
        SecretState::Unset => env_fallback.to_string(),
    }
}

fn secret_source(state: &SecretState, env_fallback: &str) -> &'static str {
    match state {
        SecretState::Set(_) => "db",
        SecretState::Cleared => "unset",
        SecretState::Unset => {
            if env_fallback.trim().is_empty() {
                "unset"
            } else {
                "env"
            }
        }
    }
}

const SECRET_KEYS: [(&str, &str); 5] = [
    ("secret_ai_api_key", "AI API Key"),
    ("secret_smtp_password", "SMTP 密碼"),
    ("secret_line_gateway_api_key", "LINE Gateway API Key"),
    ("secret_sms_password", "簡訊密碼"),
    ("secret_sms_bearer_token", "簡訊 Bearer Token"),
];

pub fn merge_editable_json(
    base: &EditableSettings,
    incoming: &Value,
) -> Result<EditableSettings, String> {
    let mut merged = serde_json::to_value(base)
        .map_err(|e| format!("failed to serialize base settings: {e}"))?;
    if let (Some(dst), Some(src)) = (merged.as_object_mut(), incoming.as_object()) {
        for (k, v) in src {
            if k != "secrets" && !v.is_null() {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    serde_json::from_value::<EditableSettings>(merged).map_err(|e| format!("設定格式錯誤：{e}"))
}

impl RuntimeSettings {
    pub fn from_config(cfg: &ServerConfig) -> Self {
        Self {
            editable: EditableSettings {
                clinic_name: cfg.feedback.clinic_name.clone(),
                feedback_enabled: cfg.feedback.enabled,
                google_review_url: cfg.feedback.google_review_url.clone(),
                feedback_delay_minutes: cfg.feedback.delay_minutes,
                feedback_send_window: format_window(
                    cfg.feedback.send_window_start,
                    cfg.feedback.send_window_end,
                ),
                feedback_min_days_between: cfg.feedback.min_days_between,
                feedback_alert_to: cfg.feedback.alert_to.join(", "),
                clinic_line_oa_url: cfg.feedback.clinic_line_oa_url.clone(),
                hide_phone_when_no_sms: true,
                retention_days: cfg.retention_days,
                include_completed_registrations: cfg.include_completed_registrations,
                public_base_url: cfg.feedback.public_base_url.clone(),
                staff_base_url: cfg.feedback.staff_base_url.clone(),
                ddx_auto_enabled: cfg.ddx_auto_enabled,
                ai_provider: cfg.ai.provider.clone(),
                ai_base_url: cfg.ai.base_url.clone(),
                ai_model: cfg.ai.model.clone(),
                ai_summary_model: cfg.ai.summary_model.clone(),
                ai_step2_timeout_ms: cfg.ai.step2_timeout_ms,
                ai_summary_timeout_ms: cfg.ai.summary_timeout_ms,
                line_gateway_base_url: cfg.feedback.line_gateway_base_url.clone(),
                smtp_host: cfg.feedback.smtp_host.clone(),
                smtp_port: cfg.feedback.smtp_port,
                smtp_user: cfg.feedback.smtp_user.clone(),
                smtp_from: cfg.feedback.smtp_from.clone(),
                sms_provider: if cfg.feedback.sms_provider.trim().is_empty() {
                    "none".to_string()
                } else {
                    cfg.feedback.sms_provider.trim().to_lowercase()
                },
                sms_api_url: cfg.feedback.sms_api_url.clone(),
                sms_user: cfg.feedback.sms_user.clone(),
            },
            frontdesk_password_hash_override: None,
            admin_password_hash_override: None,
            secrets: SecretOverrides::default(),
        }
    }

    pub fn apply_db_map(&mut self, map: &HashMap<String, Value>) {
        self.apply_db_map_with_secret(map, "");
    }

    pub fn apply_db_map_with_secret(&mut self, map: &HashMap<String, Value>, hash_secret: &str) {
        if let Some(val) = map.get("editable") {
            if let Ok(merged) = merge_editable_json(&self.editable, val) {
                if let Ok(valid) = validate_editable_settings(&merged) {
                    self.editable = valid;
                }
            }
        }
        if let Some(hash) = map
            .get("frontdesk_password_hash")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.frontdesk_password_hash_override = Some(hash.to_string());
        }
        if let Some(hash) = map
            .get("admin_password_hash")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.admin_password_hash_override = Some(hash.to_string());
        }

        let decode_slot = |db_key: &str| -> Option<SecretState> {
            let raw = map.get(db_key)?;
            let stored = serde_json::from_value::<StoredSecretOverride>(raw.clone()).ok()?;
            match stored {
                StoredSecretOverride::Cleared => Some(SecretState::Cleared),
                StoredSecretOverride::Set { encrypted } => decrypt_secret(hash_secret, &encrypted)
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .map(SecretState::Set),
            }
        };

        if let Some(state) = decode_slot("secret_ai_api_key") {
            self.secrets.ai_api_key = state;
        }
        if let Some(state) = decode_slot("secret_smtp_password") {
            self.secrets.smtp_password = state;
        }
        if let Some(state) = decode_slot("secret_line_gateway_api_key") {
            self.secrets.line_gateway_api_key = state;
        }
        if let Some(state) = decode_slot("secret_sms_password") {
            self.secrets.sms_password = state;
        }
        if let Some(state) = decode_slot("secret_sms_bearer_token") {
            self.secrets.sms_bearer_token = state;
        }
    }

    /// Validates and encrypts secret patches, returning `(db_key, json_value)` pairs to persist.
    /// Does not mutate `self.secrets` until committed.
    pub fn prepare_secrets_patch(
        &self,
        patch: &SecretsPatch,
        hash_secret: &str,
    ) -> Result<PreparedSecretsPatch, String> {
        let mut next = self.secrets.clone();
        let mut writes: Vec<(&'static str, Value)> = Vec::new();

        let mut apply_one = |slot: &mut SecretState,
                             action: &Option<SecretPatchAction>,
                             db_key: &'static str,
                             label: &str|
         -> Result<(), String> {
            let Some(action) = action else {
                return Ok(());
            };
            match action {
                SecretPatchAction::Keep => Ok(()),
                SecretPatchAction::Clear => {
                    *slot = SecretState::Cleared;
                    writes.push((db_key, json!({ "mode": "cleared" })));
                    Ok(())
                }
                SecretPatchAction::Set { value } => {
                    let trimmed = value.trim();
                    if trimmed.is_empty() {
                        return Err(format!("{label} 不可為空白；若要移除請點擊清除"));
                    }
                    let encrypted = encrypt_secret(hash_secret, trimmed)
                        .map_err(|e| format!("{label} 加密失敗：{e}"))?;
                    *slot = SecretState::Set(trimmed.to_string());
                    writes.push((db_key, json!({ "mode": "set", "encrypted": encrypted })));
                    Ok(())
                }
            }
        };

        apply_one(
            &mut next.ai_api_key,
            &patch.ai_api_key,
            SECRET_KEYS[0].0,
            SECRET_KEYS[0].1,
        )?;
        apply_one(
            &mut next.smtp_password,
            &patch.smtp_password,
            SECRET_KEYS[1].0,
            SECRET_KEYS[1].1,
        )?;
        apply_one(
            &mut next.line_gateway_api_key,
            &patch.line_gateway_api_key,
            SECRET_KEYS[2].0,
            SECRET_KEYS[2].1,
        )?;
        apply_one(
            &mut next.sms_password,
            &patch.sms_password,
            SECRET_KEYS[3].0,
            SECRET_KEYS[3].1,
        )?;
        apply_one(
            &mut next.sms_bearer_token,
            &patch.sms_bearer_token,
            SECRET_KEYS[4].0,
            SECRET_KEYS[4].1,
        )?;

        Ok((next, writes))
    }

    pub fn secret_status_summary(&self, cfg: &ServerConfig) -> SecretStatusSummary {
        SecretStatusSummary {
            ai_api_key: secret_source(&self.secrets.ai_api_key, &cfg.ai.api_key),
            smtp_password: secret_source(&self.secrets.smtp_password, &cfg.feedback.smtp_password),
            line_gateway_api_key: secret_source(
                &self.secrets.line_gateway_api_key,
                &cfg.feedback.line_gateway_api_key,
            ),
            sms_password: secret_source(&self.secrets.sms_password, &cfg.feedback.sms_password),
            sms_bearer_token: secret_source(
                &self.secrets.sms_bearer_token,
                &cfg.feedback.sms_bearer_token,
            ),
        }
    }

    pub fn effective_ai_config(&self, base: &AiConfig) -> AiConfig {
        let mut out = base.clone();
        out.provider = self.editable.ai_provider.clone();
        out.base_url = self.editable.ai_base_url.clone();
        out.api_key = resolve_secret(&self.secrets.ai_api_key, &base.api_key);
        out.model = self.editable.ai_model.clone();
        out.summary_model = if self.editable.ai_summary_model.trim().is_empty() {
            self.editable.ai_model.clone()
        } else {
            self.editable.ai_summary_model.clone()
        };
        out.step2_timeout_ms = self.editable.ai_step2_timeout_ms;
        out.summary_timeout_ms = self.editable.ai_summary_timeout_ms;
        out
    }

    pub fn effective_feedback_config(&self, base: &FeedbackConfig) -> FeedbackConfig {
        let mut out = base.clone();
        out.clinic_name = self.editable.clinic_name.clone();
        out.enabled = self.editable.feedback_enabled;
        out.google_review_url = self.editable.google_review_url.clone();
        out.delay_minutes = self.editable.feedback_delay_minutes;
        if let Some((start, end)) = parse_send_window_strict(&self.editable.feedback_send_window) {
            out.send_window_start = start;
            out.send_window_end = end;
        }
        out.min_days_between = self.editable.feedback_min_days_between;
        out.alert_to = self
            .editable
            .feedback_alert_to
            .split([',', '，', ';'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        out.clinic_line_oa_url = self.editable.clinic_line_oa_url.clone();
        if !self.editable.public_base_url.trim().is_empty() {
            out.public_base_url = self
                .editable
                .public_base_url
                .trim()
                .trim_end_matches('/')
                .to_string();
        }
        if !self.editable.staff_base_url.trim().is_empty() {
            out.staff_base_url = self
                .editable
                .staff_base_url
                .trim()
                .trim_end_matches('/')
                .to_string();
        }
        out.line_gateway_base_url = self.editable.line_gateway_base_url.clone();
        out.line_gateway_api_key = resolve_secret(
            &self.secrets.line_gateway_api_key,
            &base.line_gateway_api_key,
        );
        out.smtp_host = self.editable.smtp_host.clone();
        out.smtp_port = self.editable.smtp_port;
        out.smtp_user = self.editable.smtp_user.clone();
        out.smtp_from = if self.editable.smtp_from.trim().is_empty() {
            self.editable.smtp_user.clone()
        } else {
            self.editable.smtp_from.clone()
        };
        out.smtp_password = resolve_secret(&self.secrets.smtp_password, &base.smtp_password);
        out.sms_provider = self.editable.sms_provider.clone();
        out.sms_api_url = self.editable.sms_api_url.clone();
        out.sms_user = self.editable.sms_user.clone();
        out.sms_password = resolve_secret(&self.secrets.sms_password, &base.sms_password);
        out.sms_bearer_token =
            resolve_secret(&self.secrets.sms_bearer_token, &base.sms_bearer_token);
        out
    }

    pub fn effective_retention_days(&self) -> i64 {
        self.editable.retention_days
    }

    pub fn effective_include_completed(&self) -> bool {
        self.editable.include_completed_registrations
    }

    pub fn effective_ddx_auto_enabled(&self) -> bool {
        self.editable.ddx_auto_enabled
    }

    pub fn is_sms_configured(&self, base: &FeedbackConfig) -> bool {
        let cfg = self.effective_feedback_config(base);
        match cfg.sms_provider.as_str() {
            "mitake" => {
                !cfg.sms_api_url.is_empty()
                    && !cfg.sms_user.is_empty()
                    && !cfg.sms_password.is_empty()
            }
            "webhook" => !cfg.sms_api_url.is_empty(),
            _ => false,
        }
    }

    pub fn effective_password_hash<'a>(
        &'a self,
        role: StaffRole,
        base: &'a StaffConfig,
    ) -> &'a str {
        match role {
            StaffRole::Frontdesk => self
                .frontdesk_password_hash_override
                .as_deref()
                .unwrap_or(&base.frontdesk_password_hash),
            StaffRole::Admin => self
                .admin_password_hash_override
                .as_deref()
                .unwrap_or(&base.admin_password_hash),
        }
    }
}

fn validate_optional_http_url(
    raw: &str,
    label: &str,
    strip_trailing_slash: bool,
) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) || trimmed.len() > 300 {
        return Err(format!("{label}必須為有效的 http(s):// 網址"));
    }
    if strip_trailing_slash {
        Ok(trimmed.trim_end_matches('/').to_string())
    } else {
        Ok(trimmed.to_string())
    }
}

pub fn validate_editable_settings(input: &EditableSettings) -> Result<EditableSettings, String> {
    let clinic_name = input.clinic_name.trim().to_string();
    if clinic_name.is_empty() || clinic_name.chars().count() > 60 {
        return Err("診所名稱需為 1–60 字元".into());
    }

    let google_review_url =
        validate_optional_http_url(&input.google_review_url, "Google 評論連結", false)?;
    let clinic_line_oa_url =
        validate_optional_http_url(&input.clinic_line_oa_url, "官方 LINE 連結", false)?;
    let public_base_url = validate_optional_http_url(&input.public_base_url, "病人公開網址", true)?;
    let staff_base_url = validate_optional_http_url(&input.staff_base_url, "工作人員網址", true)?;
    let ai_base_url = validate_optional_http_url(&input.ai_base_url, "AI API Base URL ", true)?;
    let line_gateway_base_url =
        validate_optional_http_url(&input.line_gateway_base_url, "LINE Gateway URL ", true)?;
    let sms_api_url = validate_optional_http_url(&input.sms_api_url, "簡訊 API 網址", false)?;

    if !(0..=1440).contains(&input.feedback_delay_minutes) {
        return Err("完診後延遲時間需介於 0 到 1440 分鐘".into());
    }

    if !(1..=365).contains(&input.feedback_min_days_between) {
        return Err("重複邀請冷卻天數需介於 1 到 365 天".into());
    }

    if !(1..=3650).contains(&input.retention_days) {
        return Err("資料保留天數需介於 1 到 3650 天".into());
    }

    let Some((start, end)) = parse_send_window_strict(&input.feedback_send_window) else {
        return Err(
            "發送時段格式需為 HH:MM-HH:MM，且開始時間需早於結束時間（例如 09:00-21:00）".into(),
        );
    };

    let emails: Vec<String> = input
        .feedback_alert_to
        .split([',', '，', ';'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    for email in &emails {
        if !email.contains('@') || email.contains(char::is_whitespace) {
            return Err(format!("通知信箱格式不正確：{email}"));
        }
    }

    let ai_provider = match input.ai_provider.trim().to_lowercase().as_str() {
        "" => "openai".to_string(),
        p @ ("openai" | "gemini" | "anthropic" | "custom") => p.to_string(),
        other => return Err(format!("不支援的 AI 供應商：{other}")),
    };

    let ai_model = input.ai_model.trim().to_string();
    if ai_model.len() > 120 {
        return Err("AI 主模型名稱不可超過 120 字元".into());
    }

    let ai_summary_model = input.ai_summary_model.trim().to_string();
    if ai_summary_model.len() > 120 {
        return Err("AI 摘要模型名稱不可超過 120 字元".into());
    }

    if !(1_000..=120_000).contains(&input.ai_step2_timeout_ms) {
        return Err("互動問卷 AI 逾時需介於 1000 到 120000 毫秒".into());
    }
    if !(1_000..=120_000).contains(&input.ai_summary_timeout_ms) {
        return Err("醫師摘要 AI 逾時需介於 1000 到 120000 毫秒".into());
    }

    let smtp_host = input.smtp_host.trim().to_string();
    if smtp_host.len() > 200 || smtp_host.contains(char::is_whitespace) {
        return Err("SMTP 主機格式不正確".into());
    }
    if input.smtp_port == 0 {
        return Err("SMTP 連接埠需介於 1 到 65535".into());
    }
    let smtp_user = input.smtp_user.trim().to_string();
    if smtp_user.len() > 200 || smtp_user.contains(char::is_whitespace) {
        return Err("SMTP 帳號格式不正確".into());
    }
    let smtp_from = input.smtp_from.trim().to_string();
    if !smtp_from.is_empty()
        && (!smtp_from.contains('@')
            || smtp_from.contains(char::is_whitespace)
            || smtp_from.len() > 200)
    {
        return Err("SMTP 寄件信箱格式不正確".into());
    }

    let sms_provider = match input.sms_provider.trim().to_lowercase().as_str() {
        "" | "none" => "none".to_string(),
        p @ ("mitake" | "webhook") => p.to_string(),
        other => return Err(format!("不支援的簡訊供應商：{other}")),
    };
    let sms_user = input.sms_user.trim().to_string();
    if sms_user.len() > 120 {
        return Err("簡訊帳號不可超過 120 字元".into());
    }

    Ok(EditableSettings {
        clinic_name,
        feedback_enabled: input.feedback_enabled,
        google_review_url,
        feedback_delay_minutes: input.feedback_delay_minutes,
        feedback_send_window: format_window(start, end),
        feedback_min_days_between: input.feedback_min_days_between,
        feedback_alert_to: emails.join(", "),
        clinic_line_oa_url,
        hide_phone_when_no_sms: input.hide_phone_when_no_sms,
        retention_days: input.retention_days,
        include_completed_registrations: input.include_completed_registrations,
        public_base_url,
        staff_base_url,
        ddx_auto_enabled: input.ddx_auto_enabled,
        ai_provider,
        ai_base_url,
        ai_model,
        ai_summary_model,
        ai_step2_timeout_ms: input.ai_step2_timeout_ms,
        ai_summary_timeout_ms: input.ai_summary_timeout_ms,
        line_gateway_base_url,
        smtp_host,
        smtp_port: input.smtp_port,
        smtp_user,
        smtp_from,
        sms_provider,
        sms_api_url,
        sms_user,
    })
}
