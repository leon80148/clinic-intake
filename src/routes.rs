use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::services::{ServeDir, ServeFile};
use uuid::Uuid;

use crate::ai::llm_client::LlmClient;
use crate::ai::step2_generator::generate_step2_questions;
use crate::ai::summary_generator::{
    build_deterministic_summary, generate_doctor_objective_summary, SUMMARY_PROMPT_VERSION,
};
use crate::config::{AiConfig, FeedbackConfig, ServerConfig};
use crate::db::{
    CreateFeedbackOptIn, CreateSessionInput, FeedbackDataStore, IdentityPatch, IntakeDataStore,
    RegisteredPatientMatch,
};
use crate::feedback::line_gateway::{LineGatewayClient, NoopLineGatewayClient};
use crate::feedback::mailer::{FeedbackAlertEmail, FeedbackMailer, NoopFeedbackMailer};
use crate::his::HisMode;
use crate::red_flags::evaluate_red_flags;
use crate::rematch::try_rematch_single_session;
use crate::roc_date::{
    get_taipei_date_parts, normalize_identifier_input, parse_flexible_birth_date,
};
use crate::security::{
    generate_session_token, hmac_hash, mask_display_name, mask_mobile, normalize_tw_mobile,
    sha256_hex, SlidingWindowRateLimiter,
};
use crate::settings::{EditableSettings, RuntimeSettings};
use crate::types::{
    ConfirmIdentityRequest, IdentifyRequest, IdentifyResponse, IntakeIdentifyMethod,
    IntakeMatchMode, IntakeSessionStatus, IntakeStep1Data, IntakeStep2Source, Step2SubmitRequest,
};

pub const SESSION_COOKIE_NAME: &str = "clinic_intake_sid";

pub struct AppState {
    pub config: ServerConfig,
    pub store: Arc<dyn IntakeDataStore>,
    pub llm: Arc<dyn LlmClient>,
    pub summary_llm: Arc<dyn LlmClient>,
    pub feedback_store: Option<Arc<dyn FeedbackDataStore>>,
    pub line_client: Arc<dyn LineGatewayClient>,
    pub mailer: Arc<dyn FeedbackMailer>,
    pub runtime_settings: Arc<RwLock<RuntimeSettings>>,
    pub sms_configured: bool,
    pub ip_limiter: SlidingWindowRateLimiter,
    pub birth_limiter: SlidingWindowRateLimiter,
    pub feedback_limiter: SlidingWindowRateLimiter,
    pub pending_disambiguation: Mutex<HashMap<Uuid, Vec<RegisteredPatientMatch>>>,
    pub pending_matched_candidate: Mutex<HashMap<Uuid, RegisteredPatientMatch>>,
    pub now_fn: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    /// 測試時設為 true 讓背景摘要同步等待完成，避免測試 flaky
    pub sync_summary_in_tests: bool,
}

impl AppState {
    pub fn new(
        config: ServerConfig,
        store: Arc<dyn IntakeDataStore>,
        llm: Arc<dyn LlmClient>,
    ) -> Arc<Self> {
        Self::with_summary_llm(config, store, Arc::clone(&llm), llm)
    }

    pub fn with_summary_llm(
        config: ServerConfig,
        store: Arc<dyn IntakeDataStore>,
        llm: Arc<dyn LlmClient>,
        summary_llm: Arc<dyn LlmClient>,
    ) -> Arc<Self> {
        Self::with_all(
            config,
            store,
            llm,
            summary_llm,
            None,
            Arc::new(NoopLineGatewayClient),
            Arc::new(NoopFeedbackMailer),
        )
    }

    pub fn with_all(
        config: ServerConfig,
        store: Arc<dyn IntakeDataStore>,
        llm: Arc<dyn LlmClient>,
        summary_llm: Arc<dyn LlmClient>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        line_client: Arc<dyn LineGatewayClient>,
        mailer: Arc<dyn FeedbackMailer>,
    ) -> Arc<Self> {
        let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&config)));
        Self::with_runtime(
            config,
            store,
            llm,
            summary_llm,
            feedback_store,
            line_client,
            mailer,
            rt,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime(
        config: ServerConfig,
        store: Arc<dyn IntakeDataStore>,
        llm: Arc<dyn LlmClient>,
        summary_llm: Arc<dyn LlmClient>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        line_client: Arc<dyn LineGatewayClient>,
        mailer: Arc<dyn FeedbackMailer>,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
        sms_configured: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            store,
            llm,
            summary_llm,
            feedback_store,
            line_client,
            mailer,
            runtime_settings,
            sms_configured,
            ip_limiter: SlidingWindowRateLimiter::new(15, 10 * 60 * 1000),
            birth_limiter: SlidingWindowRateLimiter::new(8, 10 * 60 * 1000),
            feedback_limiter: SlidingWindowRateLimiter::new(30, 10 * 60 * 1000),
            pending_disambiguation: Mutex::new(HashMap::new()),
            pending_matched_candidate: Mutex::new(HashMap::new()),
            now_fn: Arc::new(Utc::now),
            sync_summary_in_tests: false,
        })
    }

    pub fn live_feedback(&self) -> (EditableSettings, FeedbackConfig) {
        let guard = self.runtime_settings.read().expect("runtime settings lock");
        (
            guard.editable.clone(),
            guard.effective_feedback_config(&self.config.feedback),
        )
    }

    pub fn live_ai_config(&self) -> AiConfig {
        self.runtime_settings
            .read()
            .expect("runtime settings lock")
            .effective_ai_config(&self.config.ai)
    }

    pub fn live_retention_days(&self) -> i64 {
        self.runtime_settings
            .read()
            .expect("runtime settings lock")
            .effective_retention_days()
    }

    pub fn live_include_completed(&self) -> bool {
        self.runtime_settings
            .read()
            .expect("runtime settings lock")
            .effective_include_completed()
    }

    pub fn live_sms_configured(&self) -> bool {
        self.runtime_settings
            .read()
            .expect("runtime settings lock")
            .is_sms_configured(&self.config.feedback)
    }
}

