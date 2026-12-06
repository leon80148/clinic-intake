use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query};
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::routing::get;
use axum::{Json, Router};
use chrono::{DateTime, NaiveDate, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

use clinic_intake::ai::llm_client::{LlmClient, LlmJsonOutput};
use clinic_intake::cli_init::{render_env_file, InitOptions};
use clinic_intake::config::ServerConfig;
use clinic_intake::db::{
    format_copyable_subjective_text, CreateFeedbackOptIn, CreateSessionInput, FeedbackDataStore,
    FeedbackJob, FeedbackListFilter, FeedbackListResult, FeedbackRequestRow, FeedbackSummaryStats,
    IdentityPatch, IntakeDataStore, IntakeMetrics, PublicFeedbackRecord, RegisteredPatientMatch,
    StaffBoardData, StaffDataStore, StaffSessionDetail, StoredIntakeSession, UnmatchedBoardSession,
};
use clinic_intake::feedback::compute_send_after;
use clinic_intake::his::http_bridge::HttpHisAdapter;
use clinic_intake::his::standalone::StandaloneHisAdapter;
use clinic_intake::his::{HisAdapter, HisMode};
use clinic_intake::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use clinic_intake::routes::{build_router, AppState};
use clinic_intake::settings::RuntimeSettings;
use clinic_intake::staff::auth::hash_password;
use clinic_intake::staff::routes::{build_staff_router, StaffAppState};
use clinic_intake::types::{
    IntakeIdentifyMethod, IntakeMatchMode, IntakeObjectiveSummary, IntakeRedFlag,
    IntakeSessionStatus, IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question,
    IntakeStep2Source,
};

struct NoopLlm;

#[async_trait]
impl LlmClient for NoopLlm {
    fn is_configured(&self) -> bool {
        false
    }
    async fn call_json(
        &self,
        _system_prompt: &str,
        _user_prompt: &str,
        _timeout_ms: u64,
        _temperature: f32,
    ) -> Result<LlmJsonOutput, String> {
        Err("noop".into())
    }
}

#[derive(Default)]
struct StandaloneMockStore {
    sessions: Mutex<HashMap<Uuid, StoredIntakeSession>>,
    feedback_scheduled: Mutex<HashSet<Uuid>>,
    audits: Mutex<Vec<(Option<Uuid>, String)>>,
}

#[async_trait]
impl IntakeDataStore for StandaloneMockStore {
    fn his_mode(&self) -> HisMode {
        HisMode::Standalone
    }

    async fn check_health(&self) -> bool {
        true
    }

    async fn find_today_registered_matches(
        &self,
        _today_roc: &str,
        _birth_roc: &str,
        _method: &IntakeIdentifyMethod,
        _normalized_identifier: &str,
        _include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        panic!("Standalone mode must not invoke HIS registration lookup!");
    }

    async fn get_patient_history(
        &self,
        _kcstmr: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        Ok(None)
    }

    async fn get_patient_name(&self, _kcstmr: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn get_recent_visits(
        &self,
        _kcstmr: &str,
        _before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        Ok(Vec::new())
    }

    async fn create_session(
        &self,
        input: CreateSessionInput,
    ) -> Result<StoredIntakeSession, String> {
        let id = Uuid::new_v4();
        let now = Utc::now();
        let s = StoredIntakeSession {
            id,
            visit_date: input.visit_date,
            session_token_hash: input.session_token_hash,
            kcstmr: input.kcstmr,
            match_mode: input.match_mode,
            identify_method: input.identify_method,
            birth_date_hash: input.birth_date_hash,
            id_last4_hash: input.id_last4_hash,
            name_hash: input.name_hash,
            masked_display_name: input.masked_display_name,
            confirmed_identity: input.confirmed_identity,
            consent_version: input.consent_version,
            consent_at: now,
            status: IntakeSessionStatus::Created,
            step1: None,
            step2_source: None,
            step2_questions: Vec::new(),
            step2_answers: Vec::new(),
            red_flags: Vec::new(),
            summary: None,
            summary_model: None,
            summary_prompt_ver: None,
            summary_error: None,
            created_at: now,
            updated_at: now,
        };
        self.sessions.lock().unwrap().insert(id, s.clone());
        Ok(s)
    }

    async fn get_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<StoredIntakeSession>, String> {
        Ok(self
            .sessions
            .lock()
            .unwrap()
            .values()
            .find(|s| s.session_token_hash == token_hash)
            .cloned())
    }

    async fn update_identity(
        &self,
        session_id: Uuid,
        patch: IdentityPatch,
    ) -> Result<Option<StoredIntakeSession>, String> {
        let mut map = self.sessions.lock().unwrap();
        let Some(s) = map.get_mut(&session_id) else {
            return Ok(None);
        };
        if let Some(m) = patch.masked_display_name {
            s.masked_display_name = m;
        }
        s.confirmed_identity = patch.confirmed_identity;
        Ok(Some(s.clone()))
    }

    async fn save_step1_and_questions(
        &self,
        session_id: Uuid,
        step1: &IntakeStep1Data,
        red_flags: &[IntakeRedFlag],
        step2_source: &IntakeStep2Source,
        step2_questions: &[IntakeStep2Question],
        status: &IntakeSessionStatus,
    ) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get_mut(&session_id) {
            s.step1 = Some(step1.clone());
            s.red_flags = red_flags.to_vec();
            s.step2_source = Some(step2_source.clone());
            s.step2_questions = step2_questions.to_vec();
            s.status = status.clone();
        }
        Ok(())
    }

    async fn save_step2_answers(
        &self,
        session_id: Uuid,
        step2_answers: &[IntakeStep2Answer],
        step2_source: Option<&IntakeStep2Source>,
        red_flags: &[IntakeRedFlag],
        status: &IntakeSessionStatus,
    ) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get_mut(&session_id) {
            s.step2_answers = step2_answers.to_vec();
            if let Some(src) = step2_source {
                s.step2_source = Some(src.clone());
            }
            s.red_flags = red_flags.to_vec();
            s.status = status.clone();
        }
        Ok(())
    }

    async fn save_summary(
        &self,
        session_id: Uuid,
        status: &IntakeSessionStatus,
        summary: Option<&IntakeObjectiveSummary>,
        _model: Option<&str>,
        _prompt_ver: Option<&str>,
        _error: Option<&str>,
    ) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get_mut(&session_id) {
            s.status = status.clone();
            s.summary = summary.cloned();
        }
        Ok(())
    }

    async fn write_audit_log(
        &self,
        session_id: Option<Uuid>,
        event_type: &str,
        _actor_type: &str,
        _meta: Value,
    ) -> Result<(), String> {
        self.audits
            .lock()
            .unwrap()
            .push((session_id, event_type.to_string()));
        Ok(())
    }

    async fn list_today_unmatched_sessions(
        &self,
        _visit_date: NaiveDate,
    ) -> Result<Vec<StoredIntakeSession>, String> {
        Ok(Vec::new())
    }

    async fn list_today_registered_patients(
        &self,
        _today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        Ok(Vec::new())
    }

    async fn claim_unmatched_session(
        &self,
        _session_id: Uuid,
        _kcstmr: &str,
        _masked_display_name: &str,
    ) -> Result<bool, String> {
        Ok(false)
    }

    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        Ok(0)
    }
}

