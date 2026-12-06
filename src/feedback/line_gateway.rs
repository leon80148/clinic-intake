use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::config::FeedbackConfig;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LineSendOutcome {
    Sent,
    NotBound,
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LineQuotaInfo {
    pub r#type: Option<String>,
    pub value: Option<i64>,
    pub used: Option<i64>,
    pub remaining: Option<i64>,
    pub consumption_rate: Option<f64>,
    pub reset_date: Option<String>,
}

#[async_trait]
pub trait LineGatewayClient: Send + Sync {
    fn is_configured(&self) -> bool;
    async fn check_line_status(&self, mrns: &[String]) -> Result<HashMap<String, bool>, String>;
    async fn send_text(&self, mrn: &str, text: &str, request_id: &str) -> LineSendOutcome;
    async fn get_quota(&self) -> Result<Option<LineQuotaInfo>, String>;
}

pub struct NoopLineGatewayClient;

#[async_trait]
impl LineGatewayClient for NoopLineGatewayClient {
    fn is_configured(&self) -> bool {
        false
    }

    async fn check_line_status(&self, _mrns: &[String]) -> Result<HashMap<String, bool>, String> {
        Ok(HashMap::new())
    }

    async fn send_text(&self, _mrn: &str, _text: &str, _request_id: &str) -> LineSendOutcome {
        LineSendOutcome::NotBound
    }

    async fn get_quota(&self) -> Result<Option<LineQuotaInfo>, String> {
        Ok(None)
    }
}

pub struct HttpLineGatewayClient {
    base_url: String,
    api_key: String,
    http: Client,
}

impl HttpLineGatewayClient {
    pub fn new(base_url: String, api_key: String) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.trim().to_string(),
            http,
        }
    }
}

fn unwrap_data(val: &Value) -> &Value {
    val.get("data").unwrap_or(val)
}

#[async_trait]
impl LineGatewayClient for HttpLineGatewayClient {
    fn is_configured(&self) -> bool {
        !self.base_url.is_empty() && !self.api_key.is_empty()
    }

    async fn check_line_status(&self, mrns: &[String]) -> Result<HashMap<String, bool>, String> {
        if !self.is_configured() || mrns.is_empty() {
            return Ok(HashMap::new());
        }

        let mut out = HashMap::new();
        for chunk in mrns.chunks(200) {
            let url = format!("{}/api/gateway/patients/line-status", self.base_url);
            let resp = self
                .http
                .post(&url)
                .header("X-API-Key", &self.api_key)
                .json(&json!({ "medicalRecordNumbers": chunk }))
                .send()
                .await
                .map_err(|e| format!("LINE status request failed: {e}"))?;

            if !resp.status().is_success() {
                return Err(format!("LINE status HTTP {}", resp.status()));
            }
            let body: Value = resp
                .json()
                .await
                .map_err(|e| format!("LINE status parse failed: {e}"))?;
            let data = unwrap_data(&body);
            if let Some(arr) = data.get("results").and_then(|v| v.as_array()) {
                for item in arr {
                    if let (Some(mrn), Some(bound)) = (
                        item.get("medicalRecordNumber").and_then(|v| v.as_str()),
                        item.get("isLineBound").and_then(|v| v.as_bool()),
                    ) {
                        out.insert(mrn.to_string(), bound);
                    }
                }
            }
        }
        Ok(out)
    }

    async fn send_text(&self, mrn: &str, text: &str, request_id: &str) -> LineSendOutcome {
        if !self.is_configured() {
            return LineSendOutcome::NotBound;
        }
        let url = format!("{}/api/gateway/messages/send-text", self.base_url);
        let resp = match self
            .http
            .post(&url)
            .header("X-API-Key", &self.api_key)
            .json(&json!({
                "medicalRecordNumber": mrn,
                "text": text,
                "messageType": "post_visit_feedback",
                "source": "intake_tool",
                "requestId": request_id,
            }))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => return LineSendOutcome::Failed(format!("LINE send request error: {e}")),
        };

        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or_else(|_| json!({}));
        if status.is_success() {
            return LineSendOutcome::Sent;
        }

        let err_code = body
            .pointer("/error/code")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if status.as_u16() == 404 || err_code == "PATIENT_NOT_LINE_BOUND" {
            return LineSendOutcome::NotBound;
        }

        let err_msg = body
            .pointer("/error/message")
            .and_then(|v| v.as_str())
            .unwrap_or("LINE push failed");
        LineSendOutcome::Failed(
            format!("HTTP {status}: {err_code} {err_msg}")
                .trim()
                .to_string(),
        )
    }

    async fn get_quota(&self) -> Result<Option<LineQuotaInfo>, String> {
        if !self.is_configured() {
            return Ok(None);
        }
        let url = format!("{}/api/gateway/quota", self.base_url);
        let resp = self
            .http
            .get(&url)
            .header("X-API-Key", &self.api_key)
            .send()
            .await
            .map_err(|e| format!("LINE quota failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("LINE quota HTTP {}", resp.status()));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("LINE quota parse failed: {e}"))?;
        let data = unwrap_data(&body);
        let parsed: LineQuotaInfo =
            serde_json::from_value(data.clone()).map_err(|e| format!("LINE quota decode: {e}"))?;
        Ok(Some(parsed))
    }
}

pub struct DynamicLineGatewayClient {
    base_config: FeedbackConfig,
    runtime_settings: Arc<RwLock<RuntimeSettings>>,
    http: Client,
}

impl DynamicLineGatewayClient {
    pub fn new(
        base_config: FeedbackConfig,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
    ) -> Self {
        let http = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            base_config,
            runtime_settings,
            http,
        }
    }

    fn current_client(&self) -> Option<HttpLineGatewayClient> {
        let cfg = self
            .runtime_settings
            .read()
            .map(|rt| rt.effective_feedback_config(&self.base_config))
            .unwrap_or_else(|_| self.base_config.clone());
        let base_url = cfg.line_gateway_base_url.trim().trim_end_matches('/');
        let api_key = cfg.line_gateway_api_key.trim();
        if base_url.is_empty() || api_key.is_empty() {
            return None;
        }
        Some(HttpLineGatewayClient {
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            http: self.http.clone(),
        })
    }
}

#[async_trait]
impl LineGatewayClient for DynamicLineGatewayClient {
    fn is_configured(&self) -> bool {
        self.current_client().is_some()
    }

    async fn check_line_status(&self, mrns: &[String]) -> Result<HashMap<String, bool>, String> {
        match self.current_client() {
            Some(client) => client.check_line_status(mrns).await,
            None => Ok(HashMap::new()),
        }
    }

    async fn send_text(&self, mrn: &str, text: &str, request_id: &str) -> LineSendOutcome {
        match self.current_client() {
            Some(client) => client.send_text(mrn, text, request_id).await,
            None => LineSendOutcome::NotBound,
        }
    }

    async fn get_quota(&self) -> Result<Option<LineQuotaInfo>, String> {
        match self.current_client() {
            Some(client) => client.get_quota().await,
            None => Ok(None),
        }
    }
}