pub fn build_router(state: Arc<AppState>, web_dist_dir: Option<&Path>) -> Router {
    let api = Router::new()
        .route("/health", get(health_handler))
        .route("/api/intake/public-config", get(public_config_handler))
        .route("/api/intake/identify", post(identify_handler))
        .route(
            "/api/intake/confirm-identity",
            post(confirm_identity_handler),
        )
        .route("/api/intake/session", get(session_restore_handler))
        .route("/api/intake/step1", post(step1_handler))
        .route("/api/intake/step2", post(step2_handler))
        .route(
            "/api/intake/feedback-prefill",
            get(feedback_prefill_handler),
        )
        .route("/api/intake/feedback-opt-in", post(feedback_opt_in_handler))
        .route(
            "/api/feedback/:token",
            get(feedback_get_handler).post(feedback_submit_handler),
        )
        .route(
            "/api/feedback/:token/google-click",
            post(feedback_google_click_handler),
        )
        .route(
            "/api/feedback/:token/opt-out",
            post(feedback_opt_out_handler),
        )
        .route(
            "/api/*rest",
            any(|| async { json_error(StatusCode::NOT_FOUND, "Not Found") }),
        )
        .with_state(state);

    if let Some(dir) = web_dist_dir {
        if dir != Path::new("embedded") && dir.exists() {
            let index = dir.join("index.html");
            return api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(index)));
        }
        return crate::embedded_web::attach_embedded_patient_assets(api);
    }

    api
}

fn client_ip(headers: &HeaderMap) -> String {
    if let Some(cf) = headers
        .get("cf-connecting-ip")
        .and_then(|v| v.to_str().ok())
    {
        return cf.trim().to_string();
    }
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next() {
            return first.trim().to_string();
        }
    }
    "local".to_string()
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

fn build_session_cookie(token: String, secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::new(SESSION_COOKIE_NAME, token);
    cookie.set_http_only(true);
    cookie.set_secure(secure);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(time::Duration::seconds(3600));
    cookie
}

async fn public_config_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let (editable, _) = state.live_feedback();
    Json(json!({
        "ok": true,
        "clinicName": editable.clinic_name,
        "hisMode": state.store.his_mode().as_str(),
    }))
}

async fn health_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let db_ok = state.store.check_health().await;
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "ok": db_ok,
            "service": "clinic-previsit-intake",
            "hisMode": state.store.his_mode().as_str(),
            "aiConfigured": state.llm.is_configured(),
        })),
    )
}

