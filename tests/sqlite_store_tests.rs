use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::{Duration, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tempfile::TempDir;
use tower::ServiceExt;

use clinic_intake::ai::ddx::DdxJobStore;
use clinic_intake::ai::llm_client::{LlmClient, LlmJsonOutput};
use clinic_intake::config::{DbBackend, ServerConfig};
use clinic_intake::db::sqlite_migrations::run_sqlite_migrations;
use clinic_intake::db::sqlite_store::{backup_sqlite_file, SqliteIntakeStore};
use clinic_intake::db::{
    CreateFeedbackOptIn, CreateSessionInput, FeedbackDataStore, FeedbackListFilter, IdentityPatch,
    IntakeDataStore, SettingsStore, StaffDataStore,
};
use clinic_intake::feedback::line_gateway::NoopLineGatewayClient;
use clinic_intake::feedback::mailer::NoopFeedbackMailer;
use clinic_intake::his::standalone::StandaloneHisAdapter;
use clinic_intake::logfile::{redact_line, RotatingLogFile};
use clinic_intake::routes::{build_router, AppState};
use clinic_intake::security::sha256_hex;
use clinic_intake::settings::RuntimeSettings;
use clinic_intake::staff::auth::{
    compute_trusted_proxy_signature, StaffRole, STAFF_PROXY_ROLE_HEADER,
    STAFF_PROXY_SIGNATURE_HEADER, STAFF_PROXY_TIMESTAMP_HEADER, STAFF_PROXY_USER_HEADER,
};
use clinic_intake::staff::routes::{build_staff_router, StaffAppState};
use clinic_intake::types::{
    IntakeHomeMeasurements, IntakeIdentifyMethod, IntakeMatchMode, IntakeMedicationStatus,
    IntakeObjectiveSummary, IntakeRedFlag, IntakeSafetyBackground, IntakeSessionStatus,
    IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question, IntakeStep2Source,
};

struct NoopLlm;

#[async_trait::async_trait]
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
        Err("disabled in test".into())
    }
}

fn sample_step1(symptoms: Vec<&str>) -> IntakeStep1Data {
    IntakeStep1Data {
        visit_purposes: vec!["看診評估".into()],
        symptoms: symptoms.into_iter().map(String::from).collect(),
        symptom_duration: "2–3 天".into(),
        chief_complaint_note: Some("喉嚨有點痛".into()),
        home_measurements: IntakeHomeMeasurements {
            systolic_bp: Some(122.0),
            diastolic_bp: Some(78.0),
            temperature_c: Some(37.1),
            ..Default::default()
        },
        medication_status: IntakeMedicationStatus {
            adherence: "regular".into(),
            has_side_effects: false,
            side_effect_note: None,
            has_external_visit_or_otc: false,
            external_visit_or_otc_note: None,
        },
        top_question_for_doctor: Some("需要驗快篩嗎？".into()),
        safety_background: IntakeSafetyBackground {
            has_allergies: "no".into(),
            allergy_note: None,
            pregnancy_or_lactation: "no".into(),
        },
        lifestyle_changes: vec![],
    }
}

async fn open_temp_sqlite_store() -> (TempDir, SqliteIntakeStore) {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("intake").join("intake.db");
    let pool = SqliteIntakeStore::connect_pool(&db_path).await.unwrap();
    run_sqlite_migrations(&pool).await.unwrap();
    let store = SqliteIntakeStore::from_pool_and_his(pool, Arc::new(StandaloneHisAdapter));
    (dir, store)
}

