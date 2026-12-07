use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, Request, StatusCode};
use axum::middleware::{self, Next};
use axum::response::IntoResponse;
use axum::routing::{any, get, patch, post};
use axum::{Json, Router};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tower_http::services::{ServeDir, ServeFile};
use uuid::Uuid;

use crate::config::ServerConfig;
use crate::db::{
    FeedbackDataStore, FeedbackListFilter, IntakeDataStore, SettingsStore, StaffDataStore,
};
use crate::feedback::line_gateway::{LineGatewayClient, NoopLineGatewayClient};
use crate::feedback::mailer::{FeedbackAlertEmail, FeedbackMailer, NoopFeedbackMailer};
use std::time::Instant;

use crate::ai::llm_client::LlmClient;
use crate::his::standalone::StandaloneHisAdapter;
use crate::his::HisAdapter;
use crate::roc_date::get_taipei_date_parts;
use crate::security::SlidingWindowRateLimiter;
use crate::settings::{
    merge_editable_json, validate_editable_settings, RuntimeSettings, SecretsPatch,
};
use crate::staff::auth::{
    hash_password, verify_password, verify_trusted_proxy_headers, StaffAuthMode, StaffPrincipal,
    StaffRole, StaffSessionStore, STAFF_SESSION_COOKIE_NAME,
};

pub struct StaffAppState {
    pub config: ServerConfig,
    pub staff_store: Arc<dyn StaffDataStore>,
    pub audit_store: Arc<dyn IntakeDataStore>,
    pub his_adapter: Arc<dyn HisAdapter>,
    pub feedback_store: Option<Arc<dyn FeedbackDataStore>>,
    pub settings_store: Option<Arc<dyn SettingsStore>>,
    pub line_client: Arc<dyn LineGatewayClient>,
    pub mailer: Arc<dyn FeedbackMailer>,
    pub runtime_settings: Arc<RwLock<RuntimeSettings>>,
    pub sms_configured: bool,
    pub llm: Option<Arc<dyn LlmClient>>,
    pub sessions: StaffSessionStore,
    pub login_limiter: SlidingWindowRateLimiter,
    pub line_status_cache: Mutex<HashMap<String, (bool, DateTime<Utc>)>>,
    pub now_fn: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
}

impl StaffAppState {
    pub fn new(
        config: ServerConfig,
        staff_store: Arc<dyn StaffDataStore>,
        audit_store: Arc<dyn IntakeDataStore>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        line_client: Option<Arc<dyn LineGatewayClient>>,
    ) -> Arc<Self> {
        let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&config)));
        Self::with_runtime(
            config,
            staff_store,
            audit_store,
            feedback_store,
            None,
            line_client,
            Arc::new(NoopFeedbackMailer),
            rt,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime(
        config: ServerConfig,
        staff_store: Arc<dyn StaffDataStore>,
        audit_store: Arc<dyn IntakeDataStore>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        settings_store: Option<Arc<dyn SettingsStore>>,
        line_client: Option<Arc<dyn LineGatewayClient>>,
        mailer: Arc<dyn FeedbackMailer>,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
        sms_configured: bool,
    ) -> Arc<Self> {
        Self::with_runtime_and_his(
            config,
            staff_store,
            audit_store,
            Arc::new(StandaloneHisAdapter),
            feedback_store,
            settings_store,
            line_client,
            mailer,
            runtime_settings,
            sms_configured,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime_and_his(
        config: ServerConfig,
        staff_store: Arc<dyn StaffDataStore>,
        audit_store: Arc<dyn IntakeDataStore>,
        his_adapter: Arc<dyn HisAdapter>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        settings_store: Option<Arc<dyn SettingsStore>>,
        line_client: Option<Arc<dyn LineGatewayClient>>,
        mailer: Arc<dyn FeedbackMailer>,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
        sms_configured: bool,
    ) -> Arc<Self> {
        Self::with_runtime_his_and_llm(
            config,
            staff_store,
            audit_store,
            his_adapter,
            feedback_store,
            settings_store,
            line_client,
            mailer,
            runtime_settings,
            sms_configured,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_runtime_his_and_llm(
        config: ServerConfig,
        staff_store: Arc<dyn StaffDataStore>,
        audit_store: Arc<dyn IntakeDataStore>,
        his_adapter: Arc<dyn HisAdapter>,
        feedback_store: Option<Arc<dyn FeedbackDataStore>>,
        settings_store: Option<Arc<dyn SettingsStore>>,
        line_client: Option<Arc<dyn LineGatewayClient>>,
        mailer: Arc<dyn FeedbackMailer>,
        runtime_settings: Arc<RwLock<RuntimeSettings>>,
        sms_configured: bool,
        llm: Option<Arc<dyn LlmClient>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            config,
            staff_store,
            audit_store,
            his_adapter,
            feedback_store,
            settings_store,
            line_client: line_client.unwrap_or_else(|| Arc::new(NoopLineGatewayClient)),
            mailer,
            runtime_settings,
            sms_configured,
            llm,
            sessions: StaffSessionStore::default(),
            login_limiter: SlidingWindowRateLimiter::new(10, 10 * 60 * 1000),
            line_status_cache: Mutex::new(HashMap::new()),
            now_fn: Arc::new(Utc::now),
        })
    }
}

async fn reject_cloudflare_proxy(req: Request<Body>, next: Next) -> impl IntoResponse {
    let headers = req.headers();
    if headers.contains_key("cf-connecting-ip") || headers.contains_key("cf-ray") {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "此管理介面僅限診所內網存取" })),
        )
            .into_response();
    }
    next.run(req).await
}