async fn identify_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<IdentifyRequest>,
) -> impl IntoResponse {
    let now = (state.now_fn)();
    let now_ms = now.timestamp_millis();

    let ip = client_ip(&headers);
    let ip_limit = state.ip_limiter.check(&ip, now_ms);
    if !ip_limit.allowed {
        let _ = state
            .store
            .write_audit_log(
                None,
                "identify_rate_limited",
                "patient",
                json!({ "reason": "ip_limit" }),
            )
            .await;
        let mut resp_headers = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(&ip_limit.retry_after_seconds.to_string()) {
            resp_headers.insert("retry-after", val);
        }
        return (
            StatusCode::TOO_MANY_REQUESTS,
            resp_headers,
            jar,
            Json(json!({ "ok": false, "error": "操作過於頻繁，請稍候幾分鐘再試或直接洽詢櫃台" })),
        );
    }

    if !body.consent_accepted {
        return (
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            jar,
            Json(
                json!({ "ok": false, "error": "請先勾選同意個資與問卷說明，或直接略過問卷等候叫號" }),
            ),
        );
    }

    let parsed_birth = match parse_flexible_birth_date(&body.birth_date, now) {
        Ok(b) => b,
        Err(err) => {
            return (
                StatusCode::BAD_REQUEST,
                HeaderMap::new(),
                jar,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };

    let Some((method, normalized_id)) = normalize_identifier_input(&body.identifier) else {
        return (
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            jar,
            Json(
                json!({ "ok": false, "error": "請輸入完整的中文姓名（2 字以上）或身分證字號後 4 碼數字" }),
            ),
        );
    };

    let birth_limit = state.birth_limiter.check(&parsed_birth.roc_date, now_ms);
    if !birth_limit.allowed {
        let _ = state
            .store
            .write_audit_log(
                None,
                "identify_rate_limited",
                "patient",
                json!({ "reason": "birth_limit" }),
            )
            .await;
        let mut resp_headers = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(&birth_limit.retry_after_seconds.to_string()) {
            resp_headers.insert("retry-after", val);
        }
        return (
            StatusCode::TOO_MANY_REQUESTS,
            resp_headers,
            jar,
            Json(json!({ "ok": false, "error": "此生日嘗試次數過多，請稍候再試或洽詢櫃台" })),
        );
    }

    let today = get_taipei_date_parts(now);
    let matches = if state.store.his_mode() == HisMode::Standalone {
        Vec::new()
    } else {
        match state
            .store
            .find_today_registered_matches(
                &today.roc_date,
                &parsed_birth.roc_date,
                &method,
                &normalized_id,
                state.live_include_completed(),
            )
            .await
        {
            Ok(m) => m,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    HeaderMap::new(),
                    jar,
                    Json(json!({ "ok": false, "error": format!("掛號查詢暫時無法使用：{err}") })),
                );
            }
        }
    };

    let raw_token = generate_session_token();
    let token_hash = sha256_hex(&raw_token);
    let secret = &state.config.hash_secret;
    let birth_hash = hmac_hash(secret, "birth", &parsed_birth.roc_date);
    let consent_version = body
        .consent_version
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| state.config.consent_version.clone());

    // Case 1: Unique match in today's registration
    if matches.len() == 1 {
        let m = matches[0].clone();
        let requires_name_confirm = method == IntakeIdentifyMethod::IdLast4;
        let masked_name = mask_display_name(&m.patient_name);
        let hist = state
            .store
            .get_patient_history(&m.kcstmr)
            .await
            .ok()
            .flatten();
        let expand_safety_background = match hist {
            None => true,
            Some(h) => {
                h.visit_count_last_12_months == 0 || h.last_visit_days_ago.unwrap_or(999) > 180
            }
        };

        let clean_name: String = m
            .patient_name
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let session = match state
            .store
            .create_session(CreateSessionInput {
                visit_date: today.naive_date,
                session_token_hash: token_hash,
                kcstmr: if requires_name_confirm {
                    None
                } else {
                    Some(m.kcstmr.clone())
                },
                match_mode: IntakeMatchMode::Matched,
                identify_method: method.clone(),
                birth_date_hash: birth_hash,
                id_last4_hash: Some(hmac_hash(secret, "id_last4", &m.id_last4)),
                name_hash: Some(hmac_hash(secret, "name", &clean_name)),
                masked_display_name: Some(masked_name.clone()),
                confirmed_identity: !requires_name_confirm,
                consent_version,
                retention_days: state.live_retention_days(),
            })
            .await
        {
            Ok(s) => s,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    HeaderMap::new(),
                    jar,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        };

        if requires_name_confirm {
            state
                .pending_matched_candidate
                .lock()
                .expect("mutex")
                .insert(session.id, m);
        }

        let _ = state
            .store
            .write_audit_log(
                Some(session.id),
                "identify_matched",
                "patient",
                json!({ "method": method.as_str(), "requiresNameConfirm": requires_name_confirm }),
            )
            .await;

        let jar = jar.add(build_session_cookie(raw_token, state.config.cookie_secure));
        let resp = IdentifyResponse {
            ok: true,
            session_id: session.id.to_string(),
            mode: IntakeMatchMode::Matched,
            requires_name_confirm,
            masked_name: if requires_name_confirm {
                Some(masked_name)
            } else {
                None
            },
            requires_name_input: false,
            requires_disambiguation: false,
            disambiguation_hint: None,
            expand_safety_background,
        };
        return (
            StatusCode::OK,
            HeaderMap::new(),
            jar,
            Json(serde_json::to_value(resp).unwrap()),
        );
    }

    // Case 2: Rare collision (>= 2 candidates)
    if matches.len() > 1 {
        let id_last4_hash = (method == IntakeIdentifyMethod::IdLast4)
            .then(|| hmac_hash(secret, "id_last4", &normalized_id));
        let name_hash = (method == IntakeIdentifyMethod::Name)
            .then(|| hmac_hash(secret, "name", &normalized_id));

        let session = match state
            .store
            .create_session(CreateSessionInput {
                visit_date: today.naive_date,
                session_token_hash: token_hash,
                kcstmr: None,
                match_mode: IntakeMatchMode::UnmatchedFallback,
                identify_method: method.clone(),
                birth_date_hash: birth_hash,
                id_last4_hash,
                name_hash,
                masked_display_name: None,
                confirmed_identity: false,
                consent_version,
                retention_days: state.live_retention_days(),
            })
            .await
        {
            Ok(s) => s,
            Err(err) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    HeaderMap::new(),
                    jar,
                    Json(json!({ "ok": false, "error": err })),
                );
            }
        };

        state
            .pending_disambiguation
            .lock()
            .expect("mutex")
            .insert(session.id, matches);

        let jar = jar.add(build_session_cookie(raw_token, state.config.cookie_secure));
        let resp = IdentifyResponse {
            ok: true,
            session_id: session.id.to_string(),
            mode: IntakeMatchMode::UnmatchedFallback,
            requires_name_confirm: false,
            masked_name: None,
            requires_name_input: false,
            requires_disambiguation: true,
            disambiguation_hint: Some(if method == IntakeIdentifyMethod::IdLast4 {
                "name".into()
            } else {
                "id_last4".into()
            }),
            expand_safety_background: true,
        };
        return (
            StatusCode::OK,
            HeaderMap::new(),
            jar,
            Json(serde_json::to_value(resp).unwrap()),
        );
    }

    // Case 3: Unmatched (walk-in PG sync lag or new patient) -> ZERO history lookup
    let requires_name_input = method == IntakeIdentifyMethod::IdLast4;
    let id_last4_hash = (method == IntakeIdentifyMethod::IdLast4)
        .then(|| hmac_hash(secret, "id_last4", &normalized_id));
    let name_hash =
        (method == IntakeIdentifyMethod::Name).then(|| hmac_hash(secret, "name", &normalized_id));
    let masked_name =
        (method == IntakeIdentifyMethod::Name).then(|| mask_display_name(&normalized_id));

    let session = match state
        .store
        .create_session(CreateSessionInput {
            visit_date: today.naive_date,
            session_token_hash: token_hash,
            kcstmr: None,
            match_mode: IntakeMatchMode::UnmatchedFallback,
            identify_method: method.clone(),
            birth_date_hash: birth_hash,
            id_last4_hash,
            name_hash,
            masked_display_name: masked_name,
            confirmed_identity: !requires_name_input,
            consent_version,
            retention_days: state.live_retention_days(),
        })
        .await
    {
        Ok(s) => s,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                HeaderMap::new(),
                jar,
                Json(json!({ "ok": false, "error": err })),
            );
        }
    };

    let _ = state
        .store
        .write_audit_log(
            Some(session.id),
            "identify_fallback",
            "patient",
            json!({ "method": method.as_str() }),
        )
        .await;

    let jar = jar.add(build_session_cookie(raw_token, state.config.cookie_secure));
    let resp = IdentifyResponse {
        ok: true,
        session_id: session.id.to_string(),
        mode: IntakeMatchMode::UnmatchedFallback,
        requires_name_confirm: false,
        masked_name: None,
        requires_name_input,
        requires_disambiguation: false,
        disambiguation_hint: None,
        expand_safety_background: true,
    };
    (
        StatusCode::OK,
        HeaderMap::new(),
        jar,
        Json(serde_json::to_value(resp).unwrap()),
    )
}