#[async_trait]
impl StaffDataStore for StandaloneMockStore {
    async fn list_board(&self, visit_date: NaiveDate) -> Result<StaffBoardData, String> {
        let map = self.sessions.lock().unwrap();
        let unmatched_sessions = map
            .values()
            .map(|s| UnmatchedBoardSession {
                session_id: s.id.to_string(),
                masked_name: s
                    .masked_display_name
                    .clone()
                    .unwrap_or_else(|| "未填姓名".into()),
                status: s.status.clone(),
                red_flags: s.red_flags.clone(),
                chief_complaint_preview: s
                    .step1
                    .as_ref()
                    .and_then(|st| st.symptoms.first().cloned()),
                has_summary: s.summary.is_some(),
                doctor_viewed: false,
                feedback_status: Some("waiting_visit".into()),
                updated_at: s.updated_at,
            })
            .collect();

        Ok(StaffBoardData {
            visit_date: visit_date.format("%Y-%m-%d").to_string(),
            his_mode: "standalone".into(),
            patients: Vec::new(),
            unmatched_sessions,
        })
    }

    async fn compute_metrics(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
    ) -> Result<IntakeMetrics, String> {
        Ok(IntakeMetrics {
            from_date: from_date.format("%Y-%m-%d").to_string(),
            to_date: to_date.format("%Y-%m-%d").to_string(),
            ..Default::default()
        })
    }