pub fn build_staff_router(state: Arc<StaffAppState>, staff_web_dist_dir: Option<&Path>) -> Router {
    let api = Router::new()
        .route("/health", get(staff_health_handler))
        .route("/api/staff/login", post(staff_login_handler))
        .route("/api/staff/logout", post(staff_logout_handler))
        .route("/api/staff/me", get(staff_me_handler))
        .route("/api/staff/board", get(staff_board_handler))
        .route("/api/staff/metrics", get(staff_metrics_handler))
        .route("/api/staff/sessions/:id", get(staff_session_detail_handler))
        .route(
            "/api/staff/sessions/:id/copied",
            post(staff_session_copied_handler),
        )
        .route(
            "/api/staff/sessions/:id/mark-finished",
            post(staff_session_mark_finished_handler),
        )
        .route("/api/staff/qr.svg", get(staff_qr_svg_handler))
        .route("/api/staff/feedback", get(staff_feedback_list_handler))
        .route(
            "/api/staff/feedback/:id",
            patch(staff_feedback_patch_handler),
        )
        .route(
            "/api/staff/settings",
            get(staff_get_settings_handler).put(staff_put_settings_handler),
        )
        .route(
            "/api/staff/settings/password",
            post(staff_change_password_handler),
        )
        .route(
            "/api/staff/settings/test-email",
            post(staff_test_email_handler),
        )
        .route(
            "/api/staff/settings/test-line",
            post(staff_test_line_handler),
        )
        .route("/api/staff/settings/test-his", post(staff_test_his_handler))
        .route("/api/staff/settings/test-ai", post(staff_test_ai_handler))
        .route(
            "/api/*rest",
            any(|| async { json_error(StatusCode::NOT_FOUND, "Not Found") }),
        )
        .with_state(state);

    let router = if let Some(dir) = staff_web_dist_dir {
        if dir != Path::new("embedded") && dir.exists() {
            let fallback = if dir.join("staff.html").exists() {
                dir.join("staff.html")
            } else {
                dir.join("index.html")
            };
            api.fallback_service(ServeDir::new(dir).fallback(ServeFile::new(fallback)))
        } else {
            crate::embedded_web::attach_embedded_staff_assets(api)
        }
    } else {
        api
    };

    router.layer(middleware::from_fn(reject_cloudflare_proxy))
}

fn json_error(status: StatusCode, msg: impl Into<String>) -> (StatusCode, Json<Value>) {
    (status, Json(json!({ "ok": false, "error": msg.into() })))
}

fn build_staff_cookie(token: String, secure: bool) -> Cookie<'static> {
    let mut cookie = Cookie::new(STAFF_SESSION_COOKIE_NAME, token);
    cookie.set_http_only(true);
    cookie.set_secure(secure);
    cookie.set_same_site(SameSite::Lax);
    cookie.set_path("/");
    cookie.set_max_age(time::Duration::hours(8));
    cookie
}