async fn load_session_from_jar(
    state: &AppState,
    jar: &CookieJar,
) -> Option<crate::db::StoredIntakeSession> {
    let token = jar.get(SESSION_COOKIE_NAME)?.value();
    if token.len() < 16 {
        return None;
    }
    state
        .store
        .get_session_by_token_hash(&sha256_hex(token))
        .await
        .ok()
        .flatten()
}

async fn confirm_identity_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(body): Json<ConfirmIdentityRequest>,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "問卷階段已逾時，請重新驗證");
    };

    // Subcase A: Disambiguation
    let disambig = state
        .pending_disambiguation
        .lock()
        .expect("mutex")
        .remove(&session.id);
    if let (Some(candidates), Some(supp)) = (disambig, body.supplemental_identifier.as_deref()) {
        let Some((method, norm)) = normalize_identifier_input(supp) else {
            return json_error(StatusCode::BAD_REQUEST, "請輸入正確的補充驗證資料");
        };
        let hit = candidates.into_iter().find(|c| match method {
            IntakeIdentifyMethod::IdLast4 => c.id_last4 == norm,
            IntakeIdentifyMethod::Name => {
                c.patient_name
                    .chars()
                    .filter(|ch| !ch.is_whitespace())
                    .collect::<String>()
                    == norm
            }
        });
        if let Some(m) = hit {
            let clean: String = m
                .patient_name
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .collect();
            let secret = &state.config.hash_secret;
            let _ = state
                .store
                .update_identity(
                    session.id,
                    IdentityPatch {
                        kcstmr: Some(Some(m.kcstmr)),
                        match_mode: Some(IntakeMatchMode::Matched),
                        id_last4_hash: Some(Some(hmac_hash(secret, "id_last4", &m.id_last4))),
                        name_hash: Some(Some(hmac_hash(secret, "name", &clean))),
                        masked_display_name: Some(Some(mask_display_name(&m.patient_name))),
                        confirmed_identity: true,
                    },
                )
                .await;
            return (
                StatusCode::OK,
                Json(json!({ "ok": true, "mode": "matched", "confirmed": true })),
            );
        }
        let _ = state
            .store
            .update_identity(
                session.id,
                IdentityPatch {
                    kcstmr: Some(None),
                    match_mode: Some(IntakeMatchMode::UnmatchedFallback),
                    id_last4_hash: None,
                    name_hash: None,
                    masked_display_name: None,
                    confirmed_identity: true,
                },
            )
            .await;
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "mode": "unmatched_fallback", "confirmed": true })),
        );
    }

    // Subcase B: Masked name confirm after ID last-4 match
    let pending = state
        .pending_matched_candidate
        .lock()
        .expect("mutex")
        .remove(&session.id);
    if let Some(candidate) = pending {
        if body.confirmed == Some(true) {
            let _ = state
                .store
                .update_identity(
                    session.id,
                    IdentityPatch {
                        kcstmr: Some(Some(candidate.kcstmr)),
                        match_mode: Some(IntakeMatchMode::Matched),
                        id_last4_hash: None,
                        name_hash: None,
                        masked_display_name: None,
                        confirmed_identity: true,
                    },
                )
                .await;
            return (
                StatusCode::OK,
                Json(json!({ "ok": true, "mode": "matched", "confirmed": true })),
            );
        }
        let _ = state
            .store
            .update_identity(
                session.id,
                IdentityPatch {
                    kcstmr: Some(None),
                    match_mode: Some(IntakeMatchMode::UnmatchedFallback),
                    id_last4_hash: Some(None),
                    name_hash: Some(None),
                    masked_display_name: Some(None),
                    confirmed_identity: false,
                },
            )
            .await;
        let _ = state
            .store
            .write_audit_log(
                Some(session.id),
                "identity_rejected",
                "patient",
                json!({ "reason": "masked_name_rejected" }),
            )
            .await;
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "mode": "unmatched_fallback",
                "confirmed": false,
                "requiresNameInput": true
            })),
        );
    }

    // Subcase C: Fallback name entry
    if let Some(fallback_name) = body.fallback_name.as_deref() {
        let cleaned: String = fallback_name
            .trim()
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let has_name = cleaned.chars().count() >= 2;
        let _ = state
            .store
            .update_identity(
                session.id,
                IdentityPatch {
                    kcstmr: None,
                    match_mode: None,
                    id_last4_hash: None,
                    name_hash: Some(
                        has_name.then(|| hmac_hash(&state.config.hash_secret, "name", &cleaned)),
                    ),
                    masked_display_name: Some(has_name.then(|| mask_display_name(&cleaned))),
                    confirmed_identity: true,
                },
            )
            .await;
        return (
            StatusCode::OK,
            Json(json!({ "ok": true, "mode": "unmatched_fallback", "confirmed": true })),
        );
    }

    json_error(StatusCode::BAD_REQUEST, "無效的確認請求")
}