    async fn get_session_detail(
        &self,
        session_id: Uuid,
    ) -> Result<Option<StaffSessionDetail>, String> {
        let map = self.sessions.lock().unwrap();
        let Some(s) = map.get(&session_id) else {
            return Ok(None);
        };
        let copyable_text =
            format_copyable_subjective_text(s.step1.as_ref(), s.summary.as_ref(), &s.red_flags);
        Ok(Some(StaffSessionDetail {
            session_id: s.id.to_string(),
            visit_date: s.visit_date.format("%Y-%m-%d").to_string(),
            kcstmr: s.kcstmr.clone(),
            match_mode: IntakeMatchMode::UnmatchedFallback,
            masked_name: s
                .masked_display_name
                .clone()
                .unwrap_or_else(|| "未填姓名".into()),
            status: s.status.clone(),
            red_flags: s.red_flags.clone(),
            step1: s.step1.clone(),
            step2_source: s.step2_source.clone(),
            step2_questions: s.step2_questions.clone(),
            step2_answers: s.step2_answers.clone(),
            summary: s.summary.clone(),
            copyable_text,
            doctor_viewed_at: None,
            feedback_status: Some("waiting_visit".into()),
            created_at: s.created_at,
            updated_at: s.updated_at,
        }))
    }

    async fn mark_session_viewed(
        &self,
        session_id: Uuid,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        self.audits
            .lock()
            .unwrap()
            .push((Some(session_id), "marked_viewed".into()));
        Ok(())
    }
}