fn staff_audit_meta(principal: &StaffPrincipal, mut extra: Value) -> Value {
    if let Some(obj) = extra.as_object_mut() {
        obj.insert("role".into(), json!(principal.role.as_str()));
        obj.insert("authMode".into(), json!(principal.auth_mode.as_str()));
        if let Some(ref actor) = principal.actor_id {
            obj.insert("actorId".into(), json!(actor));
        }
    }
    extra
}

fn require_staff_session(
    state: &StaffAppState,
    headers: &HeaderMap,
    jar: &CookieJar,
) -> Result<StaffPrincipal, (StatusCode, Json<Value>)> {
    let now = (state.now_fn)();
    if !state.config.staff.trusted_proxy_secret.is_empty() {
        match verify_trusted_proxy_headers(headers, &state.config.staff.trusted_proxy_secret, now) {
            Ok(Some(principal)) => return Ok(principal),
            Err(msg) => return Err(json_error(StatusCode::UNAUTHORIZED, msg)),
            Ok(None) => {}
        }
    }
    if state.config.staff.trusted_proxy_only {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "請經由診所中樞登入後使用",
        ));
    }
    let raw = jar
        .get(STAFF_SESSION_COOKIE_NAME)
        .map(|c| c.value())
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, "請先登入櫃台管理系統"))?;
    let sess = state
        .sessions
        .get(raw, now)
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, "登入階段已逾時，請重新登入"))?;
    Ok(StaffPrincipal {
        role: sess.role,
        actor_id: None,
        auth_mode: StaffAuthMode::Cookie,
    })
}

fn require_admin_session(
    state: &StaffAppState,
    headers: &HeaderMap,
    jar: &CookieJar,
) -> Result<StaffPrincipal, (StatusCode, Json<Value>)> {
    let principal = require_staff_session(state, headers, jar)?;
    if principal.role != StaffRole::Admin {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "此功能僅限管理者／醫師權限",
        ));
    }
    Ok(principal)
}

async fn staff_health_handler(State(state): State<Arc<StaffAppState>>) -> impl IntoResponse {
    let db_ok = state.audit_store.check_health().await;
    let status = if db_ok {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        status,
        Json(json!({
            "ok": db_ok,
            "service": "clinic-intake-staff-lan",
            "hisMode": state.his_adapter.mode().as_str(),
        })),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StaffLoginRequest {
    role: String,
    password: String,
}

async fn staff_login_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<StaffLoginRequest>,
) -> impl IntoResponse {
    if state.config.staff.trusted_proxy_only {
        return (
            StatusCode::FORBIDDEN,
            HeaderMap::new(),
            jar,
            Json(json!({ "ok": false, "error": "目前由診所中樞統一管理登入與帳號" })),
        );
    }
    let now = (state.now_fn)();
    let ip = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(',').next())
        .map(str::trim)
        .unwrap_or("lan")
        .to_string();

    let limit = state.login_limiter.check(&ip, now.timestamp_millis());
    if !limit.allowed {
        let mut resp_headers = HeaderMap::new();
        if let Ok(val) = HeaderValue::from_str(&limit.retry_after_seconds.to_string()) {
            resp_headers.insert("retry-after", val);
        }
        return (
            StatusCode::TOO_MANY_REQUESTS,
            resp_headers,
            jar,
            Json(json!({ "ok": false, "error": "登入嘗試過於頻繁，請稍候再試" })),
        );
    }

    let Some(role) = StaffRole::parse(&body.role) else {
        return (
            StatusCode::BAD_REQUEST,
            HeaderMap::new(),
            jar,
            Json(json!({ "ok": false, "error": "請選擇有效角色（frontdesk 或 admin）" })),
        );
    };

    let (expected_hash, feedback_enabled, clinic_name, public_base_url) = {
        let rt = state
            .runtime_settings
            .read()
            .expect("runtime settings lock");
        (
            rt.effective_password_hash(role, &state.config.staff)
                .to_string(),
            rt.editable.feedback_enabled,
            rt.editable.clinic_name.clone(),
            rt.effective_feedback_config(&state.config.feedback)
                .public_base_url,
        )
    };
    if expected_hash.trim().is_empty() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            HeaderMap::new(),
            jar,
            Json(json!({ "ok": false, "error": "尚未設定此角色的登入密碼" })),
        );
    }

    if !verify_password(&body.password, &expected_hash) {
        let _ = state
            .audit_store
            .write_audit_log(
                None,
                "staff_login_failed",
                "staff",
                json!({ "role": role.as_str() }),
            )
            .await;
        return (
            StatusCode::UNAUTHORIZED,
            HeaderMap::new(),
            jar,
            Json(json!({ "ok": false, "error": "密碼錯誤" })),
        );
    }

    let token = state.sessions.create(role, now);
    let _ = state
        .audit_store
        .write_audit_log(
            None,
            "staff_login",
            "staff",
            json!({ "role": role.as_str() }),
        )
        .await;

    let jar = jar.add(build_staff_cookie(token, state.config.staff.cookie_secure));
    (
        StatusCode::OK,
        HeaderMap::new(),
        jar,
        Json(json!({
            "ok": true,
            "role": role.as_str(),
            "feedbackEnabled": feedback_enabled,
            "publicBaseUrl": public_base_url,
            "clinicName": clinic_name,
            "hisMode": state.his_adapter.mode().as_str(),
        })),
    )
}