async fn session_restore_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "尚無進行中的問卷");
    };

    let has_pending_confirm = state
        .pending_matched_candidate
        .lock()
        .expect("mutex")
        .contains_key(&session.id);

    let patient_questions: Vec<_> = session
        .step2_questions
        .iter()
        .map(|q| q.for_patient())
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "session": {
                "id": session.id.to_string(),
                "mode": session.match_mode,
                "status": session.status,
                "confirmedIdentity": session.confirmed_identity,
                "requiresNameConfirm": has_pending_confirm,
                "maskedName": if has_pending_confirm { session.masked_display_name } else { None },
                "requiresNameInput": !session.confirmed_identity && !has_pending_confirm && session.match_mode == IntakeMatchMode::UnmatchedFallback,
                "expandSafetyBackground": session.match_mode != IntakeMatchMode::Matched,
                "step1": session.step1,
                "step2Questions": patient_questions,
                "step2Answers": session.step2_answers,
            }
        })),
    )
}

async fn step1_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(step1): Json<IntakeStep1Data>,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "問卷階段已逾時，請重新驗證");
    };
    if !session.confirmed_identity {
        return json_error(StatusCode::BAD_REQUEST, "請先完成身分確認");
    }

    let red_flags = evaluate_red_flags(Some(&step1), &[]);

    let (raw_history, patient_name) = if session.match_mode == IntakeMatchMode::Matched {
        if let Some(ref kcstmr) = session.kcstmr {
            let mut h = state.store.get_patient_history(kcstmr).await.ok().flatten();
            let n = state.store.get_patient_name(kcstmr).await.ok().flatten();
            if session.consent_version == crate::config::RECENT_VISITS_CONSENT_VERSION
                && state.llm.is_configured()
                && n.as_deref().is_some_and(|s| !s.trim().is_empty())
            {
                match state
                    .store
                    .get_recent_visits(kcstmr, session.visit_date)
                    .await
                {
                    Ok(visits) if !visits.is_empty() => {
                        h.get_or_insert_with(Default::default).recent_visits = visits;
                    }
                    Ok(_) => {}
                    Err(_) => tracing::warn!("Step 2 recent visit history unavailable"),
                }
            }
            (h, n)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let step2_timeout_ms = state.live_ai_config().step2_timeout_ms;
    let step2_res = generate_step2_questions(
        state.llm.as_ref(),
        step2_timeout_ms,
        &session.match_mode,
        &step1,
        raw_history.as_ref(),
        patient_name.as_deref(),
    )
    .await;

    if let Err(err) = state
        .store
        .save_step1_and_questions(
            session.id,
            &step1,
            &red_flags,
            &step2_res.source,
            &step2_res.questions,
            &IntakeSessionStatus::Step2Ready,
        )
        .await
    {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
    }

    // 第 1 頁送出即產生確定性摘要（零 AI、零延遲），避免病人被提前叫進診間時醫師端無摘要可看
    let quick_summary = build_deterministic_summary(&step1, &[], &[], raw_history.as_ref());
    let _ = state
        .store
        .save_summary(
            session.id,
            &IntakeSessionStatus::Step2Ready,
            Some(&quick_summary),
            Some("deterministic"),
            Some(SUMMARY_PROMPT_VERSION),
            None,
        )
        .await;

    let _ = state
        .store
        .write_audit_log(
            Some(session.id),
            "step1_saved",
            "patient",
            json!({ "redFlagCount": red_flags.len() }),
        )
        .await;

    if step2_res.phi_blocked {
        let _ = state
            .store
            .write_audit_log(
                Some(session.id),
                "phi_scrub_blocked",
                "system",
                json!({ "stage": "step2" }),
            )
            .await;
    }

    let _ = state
        .store
        .write_audit_log(
            Some(session.id),
            if step2_res.source == IntakeStep2Source::RuleFallback {
                "step2_fallback"
            } else {
                "step2_ai_ok"
            },
            "system",
            json!({ "source": step2_res.source.as_str(), "reason": step2_res.fallback_reason }),
        )
        .await;

    let patient_questions: Vec<_> = step2_res
        .questions
        .iter()
        .map(|q| q.for_patient())
        .collect();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "status": "step2_ready",
            "step2Source": step2_res.source,
            "questions": patient_questions,
        })),
    )
}

