use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde_json::json;

use crate::config::FeedbackConfig;
use crate::settings::RuntimeSettings;

#[async_trait]
pub trait SmsSender: Send + Sync {
    fn is_configured(&self) -> bool;
    async fn send_sms(&self, phone: &str, message: &str) -> Result<String, String>;
}

pub struct NoopSmsSender;

#[async_trait]
impl SmsSender for NoopSmsSender {
    fn is_configured(&self) -> bool {
        false
    }

    async fn send_sms(&self, _phone: &str, _message: &str) -> Result<String, String> {
        Err("SMS provider not configured".into())
    }
}

pub struct MitakeSmsSender {
    api_url: String,
    username: String,
    password: String,
    http: Client,
}

impl MitakeSmsSender {
    pub fn new(api_url: String, username: String, password: String) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            api_url,
            username,
            password,
            http,
        }
    }
}

#[async_trait]
impl SmsSender for MitakeSmsSender {
    fn is_configured(&self) -> bool {
        !self.api_url.is_empty() && !self.username.is_empty() && !self.password.is_empty()
    }

    async fn send_sms(&self, phone: &str, message: &str) -> Result<String, String> {
        if !self.is_configured() {
            return Err("Mitake SMS credentials missing".into());
        }
        let resp = self
            .http
            .post(&self.api_url)
            .query(&[("CharsetURL", "UTF-8")])
            .form(&[
                ("username", self.username.as_str()),
                ("password", self.password.as_str()),
                ("dstaddr", phone),
                ("smbody", message),
            ])
            .send()
            .await
            .map_err(|e| format!("Mitake SMS request error: {e}"))?;

        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("Mitake HTTP {status}"));
        }

        // 三竹回應格式為 INI 文字，含 statuscode=0/1/2/4 表示成功受理
        let code = body
            .lines()
            .find_map(|line| line.trim().strip_prefix("statuscode="))
            .map(str::trim)
            .unwrap_or("");
        if matches!(code, "0" | "1" | "2" | "4") {
            let msgid = body
                .lines()
                .find_map(|line| line.trim().strip_prefix("msgid="))
                .unwrap_or("ok")
                .trim()
                .to_string();
            Ok(msgid)
        } else {
            Err(format!("Mitake statuscode={code}"))
        }
    }
}

pub struct WebhookSmsSender {
    api_url: String,
    bearer_token: String,
    http: Client,
}

impl WebhookSmsSender {
    pub fn new(api_url: String, bearer_token: String) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            api_url,
            bearer_token,
            http,
        }
    }
}

#[async_trait]
impl SmsSender for WebhookSmsSender {
    fn is_configured(&self) -> bool {
        !self.api_url.is_empty()
    }

    async fn send_sms(&self, phone: &str, message: &str) -> Result<String, String> {
        if !self.is_configured() {
            return Err("Webhook SMS URL missing".into());
        }
        let mut req = self.http.post(&self.api_url).json(&json!({
            "phone": phone,
            "message": message,
        }));
        if !self.bearer_token.is_empty() {
            req = req.bearer_auth(&self.bearer_token);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("SMS webhook error: {e}"))?;
        if resp.status().is_success() {
            Ok("webhook_ok".into())
        } else {
            Err(format!("SMS webhook HTTP {}", resp.status()))
        }
    }
}

pub fn build_sms_sender(cfg: &FeedbackConfig) -> Arc<dyn SmsSender> {
    match cfg.sms_provider.as_str() {
        "mitake" if !cfg.sms_user.is_empty() && !cfg.sms_password.is_empty() => {
            Arc::new(MitakeSmsSender::new(
                cfg.sms_api_url.clone(),
                cfg.sms_user.clone(),
                cfg.sms_password.clone(),
            ))
        }
        "webhook" if !cfg.sms_api_url.is_empty() => Arc::new(WebhookSmsSender::new(
            cfg.sms_api_url.clone(),
            cfg.sms_bearer_token.clone(),
        )),
        _ => Arc::new(NoopSmsSender),
    }
}

#[derive(PartialEq, Eq)]
struct SmsConfigKey {
    provider: String,
    api_url: String,
    user: String,
    password: String,
    bearer_token: String,
}

pub struct DynamicSmsSender {
    base_config: FeedbackConfig,
    runtime_settings: Arc<RwLock<RuntimeSettings>>,
    cached: Mutex<Option<(SmsConfigKey, Arc<dyn SmsSender>)>>,
}

impl DynamicSmsSender {
    pub fn new(
        base_config: FeedbackConfig,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
    ) -> Self {
        Self {
            base_config,
            runtime_settings,
            cached: Mutex::new(None),
        }
    }

    fn current_sender(&self) -> Arc<dyn SmsSender> {
        let cfg = self
            .runtime_settings
            .read()
            .map(|rt| rt.effective_feedback_config(&self.base_config))
            .unwrap_or_else(|_| self.base_config.clone());
        let key = SmsConfigKey {
            provider: cfg.sms_provider.clone(),
            api_url: cfg.sms_api_url.clone(),
            user: cfg.sms_user.clone(),
            password: cfg.sms_password.clone(),
            bearer_token: cfg.sms_bearer_token.clone(),
        };
        if let Ok(mut guard) = self.cached.lock() {
            if let Some((cached_key, sender)) = guard.as_ref() {
                if *cached_key == key {
                    return Arc::clone(sender);
                }
            }
            let sender = build_sms_sender(&cfg);
            *guard = Some((key, Arc::clone(&sender)));
            return sender;
        }
        build_sms_sender(&cfg)
    }
}

#[async_trait]
impl SmsSender for DynamicSmsSender {
    fn is_configured(&self) -> bool {
        self.current_sender().is_configured()
    }

    async fn send_sms(&self, phone: &str, message: &str) -> Result<String, String> {
        self.current_sender().send_sms(phone, message).await
    }
}