async fn staff_logout_handler(
    State(state): State<Arc<StaffAppState>>,
    jar: CookieJar,
) -> impl IntoResponse {
    if state.config.staff.trusted_proxy_only {
        return (
            StatusCode::FORBIDDEN,
            jar,
            Json(json!({ "ok": false, "error": "目前由診所中樞統一管理登入與帳號" })),
        );
    }
    if let Some(cookie) = jar.get(STAFF_SESSION_COOKIE_NAME) {
        state.sessions.remove(cookie.value());
    }
    let mut removal = Cookie::from(STAFF_SESSION_COOKIE_NAME);
    removal.set_path("/");
    (
        StatusCode::OK,
        jar.remove(removal),
        Json(json!({ "ok": true })),
    )
}

async fn staff_me_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    let principal = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let (feedback_enabled, clinic_name, public_base_url) = {
        let rt = state
            .runtime_settings
            .read()
            .expect("runtime settings lock");
        (
            rt.editable.feedback_enabled,
            rt.editable.clinic_name.clone(),
            rt.effective_feedback_config(&state.config.feedback)
                .public_base_url,
        )
    };
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "role": principal.role.as_str(),
            "authMode": principal.auth_mode.as_str(),
            "actorId": principal.actor_id,
            "feedbackEnabled": feedback_enabled,
            "publicBaseUrl": public_base_url,
            "clinicName": clinic_name,
            "hisMode": state.his_adapter.mode().as_str(),
        })),
    )
}

#[derive(Debug, Deserialize)]
struct BoardQuery {
    date: Option<String>,
}