async fn run_summary_job(state: Arc<AppState>, session_id: Uuid, token_hash: String) {
    let Ok(Some(mut latest)) = state.store.get_session_by_token_hash(&token_hash).await else {
        return;
    };

    // 若送出問卷前仍為未配對，產摘要前先嘗試一次即時補配對（CO05T 可能剛透過 15 秒快速通道同步完畢）
    if latest.kcstmr.is_none() && latest.match_mode == IntakeMatchMode::UnmatchedFallback {
        let now = (state.now_fn)();
        if let Ok(true) = try_rematch_single_session(
            state.store.as_ref(),
            &state.config.hash_secret,
            &latest,
            now,
            "summary_job",
        )
        .await
        {
            if let Ok(Some(reloaded)) = state.store.get_session_by_token_hash(&token_hash).await {
                latest = reloaded;
                if let (Some(ref fb), Some(ref kcstmr)) = (&state.feedback_store, &latest.kcstmr) {
                    let kcstmr_hash = hmac_hash(&state.config.hash_secret, "kcstmr", kcstmr);
                    let masked = latest.masked_display_name.as_deref().unwrap_or("");
                    let _ = fb
                        .sync_kcstmr_by_session(latest.id, kcstmr, &kcstmr_hash, masked)
                        .await;
                }
            }
        }
    }

    let Some(ref step1) = latest.step1 else {
        return;
    };

    // 醫師端摘要僅供診間醫師檢視，已配對（matched）或延遲補配對（claimed）皆可帶入去識別化病史脈絡
    let can_use_history = matches!(
        latest.match_mode,
        IntakeMatchMode::Matched | IntakeMatchMode::Claimed
    );
    let (raw_history, patient_name) = if can_use_history {
        if let Some(ref kcstmr) = latest.kcstmr {
            let h = state.store.get_patient_history(kcstmr).await.ok().flatten();
            let n = state.store.get_patient_name(kcstmr).await.ok().flatten();
            (h, n)
        } else {
            (None, None)
        }
    } else {
        (None, None)
    };

    let summary_timeout_ms = state.live_ai_config().summary_timeout_ms;
    let res = generate_doctor_objective_summary(
        state.summary_llm.as_ref(),
        summary_timeout_ms,
        &latest.match_mode,
        step1,
        &latest.step2_questions,
        &latest.step2_answers,
        raw_history.as_ref(),
        patient_name.as_deref(),
    )
    .await;

    let _ = state
        .store
        .save_summary(
            session_id,
            &IntakeSessionStatus::SummaryReady,
            Some(&res.summary),
            Some(&res.model),
            Some(&res.prompt_version),
            res.error.as_deref(),
        )
        .await;

    if res.phi_blocked {
        let _ = state
            .store
            .write_audit_log(
                Some(session_id),
                "phi_scrub_blocked",
                "system",
                json!({ "stage": "summary" }),
            )
            .await;
    }

    let _ = state
        .store
        .write_audit_log(
            Some(session_id),
            if res.error.is_some() {
                "summary_failed"
            } else {
                "summary_ok"
            },
            "system",
            json!({ "model": res.model, "fallback": res.error.is_some() }),
        )
        .await;
}

async fn step2_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(body): Json<Step2SubmitRequest>,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "問卷階段已逾時，請重新驗證");
    };
    let Some(ref step1) = session.step1 else {
        return json_error(StatusCode::BAD_REQUEST, "請先完成第 1 頁問卷");
    };

    let red_flags = evaluate_red_flags(Some(step1), &body.answers);
    let skipped_src = body.skipped.then_some(IntakeStep2Source::Skipped);

    if let Err(err) = state
        .store
        .save_step2_answers(
            session.id,
            &body.answers,
            skipped_src.as_ref(),
            &red_flags,
            &IntakeSessionStatus::Completed,
        )
        .await
    {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
    }

    if state.sync_summary_in_tests {
        run_summary_job(Arc::clone(&state), session.id, session.session_token_hash).await;
    } else {
        let bg_state = Arc::clone(&state);
        let sid = session.id;
        let th = session.session_token_hash;
        tokio::spawn(async move {
            run_summary_job(bg_state, sid, th).await;
        });
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "status": "completed" })),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedbackOptInRequest {
    consent_accepted: bool,
    #[serde(default)]
    use_on_file_phone: bool,
    phone: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedbackSubmitRequest {
    rating: i16,
    comment: Option<String>,
}

async fn check_line_bound_for_kcstmr(state: &AppState, kcstmr: Option<&str>) -> bool {
    let Some(k) = kcstmr else {
        return false;
    };
    if !state.line_client.is_configured() {
        return false;
    }
    state
        .line_client
        .check_line_status(&[k.to_string()])
        .await
        .ok()
        .and_then(|m| m.get(k).copied())
        .unwrap_or(false)
}

async fn feedback_prefill_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "問卷階段已逾時，請重新驗證");
    };

    let (editable, fb_cfg) = state.live_feedback();
    let Some(ref fb) = state.feedback_store else {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "enabled": false,
                "alreadyOptedIn": false,
                "lineBound": false,
                "maskedPhone": null,
                "smsAvailable": state.live_sms_configured(),
                "hidePhoneWhenNoSms": editable.hide_phone_when_no_sms,
                "clinicLineOaUrl": editable.clinic_line_oa_url,
            })),
        );
    };
    if !fb_cfg.enabled {
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "enabled": false,
                "alreadyOptedIn": false,
                "lineBound": false,
                "maskedPhone": null,
                "smsAvailable": state.live_sms_configured(),
                "hidePhoneWhenNoSms": editable.hide_phone_when_no_sms,
                "clinicLineOaUrl": editable.clinic_line_oa_url,
            })),
        );
    }

    let already_opted_in = fb
        .get_opt_in_by_session(session.id)
        .await
        .ok()
        .flatten()
        .is_some();
    let line_bound = check_line_bound_for_kcstmr(&state, session.kcstmr.as_deref()).await;
    let masked_phone = if let Some(ref kcstmr) = session.kcstmr {
        state
            .store
            .get_patient_mobile(kcstmr)
            .await
            .ok()
            .flatten()
            .map(|p| mask_mobile(&p))
    } else {
        None
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "enabled": true,
            "alreadyOptedIn": already_opted_in,
            "lineBound": line_bound,
            "maskedPhone": masked_phone,
            "smsAvailable": state.live_sms_configured(),
            "hidePhoneWhenNoSms": editable.hide_phone_when_no_sms,
            "clinicLineOaUrl": editable.clinic_line_oa_url,
        })),
    )
}