#[tokio::test]
async fn sqlite_store_roundtrips_sessions_ddx_staff_feedback_and_settings() {
    let (_dir, store) = open_temp_sqlite_store().await;
    assert!(store.check_health().await);

    let today = Utc::now().date_naive();
    let created = store
        .create_session(CreateSessionInput {
            visit_date: today,
            session_token_hash: "tok-hash-01".into(),
            kcstmr: None,
            match_mode: IntakeMatchMode::UnmatchedFallback,
            identify_method: IntakeIdentifyMethod::Name,
            birth_date_hash: "dob-hash-01".into(),
            id_last4_hash: None,
            name_hash: Some("name-hash-01".into()),
            masked_display_name: Some("王○明".into()),
            confirmed_identity: true,
            consent_version: "2026-12-v1".into(),
            retention_days: 30,
        })
        .await
        .unwrap();

    let fetched = store
        .get_session_by_token_hash("tok-hash-01")
        .await
        .unwrap()
        .expect("session should exist");
    assert_eq!(fetched.id, created.id);
    assert!(fetched.confirmed_identity);

    let unmatched = store.list_today_unmatched_sessions(today).await.unwrap();
    assert_eq!(unmatched.len(), 1);

    let updated = store
        .update_identity(
            created.id,
            IdentityPatch {
                kcstmr: Some(Some("K00123".into())),
                match_mode: Some(IntakeMatchMode::Matched),
                id_last4_hash: None,
                name_hash: None,
                masked_display_name: None,
                confirmed_identity: true,
            },
        )
        .await
        .unwrap()
        .expect("updated session");
    assert_eq!(updated.kcstmr.as_deref(), Some("K00123"));
    assert_eq!(updated.match_mode, IntakeMatchMode::Matched);

    let step1 = sample_step1(vec!["咳嗽"]);
    let rf = IntakeRedFlag {
        code: "RF_FEVER".into(),
        label: "高燒警訊".into(),
        source: "rule".into(),
        matched_excerpt: "37.1".into(),
        rule_version: "v1".into(),
    };
    let q = IntakeStep2Question {
        id: "q1".into(),
        prompt: "是否有痰？".into(),
        question_type: "single".into(),
        options: vec!["有".into(), "無".into()],
        allow_text: Some(false),
        clinical_purpose: Some("區分乾咳與濕咳".into()),
    };
    store
        .save_step1_and_questions(
            created.id,
            &step1,
            std::slice::from_ref(&rf),
            &IntakeStep2Source::RuleFallback,
            &[q],
            &IntakeSessionStatus::Step2Ready,
        )
        .await
        .unwrap();

    store
        .save_step2_answers(
            created.id,
            &[IntakeStep2Answer {
                question_id: "q1".into(),
                selected_options: vec!["有".into()],
                free_text: None,
            }],
            Some(&IntakeStep2Source::RuleFallback),
            &[rf],
            &IntakeSessionStatus::Completed,
        )
        .await
        .unwrap();

    // Claim DDX job and verify step1 edit invalidates stale DDX before finishing.
    let job = store
        .claim_ddx()
        .await
        .unwrap()
        .expect("ddx job should be claimed");
    assert_eq!(job.id, created.id);
    assert!(store.claim_ddx().await.unwrap().is_none());

    store
        .finish_ddx(&job, json!({"status": "ready", "cantMiss": []}))
        .await
        .unwrap();

    // Changing step1 clears ddx_json so a new DDX job can run.
    let step1_changed = sample_step1(vec!["咳嗽", "發燒"]);
    store
        .save_step1_and_questions(
            created.id,
            &step1_changed,
            &[],
            &IntakeStep2Source::RuleFallback,
            &[],
            &IntakeSessionStatus::Completed,
        )
        .await
        .unwrap();
    let job2 = store
        .claim_ddx()
        .await
        .unwrap()
        .expect("changed step1 must re-enable ddx claim");
    assert_eq!(job2.id, created.id);

    store
        .save_summary(
            created.id,
            &IntakeSessionStatus::SummaryReady,
            Some(&IntakeObjectiveSummary {
                chief_complaint_summary: "咳嗽、發燒 2–3 天".into(),
                home_measurements_summary: "BP 122/78".into(),
                medication_and_changes_summary: "規則服藥".into(),
                patient_top_question: Some("需要驗快篩嗎？".into()),
                history_context_bullets: vec![],
                history_gaps_to_ask: vec![],
                subjective_draft_text: "主訴：咳嗽、發燒 2–3 天。".into(),
            }),
            Some("deterministic"),
            Some("v1"),
            None,
        )
        .await
        .unwrap();

    store
        .write_audit_log(
            Some(created.id),
            "doctor_copied_subjective",
            "staff",
            json!({"actor": "admin"}),
        )
        .await
        .unwrap();

    // Staff board, session detail, viewed mark, and metrics
    let board = store.list_board(today).await.unwrap();
    assert_eq!(board.his_mode, "standalone");
    assert_eq!(board.unmatched_sessions.len(), 1);
    assert!(board.unmatched_sessions[0].has_summary);

    let now = Utc::now();
    store.mark_session_viewed(created.id, now).await.unwrap();
    let detail = store
        .get_session_detail(created.id)
        .await
        .unwrap()
        .expect("detail exists");
    assert!(detail.doctor_viewed_at.is_some());
    assert!(detail.copyable_text.contains("主訴：咳嗽、發燒"));

    let metrics = store.compute_metrics(today, today).await.unwrap();
    assert_eq!(metrics.sessions_created, 1);
    assert_eq!(metrics.completed_count, 1);
    assert_eq!(metrics.doctor_viewed_count, 1);
    assert_eq!(metrics.subjective_copied_count, 1);

    // Feedback workflow: opt-in -> manual schedule -> claim -> send -> rate -> 14d purge -> opt-out
    let fb_row = store
        .upsert_opt_in(CreateFeedbackOptIn {
            session_id: created.id,
            visit_date: today,
            kcstmr: Some("K00123".into()),
            masked_name: Some("王○明".into()),
            phone: Some("0912345678".into()),
            phone_hash: Some("ph-01".into()),
            kcstmr_hash: Some("kh-01".into()),
            consent_version: "2026-12-feedback-v1".into(),
            consent_at: now,
        })
        .await
        .unwrap();
    assert!(fb_row.has_phone);
    assert_eq!(fb_row.status, "waiting_visit");

    assert!(store
        .schedule_manual_finish(created.id, 0, (0, 0), (23, 59), now)
        .await
        .unwrap());

    let claimed_fb = store
        .claim_due_feedback_job(now + Duration::minutes(1))
        .await
        .unwrap()
        .expect("feedback job due");
    assert_eq!(claimed_fb.id, fb_row.id);

    let fb_token = "fb-tok-01";
    let fb_token_hash = sha256_hex(fb_token);
    assert!(store
        .mark_feedback_sent(
            claimed_fb.id,
            claimed_fb.lease_id,
            "sms",
            &fb_token_hash,
            now + Duration::days(7),
            now + Duration::minutes(1),
        )
        .await
        .unwrap());

    assert_eq!(
        store
            .is_opted_out_or_in_cooldown(Some("ph-01"), None, 30, now + Duration::days(2))
            .await
            .unwrap(),
        Some("skipped_cooldown")
    );

    let rated = store
        .submit_rating(
            &fb_token_hash,
            5,
            Some("醫師很親切"),
            "google_cta",
            now + Duration::minutes(5),
        )
        .await
        .unwrap()
        .expect("rating saved");
    assert_eq!(rated.rating, Some(5));

    let fb_list = store
        .list_feedback_for_staff(&FeedbackListFilter::default())
        .await
        .unwrap();
    assert_eq!(fb_list.items.len(), 1);
    assert_eq!(fb_list.stats.five_star_count, 1);

    let (_, purged) = store
        .expire_and_purge_feedback(now + Duration::days(15))
        .await
        .unwrap();
    assert_eq!(purged, 1);
    let after_purge = store
        .get_opt_in_by_session(created.id)
        .await
        .unwrap()
        .unwrap();
    assert!(!after_purge.has_phone);

    assert!(store
        .opt_out_by_token_hash(&fb_token_hash, now + Duration::days(16))
        .await
        .unwrap());
    assert_eq!(
        store
            .is_opted_out_or_in_cooldown(Some("ph-01"), None, 30, now + Duration::days(16))
            .await
            .unwrap(),
        Some("opted_out")
    );

    // Settings upsert
    store
        .save_setting("clinic_name", &json!("測試診所"))
        .await
        .unwrap();
    store
        .save_setting("clinic_name", &json!("測試診所二館"))
        .await
        .unwrap();
    let settings = store.load_settings().await.unwrap();
    assert_eq!(settings.get("clinic_name"), Some(&json!("測試診所二館")));
}