async fn staff_board_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<BoardQuery>,
) -> impl IntoResponse {
    let _sess = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let now = (state.now_fn)();
    let today = get_taipei_date_parts(now).naive_date;
    let visit_date = match query
        .date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "日期格式需為 YYYY-MM-DD"),
        },
        None => today,
    };

    let mut board = match state.staff_store.list_board(visit_date).await {
        Ok(b) => b,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    };

    if state.line_client.is_configured() && !board.patients.is_empty() {
        let mut to_fetch = Vec::new();
        {
            let mut cache = state.line_status_cache.lock().expect("line cache mutex");
            cache.retain(|_, (_, exp)| *exp > now);
            for p in &mut board.patients {
                if let Some((bound, _)) = cache.get(&p.kcstmr) {
                    p.line_bound = Some(*bound);
                } else {
                    to_fetch.push(p.kcstmr.clone());
                }
            }
        }
        to_fetch.sort();
        to_fetch.dedup();
        if !to_fetch.is_empty() {
            if let Ok(fresh) = state.line_client.check_line_status(&to_fetch).await {
                let exp = now + Duration::minutes(5);
                let mut cache = state.line_status_cache.lock().expect("line cache mutex");
                for (mrn, bound) in &fresh {
                    cache.insert(mrn.clone(), (*bound, exp));
                }
                for p in &mut board.patients {
                    if let Some(b) = fresh.get(&p.kcstmr) {
                        p.line_bound = Some(*b);
                    }
                }
            }
        }
    }

    let total_registered = board.patients.len();
    let filled_count = board
        .patients
        .iter()
        .filter(|p| p.intake_status.is_some())
        .count();
    let waiting_unfilled_count = board
        .patients
        .iter()
        .filter(|p| p.visit_status == "waiting" && p.intake_status.is_none())
        .count();
    let red_flag_count = board
        .patients
        .iter()
        .filter(|p| !p.red_flags.is_empty())
        .count()
        + board
            .unmatched_sessions
            .iter()
            .filter(|u| !u.red_flags.is_empty())
            .count();

    let his_mode = if board.his_mode.is_empty() {
        state.his_adapter.mode().as_str().to_string()
    } else {
        board.his_mode.clone()
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "visitDate": board.visit_date,
            "hisMode": his_mode,
            "stats": {
                "totalRegistered": total_registered,
                "filledCount": filled_count,
                "waitingUnfilledCount": waiting_unfilled_count,
                "redFlagCount": red_flag_count,
                "unmatchedCount": board.unmatched_sessions.len(),
            },
            "patients": board.patients,
            "unmatchedSessions": board.unmatched_sessions,
        })),
    )
}

#[derive(Debug, Deserialize)]
struct MetricsQuery {
    from: Option<String>,
    to: Option<String>,
}

async fn staff_metrics_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<MetricsQuery>,
) -> impl IntoResponse {
    let _sess = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let today = get_taipei_date_parts((state.now_fn)()).naive_date;
    let to_date = match query.to.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => match NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "to 日期格式需為 YYYY-MM-DD"),
        },
        None => today,
    };
    let from_date = match query
        .from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
            Ok(d) => d,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "from 日期格式需為 YYYY-MM-DD"),
        },
        None => to_date - Duration::days(6),
    };
    if from_date > to_date {
        return json_error(StatusCode::BAD_REQUEST, "起始日期不可晚於結束日期");
    }

    match state.staff_store.compute_metrics(from_date, to_date).await {
        Ok(metrics) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "metrics": metrics })),
        ),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

#[derive(Debug, Deserialize)]
struct FeedbackListQuery {
    status: Option<String>,
    rating: Option<i16>,
    from: Option<String>,
    to: Option<String>,
}

async fn staff_feedback_list_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<FeedbackListQuery>,
) -> impl IntoResponse {
    let _sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let Some(ref fb) = state.feedback_store else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "回饋模組未啟用");
    };

    let from_date = query
        .from
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
    let to_date = query
        .to
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());

    let filter = FeedbackListFilter {
        status: query.status,
        rating: query.rating,
        from_date,
        to_date,
    };

    let result = match fb.list_feedback_for_staff(&filter).await {
        Ok(r) => r,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    };
    let line_quota = if state.line_client.is_configured() {
        state.line_client.get_quota().await.ok().flatten()
    } else {
        None
    };

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "stats": result.stats,
            "items": result.items,
            "lineQuota": line_quota,
        })),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FeedbackPatchRequest {
    handle_status: String,
    handle_note: Option<String>,
}