#[async_trait]
impl FeedbackDataStore for StandaloneMockStore {
    async fn upsert_opt_in(
        &self,
        _input: CreateFeedbackOptIn,
    ) -> Result<FeedbackRequestRow, String> {
        Err("unused".into())
    }
    async fn get_opt_in_by_session(
        &self,
        _session_id: Uuid,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        Ok(None)
    }
    async fn sync_kcstmr_by_session(
        &self,
        _session_id: Uuid,
        _kcstmr: &str,
        _kcstmr_hash: &str,
        _masked_name: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn schedule_finished_visits(
        &self,
        _delay_minutes: i64,
        _window_start: (u32, u32),
        _window_end: (u32, u32),
        _now: DateTime<Utc>,
    ) -> Result<u64, String> {
        Ok(0)
    }
    async fn claim_due_feedback_job(
        &self,
        _now: DateTime<Utc>,
    ) -> Result<Option<FeedbackJob>, String> {
        Ok(None)
    }
    async fn is_opted_out_or_in_cooldown(
        &self,
        _phone_hash: Option<&str>,
        _kcstmr_hash: Option<&str>,
        _min_days_between: i64,
        _now: DateTime<Utc>,
    ) -> Result<Option<&'static str>, String> {
        Ok(None)
    }
    async fn mark_feedback_sent(
        &self,
        _id: Uuid,
        _lease_id: Uuid,
        _channel: &str,
        _token_hash: &str,
        _token_expires_at: DateTime<Utc>,
        _now: DateTime<Utc>,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn mark_feedback_terminal(
        &self,
        _id: Uuid,
        _lease_id: Uuid,
        _status: &str,
        _error: Option<&str>,
        _now: DateTime<Utc>,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn get_by_token_hash(
        &self,
        _token_hash: &str,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        Ok(None)
    }
    async fn submit_rating(
        &self,
        _token_hash: &str,
        _rating: i16,
        _comment: Option<&str>,
        _routed_to: &str,
        _now: DateTime<Utc>,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        Ok(None)
    }
    async fn mark_email_sent(&self, _id: Uuid, _now: DateTime<Utc>) -> Result<(), String> {
        Ok(())
    }
    async fn mark_google_clicked(
        &self,
        _token_hash: &str,
        _now: DateTime<Utc>,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn opt_out_by_token_hash(
        &self,
        _token_hash: &str,
        _now: DateTime<Utc>,
    ) -> Result<bool, String> {
        Ok(false)
    }
    async fn expire_and_purge_feedback(&self, _now: DateTime<Utc>) -> Result<(u64, u64), String> {
        Ok((0, 0))
    }
    async fn list_feedback_for_staff(
        &self,
        _filter: &FeedbackListFilter,
    ) -> Result<FeedbackListResult, String> {
        Ok(FeedbackListResult {
            items: Vec::new(),
            stats: FeedbackSummaryStats::default(),
        })
    }
    async fn update_feedback_handling(
        &self,
        _id: Uuid,
        _handle_status: &str,
        _handle_note: Option<&str>,
        _now: DateTime<Utc>,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        Ok(None)
    }
    async fn schedule_manual_finish(
        &self,
        session_id: Uuid,
        delay_minutes: i64,
        window_start: (u32, u32),
        window_end: (u32, u32),
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let _ = compute_send_after(now, delay_minutes, window_start, window_end);
        Ok(self.feedback_scheduled.lock().unwrap().insert(session_id))
    }
}

#[test]
fn his_mode_parse_and_cli_init_render_work() {
    assert_eq!(HisMode::parse(""), HisMode::Standalone);
    assert_eq!(HisMode::parse("none"), HisMode::Standalone);
    assert_eq!(HisMode::parse("http"), HisMode::Http);
    assert_eq!(HisMode::parse("bridge"), HisMode::Http);
    assert_eq!(HisMode::parse("vision_pg"), HisMode::VisionPg);
    assert_eq!(HisMode::parse("vision"), HisMode::VisionPg);

    let env_txt = render_env_file(&InitOptions {
        clinic_name: "範例診所".into(),
        his_mode: HisMode::Http,
        his_bridge_base_url: "http://127.0.0.1:5500".into(),
        his_bridge_api_key: "bridge-key".into(),
        ai_base_url: "https://api.openai.com/v1".into(),
        ai_model: "gpt-4o-mini".into(),
        ai_api_key: "".into(),
        pg_password: "pgpw".into(),
        hash_secret: "a".repeat(64),
        frontdesk_password_hash: "".into(),
        admin_password_hash: "$argon2id$v=19$m=19456,t=2,p=1$salt$hash".into(),
        public_base_url: "http://localhost:5410".into(),
        cloudflare_tunnel_token: "".into(),
        cookie_secure: false,
    });

    assert!(env_txt.contains("HIS_ADAPTER=http"));
    assert!(env_txt.contains("HIS_BRIDGE_BASE_URL=http://127.0.0.1:5500"));
    // Argon2 hash MUST be single-quoted for Docker Compose compatibility
    assert!(
        env_txt.contains("STAFF_ADMIN_PASSWORD_HASH='$argon2id$v=19$m=19456,t=2,p=1$salt$hash'")
    );
}

#[tokio::test]
async fn standalone_end_to_end_identify_board_detail_copy_and_finish() {
    let mut cfg = ServerConfig::for_test();
    cfg.his.adapter = HisMode::Standalone;
    cfg.feedback.clinic_name = "仁愛測試診所".into();
    cfg.staff.enabled = true;
    cfg.staff.admin_password_hash = hash_password("adminpass123").unwrap();

    let store = Arc::new(StandaloneMockStore::default());
    let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg)));
    let llm: Arc<dyn LlmClient> = Arc::new(NoopLlm);

    let patient_state = AppState::with_runtime(
        cfg.clone(),
        store.clone(),
        llm.clone(),
        llm,
        Some(store.clone()),
        Arc::new(clinic_intake::feedback::line_gateway::NoopLineGatewayClient),
        Arc::new(clinic_intake::feedback::mailer::NoopFeedbackMailer),
        rt.clone(),
        false,
    );
    let patient_app = build_router(patient_state, None);