async fn feedback_opt_in_handler(
    State(state): State<Arc<AppState>>,
    jar: CookieJar,
    Json(body): Json<FeedbackOptInRequest>,
) -> impl IntoResponse {
    let Some(session) = load_session_from_jar(&state, &jar).await else {
        return json_error(StatusCode::UNAUTHORIZED, "問卷階段已逾時，請重新驗證");
    };
    let (_, fb_cfg) = state.live_feedback();
    if !fb_cfg.enabled {
        return json_error(StatusCode::NOT_FOUND, "此功能尚未開放");
    }
    let Some(ref fb) = state.feedback_store else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "回饋服務尚未啟用");
    };
    if !body.consent_accepted {
        return json_error(StatusCode::BAD_REQUEST, "請先勾選同意接收看診回饋邀請");
    }

    let resolved_phone = if let Some(raw_phone) = body
        .phone
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(norm) = normalize_tw_mobile(raw_phone) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "請輸入正確的 09 開頭 10 碼手機號碼",
            );
        };
        Some(norm)
    } else if body.use_on_file_phone {
        if let Some(ref kcstmr) = session.kcstmr {
            state.store.get_patient_mobile(kcstmr).await.ok().flatten()
        } else {
            None
        }
    } else {
        None
    };

    let line_bound = check_line_bound_for_kcstmr(&state, session.kcstmr.as_deref()).await;
    if resolved_phone.is_none() && !line_bound {
        return json_error(
            StatusCode::BAD_REQUEST,
            "請輸入手機號碼，或先確認已綁定診所官方 LINE",
        );
    }

    let secret = &state.config.hash_secret;
    let phone_hash = resolved_phone
        .as_deref()
        .map(|p| hmac_hash(secret, "phone", p));
    let kcstmr_hash = session
        .kcstmr
        .as_deref()
        .map(|k| hmac_hash(secret, "kcstmr", k));

    let now = (state.now_fn)();
    let has_phone = resolved_phone.is_some();
    if let Err(err) = fb
        .upsert_opt_in(CreateFeedbackOptIn {
            session_id: session.id,
            visit_date: session.visit_date,
            kcstmr: session.kcstmr.clone(),
            masked_name: session.masked_display_name.clone(),
            phone: resolved_phone,
            phone_hash,
            kcstmr_hash,
            consent_version: state.config.feedback.consent_version.clone(),
            consent_at: now,
        })
        .await
    {
        return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
    }

    let _ = state
        .store
        .write_audit_log(
            Some(session.id),
            "feedback_opt_in",
            "patient",
            json!({ "lineBound": line_bound, "hasPhone": has_phone }),
        )
        .await;

    (StatusCode::OK, Json(json!({ "ok": true })))
}

type FeedbackGuardResult<'a> =
    Result<(&'a Arc<dyn FeedbackDataStore>, FeedbackConfig), (StatusCode, Json<Value>)>;

fn check_public_feedback_guard<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
) -> FeedbackGuardResult<'a> {
    let (_, fb_cfg) = state.live_feedback();
    if !fb_cfg.enabled {
        return Err(json_error(StatusCode::NOT_FOUND, "此功能尚未開放"));
    }
    let ip = client_ip(headers);
    let now_ms = (state.now_fn)().timestamp_millis();
    if !state.feedback_limiter.check(&ip, now_ms).allowed {
        return Err(json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "操作過於頻繁，請稍候再試",
        ));
    }
    let fb = state
        .feedback_store
        .as_ref()
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "回饋功能未啟用"))?;
    Ok((fb, fb_cfg))
}