async fn staff_feedback_patch_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    AxumPath(id): AxumPath<Uuid>,
    Json(body): Json<FeedbackPatchRequest>,
) -> impl IntoResponse {
    let sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let Some(ref fb) = state.feedback_store else {
        return json_error(StatusCode::SERVICE_UNAVAILABLE, "回饋模組未啟用");
    };

    let status = body.handle_status.trim();
    if !matches!(status, "open" | "in_progress" | "resolved") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "handleStatus 需為 open、in_progress 或 resolved",
        );
    }
    let note = body
        .handle_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(500).collect::<String>());
    let now = (state.now_fn)();

    match fb
        .update_feedback_handling(id, status, note.as_deref(), now)
        .await
    {
        Ok(Some(item)) => {
            let _ = state
                .audit_store
                .write_audit_log(
                    None,
                    "staff_feedback_updated",
                    "staff",
                    staff_audit_meta(
                        &sess,
                        json!({ "feedbackId": id.to_string(), "handleStatus": status }),
                    ),
                )
                .await;
            (StatusCode::OK, Json(json!({ "ok": true, "item": item })))
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "找不到此回饋紀錄"),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

async fn staff_get_settings_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    let _sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let (
        editable,
        secret_sources,
        ai_cfg,
        ddx_auto_enabled,
        sms_configured,
        using_custom_fd,
        using_custom_adm,
    ) = {
        let rt = state
            .runtime_settings
            .read()
            .expect("runtime settings lock");
        (
            rt.editable.clone(),
            rt.secret_status_summary(&state.config),
            rt.effective_ai_config(&state.config.ai),
            rt.effective_ddx_auto_enabled(),
            rt.is_sms_configured(&state.config.feedback),
            rt.frontdesk_password_hash_override.is_some(),
            rt.admin_password_hash_override.is_some(),
        )
    };

    let ai_configured = !ai_cfg.api_key.trim().is_empty()
        && !ai_cfg.base_url.trim().is_empty()
        && !ai_cfg.model.trim().is_empty();

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "settings": editable,
            "secretSources": secret_sources,
            "status": {
                "hisMode": state.his_adapter.mode().as_str(),
                "hisBridgeConfigured": !state.config.his.bridge_base_url.is_empty(),
                "aiConfigured": ai_configured,
                "aiModel": ai_cfg.model,
                "aiSummaryModel": ai_cfg.summary_model,
                "ddxAutoEnabled": ddx_auto_enabled,
                "lineGatewayConfigured": state.line_client.is_configured(),
                "smtpConfigured": state.mailer.has_smtp_credentials(),
                "smsConfigured": sms_configured,
                "smsProvider": editable.sms_provider,
                "usingCustomFrontdeskPassword": using_custom_fd,
                "usingCustomAdminPassword": using_custom_adm,
            }
        })),
    )
}

async fn staff_put_settings_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<Value>,
) -> impl IntoResponse {
    let sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    if !body.is_object() {
        return json_error(StatusCode::BAD_REQUEST, "設定格式必須為 JSON 物件");
    }

    let current_editable = {
        let rt = state
            .runtime_settings
            .read()
            .expect("runtime settings lock");
        rt.editable.clone()
    };

    let merged = match merge_editable_json(&current_editable, &body) {
        Ok(v) => v,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err),
    };
    let validated = match validate_editable_settings(&merged) {
        Ok(v) => v,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err),
    };

    let secrets_patch: Option<SecretsPatch> = match body.get("secrets") {
        None | Some(Value::Null) => None,
        Some(raw) => match serde_json::from_value::<SecretsPatch>(raw.clone()) {
            Ok(p) => Some(p),
            Err(err) => {
                return json_error(StatusCode::BAD_REQUEST, format!("密鑰更新格式錯誤：{err}"))
            }
        },
    };

    let prepared_secrets = if let Some(ref patch) = secrets_patch {
        let rt = state
            .runtime_settings
            .read()
            .expect("runtime settings lock");
        match rt.prepare_secrets_patch(patch, &state.config.hash_secret) {
            Ok(res) => Some(res),
            Err(err) => return json_error(StatusCode::BAD_REQUEST, err),
        }
    } else {
        None
    };

    if let Some(ref store) = state.settings_store {
        let val = serde_json::to_value(&validated).unwrap_or(Value::Null);
        if let Err(err) = store.save_setting("editable", &val).await {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
        if let Some((_, ref writes)) = prepared_secrets {
            for (db_key, secret_val) in writes {
                if let Err(err) = store.save_setting(db_key, secret_val).await {
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
                }
            }
        }
    }

    let (secret_sources, changed_secret_keys) = {
        let mut rt = state
            .runtime_settings
            .write()
            .expect("runtime settings lock");
        rt.editable = validated.clone();
        let keys: Vec<&'static str> = if let Some((next_secrets, writes)) = prepared_secrets {
            rt.secrets = next_secrets;
            writes.iter().map(|(k, _)| *k).collect()
        } else {
            Vec::new()
        };
        (rt.secret_status_summary(&state.config), keys)
    };

    let _ = state
        .audit_store
        .write_audit_log(
            None,
            "staff_settings_updated",
            "staff",
            staff_audit_meta(
                &sess,
                json!({
                    "feedbackEnabled": validated.feedback_enabled,
                    "ddxAutoEnabled": validated.ddx_auto_enabled,
                    "aiProvider": validated.ai_provider,
                    "smsProvider": validated.sms_provider,
                    "secretsUpdated": changed_secret_keys,
                }),
            ),
        )
        .await;

    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "settings": validated,
            "secretSources": secret_sources,
        })),
    )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangePasswordRequest {
    role: String,
    new_password: String,
}