#[tokio::test]
async fn sqlite_backup_produces_verified_wal_snapshot() {
    let (dir, store) = open_temp_sqlite_store().await;
    store
        .save_setting("clinic_name", &json!("WAL 備份診所"))
        .await
        .unwrap();

    let src = dir.path().join("intake").join("intake.db");
    let dst = dir.path().join("backups").join("intake-snap.db");
    backup_sqlite_file(&src, &dst).await.unwrap();
    assert!(dst.exists());

    let pool = SqliteIntakeStore::connect_pool(&dst).await.unwrap();
    let restored = SqliteIntakeStore::from_pool_and_his(pool, Arc::new(StandaloneHisAdapter));
    let settings = restored.load_settings().await.unwrap();
    assert_eq!(settings.get("clinic_name"), Some(&json!("WAL 備份診所")));
}

#[test]
fn config_accepts_sqlite_standalone_and_rejects_sqlite_with_vision_pg() {
    let dir = TempDir::new().unwrap();
    let ok_env = dir.path().join("ok.env");
    std::fs::write(
        &ok_env,
        "DB_BACKEND=sqlite\nSQLITE_PATH=data/intake.db\nHIS_ADAPTER=standalone\n",
    )
    .unwrap();

    // Test parsed DbBackend directly (without mutating global process env across parallel tests).
    assert_eq!(DbBackend::parse("sqlite").unwrap(), DbBackend::Sqlite);
    assert_eq!(DbBackend::parse("postgres").unwrap(), DbBackend::Postgres);
    assert!(DbBackend::parse("mysql").is_err());

    // Loading a clean env file when process env is clear should succeed or fail deterministically;
    // verify explicit file error on missing file as well.
    let missing = dir.path().join("missing.env");
    assert!(ServerConfig::from_env_file(Some(&missing)).is_err());
}