async fn feedback_get_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> impl IntoResponse {
    let (fb, fb_cfg) = match check_public_feedback_guard(&state, &headers) {
        Ok(res) => res,
        Err(err_resp) => return err_resp,
    };
    if token.trim().len() < 16 {
        return json_error(StatusCode::NOT_FOUND, "此回饋連結無效");
    }

    let token_hash = sha256_hex(token.trim());
    let rec = match fb.get_by_token_hash(&token_hash).await {
        Ok(Some(r)) => r,
        Ok(None) => return json_error(StatusCode::NOT_FOUND, "此回饋連結無效或已過期"),
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    };

    let now = (state.now_fn)();
    let expired = rec.status == "expired"
        || (rec.status == "sent" && rec.token_expires_at.is_some_and(|e| e <= now));

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "clinicName": fb_cfg.clinic_name,
            "visitDate": rec.visit_date.format("%Y-%m-%d").to_string(),
            "status": rec.status,
            "alreadyRated": rec.rated_at.is_some(),
            "rating": rec.rating,
            "routedTo": rec.routed_to,
            "expired": expired,
            "optedOut": rec.status == "opted_out",
            "googleReviewUrl": fb_cfg.google_review_url,
        })),
    )
}

async fn feedback_submit_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
    Json(body): Json<FeedbackSubmitRequest>,
) -> impl IntoResponse {
    let (fb, fb_cfg) = match check_public_feedback_guard(&state, &headers) {
        Ok(res) => res,
        Err(err_resp) => return err_resp,
    };
    if !(1..=5).contains(&body.rating) {
        return json_error(StatusCode::BAD_REQUEST, "請選擇 1 到 5 顆星");
    }

    let token_hash = sha256_hex(token.trim());
    let cleaned_comment = if body.rating == 5 {
        None
    } else {
        body.comment
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(1000).collect::<String>())
    };
    let routed_to = if body.rating == 5 {
        "google_cta"
    } else {
        "internal_with_link"
    };
    let now = (state.now_fn)();

    let updated = match fb
        .submit_rating(
            &token_hash,
            body.rating,
            cleaned_comment.as_deref(),
            routed_to,
            now,
        )
        .await
    {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            return match fb.get_by_token_hash(&token_hash).await {
                Ok(Some(existing)) if existing.rated_at.is_some() => {
                    json_error(StatusCode::CONFLICT, "您已完成本次評價，謝謝您！")
                }
                Ok(Some(existing)) if existing.status == "opted_out" => {
                    json_error(StatusCode::BAD_REQUEST, "您已取消接收回饋邀請")
                }
                Ok(Some(_)) => json_error(StatusCode::GONE, "此回饋連結已過期"),
                Ok(None) => json_error(StatusCode::NOT_FOUND, "此回饋連結無效"),
                Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
            };
        }
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    };

    if body.rating <= 4 && state.mailer.has_smtp_credentials() && !fb_cfg.alert_to.is_empty() {
        let alert = FeedbackAlertEmail {
            rating: body.rating,
            comment: cleaned_comment,
            visit_date: updated.visit_date.format("%Y-%m-%d").to_string(),
            masked_name: updated.masked_name.clone(),
            kcstmr: updated.kcstmr.clone(),
            staff_link: format!("{}/?tab=feedback", fb_cfg.staff_base_url),
        };
        if state.sync_summary_in_tests {
            if state
                .mailer
                .send_with_overrides(&fb_cfg.clinic_name, &fb_cfg.alert_to, &alert)
                .await
                .is_ok()
            {
                let _ = fb.mark_email_sent(updated.id, now).await;
            }
        } else {
            let mailer = Arc::clone(&state.mailer);
            let fb_clone = Arc::clone(fb);
            let rec_id = updated.id;
            let clinic_name = fb_cfg.clinic_name.clone();
            let recipients = fb_cfg.alert_to.clone();
            tokio::spawn(async move {
                if mailer
                    .send_with_overrides(&clinic_name, &recipients, &alert)
                    .await
                    .is_ok()
                {
                    let _ = fb_clone.mark_email_sent(rec_id, Utc::now()).await;
                }
            });
        }
    }

    let _ = state
        .store
        .write_audit_log(
            None,
            "feedback_rated",
            "patient",
            json!({ "rating": body.rating, "routedTo": routed_to }),
        )
        .await;

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "rating": body.rating,
            "routedTo": routed_to,
            "googleReviewUrl": fb_cfg.google_review_url,
        })),
    )
}

async fn feedback_google_click_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> impl IntoResponse {
    let (fb, _) = match check_public_feedback_guard(&state, &headers) {
        Ok(res) => res,
        Err(err_resp) => return err_resp,
    };
    let token_hash = sha256_hex(token.trim());
    let now = (state.now_fn)();
    match fb.mark_google_clicked(&token_hash, now).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "此回饋連結無效"),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

async fn feedback_opt_out_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> impl IntoResponse {
    let (fb, _) = match check_public_feedback_guard(&state, &headers) {
        Ok(res) => res,
        Err(err_resp) => return err_resp,
    };
    let token_hash = sha256_hex(token.trim());
    let now = (state.now_fn)();
    match fb.opt_out_by_token_hash(&token_hash, now).await {
        Ok(true) => (StatusCode::OK, Json(json!({ "ok": true }))),
        Ok(false) => json_error(StatusCode::NOT_FOUND, "此回饋連結無效"),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}