async fn staff_change_password_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    Json(body): Json<ChangePasswordRequest>,
) -> impl IntoResponse {
    if state.config.staff.trusted_proxy_only {
        return json_error(StatusCode::FORBIDDEN, "目前由診所中樞統一管理登入與帳號");
    }
    let sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let Some(target_role) = StaffRole::parse(&body.role) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "請選擇有效角色（frontdesk 或 admin）",
        );
    };

    let hashed = match hash_password(&body.new_password) {
        Ok(h) => h,
        Err(err) => return json_error(StatusCode::BAD_REQUEST, err),
    };

    let key = match target_role {
        StaffRole::Frontdesk => "frontdesk_password_hash",
        StaffRole::Admin => "admin_password_hash",
    };

    if let Some(ref store) = state.settings_store {
        if let Err(err) = store
            .save_setting(key, &Value::String(hashed.clone()))
            .await
        {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, err);
        }
    }

    {
        let mut rt = state
            .runtime_settings
            .write()
            .expect("runtime settings lock");
        match target_role {
            StaffRole::Frontdesk => rt.frontdesk_password_hash_override = Some(hashed),
            StaffRole::Admin => rt.admin_password_hash_override = Some(hashed),
        }
    }

    let _ = state
        .audit_store
        .write_audit_log(
            None,
            "staff_password_changed",
            "staff",
            json!({ "byRole": sess.role.as_str(), "targetRole": target_role.as_str() }),
        )
        .await;

    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn staff_test_email_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    let _sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let fb_cfg = state
        .runtime_settings
        .read()
        .expect("runtime settings lock")
        .effective_feedback_config(&state.config.feedback);

    let alert = FeedbackAlertEmail {
        rating: 3,
        comment: Some(
            "（此為內網管理後台發送的測試通知信，代表 Gmail SMTP 與通知信箱正常）".into(),
        ),
        visit_date: get_taipei_date_parts((state.now_fn)()).iso_date,
        masked_name: Some("測○員".into()),
        kcstmr: Some("0000000".into()),
        staff_link: format!("{}/?tab=feedback", fb_cfg.staff_base_url),
    };

    match state
        .mailer
        .send_with_overrides(&fb_cfg.clinic_name, &fb_cfg.alert_to, &alert)
        .await
    {
        Ok(()) => (
            StatusCode::OK,
            Json(json!({ "ok": true, "sentTo": fb_cfg.alert_to })),
        ),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err),
    }
}

async fn staff_test_line_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    let _sess = match require_admin_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    if !state.line_client.is_configured() {
        return json_error(StatusCode::BAD_REQUEST, "尚未設定 LINE_GATEWAY_API_KEY");
    }

    match state.line_client.get_quota().await {
        Ok(quota) => (StatusCode::OK, Json(json!({ "ok": true, "quota": quota }))),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err),
    }
}

async fn staff_test_his_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    if let Err(err) = require_admin_session(&state, &headers, &jar) {
        return err;
    }
    let check = state.his_adapter.check_connection().await;
    (StatusCode::OK, Json(serde_json::to_value(check).unwrap()))
}