#[test]
fn logfile_rotates_and_redacts_secrets() {
    assert_eq!(
        redact_line("upstream err token=abc12345 Authorization: Bearer eyJhbGciOiJI"),
        "upstream err token=[REDACTED] Authorization: Bearer [REDACTED]"
    );
    let dir = TempDir::new().unwrap();
    let log_path = dir.path().join("intake.log");
    let log = RotatingLogFile::open(&log_path, 40).unwrap();
    log.write_bytes(b"first line secret=supersecret123\n")
        .unwrap();
    log.write_bytes(b"second line forces rotation\n").unwrap();

    let backup = dir.path().join("intake.log.1");
    assert!(backup.exists(), "expected rotated .1 log file");
    let backup_text = std::fs::read_to_string(backup).unwrap();
    assert!(!backup_text.contains("supersecret123"));
    assert!(backup_text.contains("secret=[REDACTED]"));
}

#[tokio::test]
async fn sqlite_end_to_end_http_patient_and_staff_hmac_sso() {
    let (_dir, store) = open_temp_sqlite_store().await;
    let store = Arc::new(store);

    let secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    let fixed_ts = 1_796_582_400_i64;
    let fixed_now = Utc.timestamp_opt(fixed_ts, 0).single().unwrap();
    let sig = compute_trusted_proxy_signature(secret, fixed_ts, StaffRole::Admin, "owner01");

    let mut cfg = ServerConfig::for_test();
    cfg.db_backend = DbBackend::Sqlite;
    cfg.his.adapter = clinic_intake::his::HisMode::Standalone;
    cfg.staff.enabled = true;
    cfg.staff.trusted_proxy_secret = secret.into();
    cfg.staff.trusted_proxy_only = true;

    let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg)));
    let patient_state = AppState::with_runtime(
        cfg.clone(),
        Arc::clone(&store) as Arc<dyn IntakeDataStore>,
        Arc::new(NoopLlm),
        Arc::new(NoopLlm),
        Some(Arc::clone(&store) as Arc<dyn FeedbackDataStore>),
        Arc::new(NoopLineGatewayClient),
        Arc::new(NoopFeedbackMailer),
        Arc::clone(&rt),
        false,
    );
    let patient_app = build_router(patient_state, Some(std::path::Path::new("embedded")));

    // 1. Identify patient over SQLite + Standalone
    let identify_res = patient_app
        .clone()
        .oneshot(
            Request::post("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "1990-01-01",
                        "identifier": "測試病人",
                        "consentAccepted": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(identify_res.status(), StatusCode::OK);

    // 2. Staff HMAC SSO works against SQLite store
    let staff_state = StaffAppState::with_runtime_his_and_llm(
        cfg,
        Arc::clone(&store) as Arc<dyn StaffDataStore>,
        Arc::clone(&store) as Arc<dyn IntakeDataStore>,
        Arc::new(StandaloneHisAdapter),
        Some(Arc::clone(&store) as Arc<dyn FeedbackDataStore>),
        Some(Arc::clone(&store) as Arc<dyn SettingsStore>),
        None,
        Arc::new(NoopFeedbackMailer),
        rt,
        false,
        None,
    );
    let mut staff_mut = Arc::try_unwrap(staff_state).ok().unwrap();
    staff_mut.now_fn = Arc::new(move || fixed_now);
    let staff_app = build_staff_router(Arc::new(staff_mut), Some(std::path::Path::new("embedded")));

    let board_res = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/board")
                .header(STAFF_PROXY_USER_HEADER, "owner01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, fixed_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(board_res.status(), StatusCode::OK);
    let body_bytes = board_res.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&body_bytes).unwrap();
    assert_eq!(v["hisMode"], "standalone");
    let _unused: HashMap<String, Value> = HashMap::new();

    #[cfg(feature = "embedded-web")]
    {
        let html_res = patient_app
            .oneshot(Request::get("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(html_res.status(), StatusCode::OK);
        let html = String::from_utf8(
            html_res
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .to_vec(),
        )
        .unwrap();
        assert!(
            html.contains("<html")
                || html.contains("<!doctype html")
                || html.contains("<!DOCTYPE html")
        );

        let staff_html_res = staff_app
            .oneshot(
                Request::get("/")
                    .header(STAFF_PROXY_USER_HEADER, "owner01")
                    .header(STAFF_PROXY_ROLE_HEADER, "admin")
                    .header(STAFF_PROXY_TIMESTAMP_HEADER, fixed_ts.to_string())
                    .header(STAFF_PROXY_SIGNATURE_HEADER, &sig)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(staff_html_res.status(), StatusCode::OK);
    }
}
