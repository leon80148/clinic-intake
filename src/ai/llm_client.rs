use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::config::AiConfig;
use crate::settings::RuntimeSettings;

#[derive(Debug, Clone)]
pub struct LlmJsonOutput {
    pub data: Value,
    pub model: String,
}

#[async_trait]
pub trait LlmClient: Send + Sync {
    fn is_configured(&self) -> bool;

    async fn call_json(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        timeout_ms: u64,
        temperature: f32,
    ) -> Result<LlmJsonOutput, String>;
}

pub struct OpenAiCompatibleLlmClient {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    model: String,
}

#[derive(Deserialize)]
struct ChatCompletionResponse {
    model: Option<String>,
    choices: Option<Vec<ChatChoice>>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: Option<ChatMessage>,
}

#[derive(Deserialize)]
struct ChatMessage {
    content: Option<String>,
}

fn extract_json_object(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}')) {
        if end > start {
            return &trimmed[start..=end];
        }
    }
    trimmed
}

impl OpenAiCompatibleLlmClient {
    pub fn new(base_url: String, api_key: String, model: String) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url,
            api_key,
            model,
        }
    }
}

struct LlmCallParams<'a> {
    base_url: &'a str,
    api_key: &'a str,
    model: &'a str,
    system_prompt: &'a str,
    user_prompt: &'a str,
    timeout_ms: u64,
    temperature: f32,
}

async fn execute_json_call(
    http: &reqwest::Client,
    params: LlmCallParams<'_>,
) -> Result<LlmJsonOutput, String> {
    if params.api_key.trim().is_empty() || params.base_url.trim().is_empty() {
        return Err("AI API key is not configured".into());
    }
    if params.model.trim().is_empty() {
        return Err("AI model is not configured".into());
    }

    let url = format!("{}/chat/completions", params.base_url.trim_end_matches('/'));
    let omit_temperature = params.model.starts_with("gpt-5")
        || params.model.starts_with("gpt-6")
        || params.model.starts_with("o1")
        || params.model.starts_with("o3")
        || params.model.starts_with("o4");
    let mut body = json!({
        "model": params.model,
        "response_format": { "type": "json_object" },
        "messages": [
            { "role": "system", "content": params.system_prompt },
            { "role": "user", "content": params.user_prompt }
        ]
    });
    if omit_temperature {
        body["reasoning_effort"] = json!("low");
    } else {
        body["temperature"] = json!(params.temperature);
    }

    let res = http
        .post(url)
        .bearer_auth(params.api_key.trim())
        .timeout(Duration::from_millis(params.timeout_ms))
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("LLM request failed: {e}"))?;

    if !res.status().is_success() {
        return Err(format!("LLM HTTP {}", res.status().as_u16()));
    }

    let parsed_resp: ChatCompletionResponse = res
        .json()
        .await
        .map_err(|e| format!("LLM response decode failed: {e}"))?;

    let content = parsed_resp
        .choices
        .and_then(|mut c| c.pop())
        .and_then(|c| c.message)
        .and_then(|m| m.content)
        .ok_or_else(|| "LLM returned empty content".to_string())?;

    let data: Value = serde_json::from_str(extract_json_object(&content))
        .map_err(|e| format!("LLM JSON parse failed: {e}"))?;

    Ok(LlmJsonOutput {
        data,
        model: parsed_resp
            .model
            .unwrap_or_else(|| params.model.to_string()),
    })
}

#[async_trait]
impl LlmClient for OpenAiCompatibleLlmClient {
    fn is_configured(&self) -> bool {
        !self.api_key.trim().is_empty()
            && !self.base_url.trim().is_empty()
            && !self.model.trim().is_empty()
    }

    async fn call_json(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        timeout_ms: u64,
        temperature: f32,
    ) -> Result<LlmJsonOutput, String> {
        execute_json_call(
            &self.http,
            LlmCallParams {
                base_url: &self.base_url,
                api_key: &self.api_key,
                model: &self.model,
                system_prompt,
                user_prompt,
                timeout_ms,
                temperature,
            },
        )
        .await
    }
}

pub struct DynamicLlmClient {
    http: reqwest::Client,
    base_config: AiConfig,
    runtime_settings: Arc<RwLock<RuntimeSettings>>,
    use_summary_model: bool,
}

impl DynamicLlmClient {
    pub fn new(
        base_config: AiConfig,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
        use_summary_model: bool,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_config,
            runtime_settings,
            use_summary_model,
        }
    }

    fn snapshot(&self) -> (String, String, String) {
        let cfg = self
            .runtime_settings
            .read()
            .map(|rt| rt.effective_ai_config(&self.base_config))
            .unwrap_or_else(|_| self.base_config.clone());
        let model = if self.use_summary_model {
            cfg.summary_model
        } else {
            cfg.model
        };
        (cfg.base_url, cfg.api_key, model)
    }
}

#[async_trait]
impl LlmClient for DynamicLlmClient {
    fn is_configured(&self) -> bool {
        let (base_url, api_key, model) = self.snapshot();
        !api_key.trim().is_empty() && !base_url.trim().is_empty() && !model.trim().is_empty()
    }

    async fn call_json(
        &self,
        system_prompt: &str,
        user_prompt: &str,
        timeout_ms: u64,
        temperature: f32,
    ) -> Result<LlmJsonOutput, String> {
        let (base_url, api_key, model) = self.snapshot();
        execute_json_call(
            &self.http,
            LlmCallParams {
                base_url: &base_url,
                api_key: &api_key,
                model: &model,
                system_prompt,
                user_prompt,
                timeout_ms,
                temperature,
            },
        )
        .await
    }
}