async fn staff_test_ai_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    if let Err(err) = require_admin_session(&state, &headers, &jar) {
        return err;
    }
    let Some(ref llm) = state.llm else {
        return json_error(StatusCode::BAD_REQUEST, "AI 測試尚未在目前設定啟用");
    };
    if !llm.is_configured() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "尚未設定 AI Base URL、API Key 或模型名稱",
        );
    }

    let timeout_ms = state
        .runtime_settings
        .read()
        .expect("runtime settings lock")
        .effective_ai_config(&state.config.ai)
        .step2_timeout_ms
        .max(5_000);
    let started = Instant::now();
    match llm
        .call_json(
            "Respond strictly with JSON object {\"ok\":true}.",
            "Healthcheck ping",
            timeout_ms,
            0.0,
        )
        .await
    {
        Ok(out) => (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "model": out.model,
                "latencyMs": started.elapsed().as_millis() as u64,
            })),
        ),
        Err(err) => json_error(StatusCode::BAD_GATEWAY, err),
    }
}

async fn staff_session_detail_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    AxumPath(id): AxumPath<Uuid>,
) -> impl IntoResponse {
    let sess = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    match state.staff_store.get_session_detail(id).await {
        Ok(Some(mut detail)) => {
            let now = (state.now_fn)();
            if detail.doctor_viewed_at.is_none() {
                let _ = state.staff_store.mark_session_viewed(id, now).await;
                detail.doctor_viewed_at = Some(now);
            }
            let _ = state
                .audit_store
                .write_audit_log(
                    Some(id),
                    "staff_viewed_summary",
                    "staff",
                    staff_audit_meta(&sess, json!({})),
                )
                .await;
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "detail": detail })),
            )
        }
        Ok(None) => json_error(StatusCode::NOT_FOUND, "找不到此問卷或問卷已過期"),
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

async fn staff_session_copied_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    AxumPath(id): AxumPath<Uuid>,
) -> impl IntoResponse {
    let sess = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let _ = state
        .audit_store
        .write_audit_log(
            Some(id),
            "doctor_copied_subjective",
            "staff",
            staff_audit_meta(&sess, json!({ "source": "staff_board" })),
        )
        .await;
    (StatusCode::OK, Json(json!({ "ok": true })))
}

async fn staff_session_mark_finished_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
    AxumPath(id): AxumPath<Uuid>,
) -> impl IntoResponse {
    let sess = match require_staff_session(&state, &headers, &jar) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let Some(ref fb_store) = state.feedback_store else {
        return json_error(StatusCode::BAD_REQUEST, "回饋模組未啟用");
    };

    let fb_cfg = state
        .runtime_settings
        .read()
        .expect("runtime settings lock")
        .effective_feedback_config(&state.config.feedback);

    if !fb_cfg.enabled {
        return json_error(StatusCode::BAD_REQUEST, "目前尚未開啟看診後回饋功能");
    }

    let now = (state.now_fn)();
    match fb_store
        .schedule_manual_finish(
            id,
            fb_cfg.delay_minutes,
            fb_cfg.send_window_start,
            fb_cfg.send_window_end,
            now,
        )
        .await
    {
        Ok(scheduled) => {
            if scheduled {
                let _ = state
                    .audit_store
                    .write_audit_log(
                        Some(id),
                        "staff_marked_visit_finished",
                        "staff",
                        staff_audit_meta(&sess, json!({})),
                    )
                    .await;
            }
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "scheduled": scheduled })),
            )
        }
        Err(err) => json_error(StatusCode::INTERNAL_SERVER_ERROR, err),
    }
}

async fn staff_qr_svg_handler(
    State(state): State<Arc<StaffAppState>>,
    headers: HeaderMap,
    jar: CookieJar,
) -> impl IntoResponse {
    if let Err(err) = require_staff_session(&state, &headers, &jar) {
        return err.into_response();
    }

    let url = state
        .runtime_settings
        .read()
        .expect("runtime settings lock")
        .effective_feedback_config(&state.config.feedback)
        .public_base_url;
    let url = url.trim();
    let code = match qrcode::QrCode::new(url.as_bytes()) {
        Ok(c) => c,
        Err(err) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("QR 產生失敗：{err}"),
            )
            .into_response();
        }
    };

    let svg = code
        .render::<qrcode::render::svg::Color<'_>>()
        .min_dimensions(260, 260)
        .dark_color(qrcode::render::svg::Color("#111827"))
        .light_color(qrcode::render::svg::Color("#ffffff"))
        .build();

    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "image/svg+xml; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        svg,
    )
        .into_response()
}