    let staff_state = StaffAppState::with_runtime_and_his(
        cfg,
        store.clone(),
        store.clone(),
        Arc::new(StandaloneHisAdapter),
        Some(store.clone()),
        None,
        None,
        Arc::new(clinic_intake::feedback::mailer::NoopFeedbackMailer),
        rt,
        false,
    );
    let staff_app = build_staff_router(staff_state, None);

    // 1. public-config exposes dynamic clinicName and hisMode=standalone
    let pub_resp = patient_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/intake/public-config")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pub_resp.status(), StatusCode::OK);
    let pub_json: Value =
        serde_json::from_slice(&pub_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(pub_json["clinicName"], "仁愛測試診所");
    assert_eq!(pub_json["hisMode"], "standalone");

    // 2. Identify in standalone mode skips HIS lookup cleanly and goes straight into Step 1
    let id_resp = patient_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "750102",
                        "identifier": "王小明",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(id_resp.status(), StatusCode::OK);
    let id_json: Value =
        serde_json::from_slice(&id_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(id_json["mode"], "unmatched_fallback");
    assert_eq!(id_json["requiresNameInput"], false);
    let session_id = id_json["sessionId"].as_str().unwrap().to_string();

    // Populate Step 1 data so copyableText is meaningful
    let uuid = Uuid::parse_str(&session_id).unwrap();
    store
        .save_step1_and_questions(
            uuid,
            &IntakeStep1Data {
                visit_purposes: vec!["身體不適／新症狀".into()],
                symptoms: vec!["咳嗽".into()],
                symptom_duration: "2–3 天".into(),
                chief_complaint_note: Some("夜咳明顯".into()),
                home_measurements: Default::default(),
                medication_status: clinic_intake::types::IntakeMedicationStatus {
                    adherence: "no_chronic_meds".into(),
                    has_side_effects: false,
                    side_effect_note: None,
                    has_external_visit_or_otc: false,
                    external_visit_or_otc_note: None,
                },
                top_question_for_doctor: Some("需要照 X 光嗎".into()),
                safety_background: clinic_intake::types::IntakeSafetyBackground {
                    has_allergies: "no".into(),
                    allergy_note: None,
                    pregnancy_or_lactation: "na".into(),
                },
                lifestyle_changes: vec![],
            },
            &[],
            &IntakeStep2Source::RuleFallback,
            &[],
            &IntakeSessionStatus::Completed,
        )
        .await
        .unwrap();

    // 3. Staff login & verify board + detail + copy + mark-finished + test-his
    let login_resp = staff_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "admin", "password": "adminpass123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    let cookie = login_resp
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let board_resp = staff_app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/staff/board")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let board_json: Value =
        serde_json::from_slice(&board_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(board_json["hisMode"], "standalone");
    assert_eq!(board_json["unmatchedSessions"].as_array().unwrap().len(), 1);

    let detail_resp = staff_app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/staff/sessions/{session_id}"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(detail_resp.status(), StatusCode::OK);
    let detail_json: Value =
        serde_json::from_slice(&detail_resp.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    let copy_txt = detail_json["detail"]["copyableText"].as_str().unwrap();
    assert!(copy_txt.contains("咳嗽"));
    assert!(copy_txt.contains("需要照 X 光嗎"));

    let fin_resp = staff_app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(format!("/api/staff/sessions/{session_id}/mark-finished"))
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fin_resp.status(), StatusCode::OK);
    let fin_json: Value =
        serde_json::from_slice(&fin_resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(fin_json["scheduled"], true);

    let his_test_resp = staff_app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/staff/settings/test-his")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let his_json: Value = serde_json::from_slice(
        &his_test_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(his_json["ok"], true);
    assert_eq!(his_json["mode"], "standalone");
}

#[tokio::test]
async fn http_his_adapter_talks_to_rest_bridge_and_degrades_gracefully_on_404() {
    let expected_key = "secret-bridge-key";

    let app = Router::new()
        .route(
            "/v1/health",
            get(|headers: HeaderMap| async move {
                let auth = headers
                    .get(header::AUTHORIZATION)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if auth != "Bearer secret-bridge-key" {
                    return (StatusCode::UNAUTHORIZED, Json(json!({ "ok": false })));
                }
                (
                    StatusCode::OK,
                    Json(json!({ "ok": true, "detail": "Bridge healthy" })),
                )
            }),
        )
        .route(
            "/v1/patients/match",
            get(|Query(q): Query<HashMap<String, String>>| async move {
                assert_eq!(q.get("birth").map(String::as_str), Some("1980-03-15"));
                assert_eq!(q.get("method").map(String::as_str), Some("id_last4"));
                assert_eq!(q.get("value").map(String::as_str), Some("6789"));
                Json(json!({
                    "patients": [
                        {
                            "patientKey": "H00123",
                            "patientName": "張測試",
                            "gender": "男",
                            "birthDate": "1980-03-15",
                            "idLast4": "6789"
                        }
                    ]
                }))
            }),
        )
        .route(
            "/v1/queue/today",
            get(|| async {
                Json(json!({
                    "queue": [
                        {
                            "patientKey": "H00123",
                            "queueNo": "0001",
                            "fullName": "張測試",
                            "visitStatus": "waiting",
                            "visitStatusRaw": "候診中",
                            "regTime": "09:10"
                        }
                    ]
                }))
            }),
        )
        .route(
            "/v1/patients/:key/context",
            get(|AxumPath(key): AxumPath<String>| async move {
                if key == "missing" {
                    return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" })));
                }
                (
                    StatusCode::OK,
                    Json(json!({
                        "name": "張測試",
                        "mobile": "0912345678",
                        "history": {
                            "ageYears": 46,
                            "gender": "男",
                            "visitCountLast12Months": 2,
                            "lastVisitDaysAgo": 30,
                            "recentDiagnoses": ["HTN"],
                            "activeMedications": ["Norvasc 5mg"],
                            "abnormalLabHints": []
                        },
                        "recentVisits": [
                            { "diagnoses": ["HTN"], "medications": ["Norvasc 5mg"] }
                        ]
                    })),
                )
            }),
        )
        .route(
            "/v1/metrics/visits",
            get(|| async {
                Json(json!({
                    "totalVisits": 3,
                    "waitingMedianMinutes": 9.0,
                    "visits": [
                        { "date": "2026-12-07", "patientKey": "H00123", "consultMinutes": 4.0 },
                        { "date": "2026-12-07", "patientKey": "H00999", "consultMinutes": 8.0 },
                        { "date": "2026-12-07", "patientKey": "H00888", "consultMinutes": 10.0 }
                    ]
                }))
            }),
        );

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let adapter = HttpHisAdapter::new(format!("http://{addr}"), expected_key.into(), 3000);

    let health = adapter.check_connection().await;
    assert!(health.ok, "health check failed: {}", health.detail);
    assert_eq!(health.mode, "http");

    let d = NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();
    let matches = adapter
        .find_today_registered_matches(
            d,
            "1151207",
            "1980-03-15",
            "0690315",
            &IntakeIdentifyMethod::IdLast4,
            "6789",
            false,
        )
        .await
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].kcstmr, "H00123");
    assert_eq!(matches[0].birth_roc, "0690315");

    let queue = adapter.list_today_queue(d).await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0].patient_key, "H00123");

    let mobile = adapter.get_patient_mobile("H00123").await.unwrap();
    assert_eq!(mobile.as_deref(), Some("0912345678"));

    // Missing endpoint (ended) returns 404 -> graceful Ok(None)
    assert_eq!(
        adapter.find_visit_ended_at(d, "H00123").await.unwrap(),
        None
    );
    // Missing patient context -> Ok(None)
    assert!(adapter
        .get_patient_history("missing")
        .await
        .unwrap()
        .is_none());

    let mut intake_keys = HashSet::new();
    intake_keys.insert((d, "H00123".to_string()));
    let stats = adapter
        .get_visit_stats(d, d, &intake_keys)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stats.total_visits, 3);
    assert_eq!(stats.with_intake_consult.count, 1);
    assert_eq!(stats.with_intake_consult.median_minutes, Some(4.0));
    assert_eq!(stats.without_intake_consult.count, 2);
    assert_eq!(stats.without_intake_consult.median_minutes, Some(9.0));
}
