use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::{NaiveDate, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use clinic_intake::ai::llm_client::{LlmClient, LlmJsonOutput};
use clinic_intake::ai::step2_generator::generate_step2_questions;
use clinic_intake::ai::step2_guard::validate_step2_questions;
use clinic_intake::ai::summary_generator::{
    build_deterministic_summary, validate_objective_summary,
};
use clinic_intake::config::ServerConfig;
use clinic_intake::db::{
    CreateSessionInput, IdentityPatch, IntakeDataStore, RegisteredPatientMatch, StoredIntakeSession,
};
use clinic_intake::privacy::{
    scrub_free_text, verify_de_identified, IntakeVisit, RawPatientHistoryForIntake,
};
use clinic_intake::red_flags::evaluate_red_flags;
use clinic_intake::rematch::run_delayed_rematch_pass;
use clinic_intake::roc_date::{normalize_identifier_input, parse_flexible_birth_date};
use clinic_intake::routes::{build_router, AppState};
use clinic_intake::security::{hmac_hash, mask_display_name};
use clinic_intake::types::{
    IntakeHomeMeasurements, IntakeIdentifyMethod, IntakeMatchMode, IntakeMedicationStatus,
    IntakeObjectiveSummary, IntakeRedFlag, IntakeSafetyBackground, IntakeSessionStatus,
    IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question, IntakeStep2Source,
};

#[derive(Default)]
struct InMemoryStore {
    sessions: Mutex<HashMap<Uuid, StoredIntakeSession>>,
    registered: Mutex<Vec<RegisteredPatientMatch>>,
    histories: Mutex<HashMap<String, RawPatientHistoryForIntake>>,
    history_calls: Mutex<Vec<String>>,
    visit_calls: Mutex<Vec<(String, NaiveDate)>>,
    visits: Mutex<HashMap<String, Vec<IntakeVisit>>>,
    audits: Mutex<Vec<String>>,
}

#[async_trait]
impl IntakeDataStore for InMemoryStore {
    async fn check_health(&self) -> bool {
        true
    }

    async fn find_today_registered_matches(
        &self,
        _today_roc: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        _include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        let list = self.registered.lock().unwrap();
        Ok(list
            .iter()
            .filter(|p| {
                p.birth_roc == birth_roc
                    && match method {
                        IntakeIdentifyMethod::IdLast4 => p.id_last4 == normalized_identifier,
                        IntakeIdentifyMethod::Name => {
                            p.patient_name
                                .chars()
                                .filter(|c| !c.is_whitespace())
                                .collect::<String>()
                                == normalized_identifier
                        }
                    }
            })
            .cloned()
            .collect())
    }

    async fn get_patient_history(
        &self,
        kcstmr: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        self.history_calls.lock().unwrap().push(kcstmr.to_string());
        Ok(self.histories.lock().unwrap().get(kcstmr).cloned())
    }

    async fn get_patient_name(&self, kcstmr: &str) -> Result<Option<String>, String> {
        Ok(self
            .registered
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.kcstmr == kcstmr)
            .map(|r| r.patient_name.clone()))
    }

    async fn get_recent_visits(
        &self,
        kcstmr: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        self.visit_calls
            .lock()
            .unwrap()
            .push((kcstmr.to_owned(), before));
        Ok(self
            .visits
            .lock()
            .unwrap()
            .get(kcstmr)
            .cloned()
            .unwrap_or_default())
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
        if let Some(k) = patch.kcstmr {
            s.kcstmr = k;
        }
        if let Some(m) = patch.match_mode {
            s.match_mode = m;
        }
        if let Some(id4) = patch.id_last4_hash {
            s.id_last4_hash = id4;
        }
        if let Some(n) = patch.name_hash {
            s.name_hash = n;
        }
        if let Some(masked) = patch.masked_display_name {
            s.masked_display_name = masked;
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
        model: Option<&str>,
        prompt_ver: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        if let Some(s) = map.get_mut(&session_id) {
            s.status = status.clone();
            s.summary = summary.cloned();
            s.summary_model = model.map(ToString::to_string);
            s.summary_prompt_ver = prompt_ver.map(ToString::to_string);
            s.summary_error = error.map(ToString::to_string);
        }
        Ok(())
    }

    async fn write_audit_log(
        &self,
        _session_id: Option<Uuid>,
        event_type: &str,
        _actor_type: &str,
        _meta: Value,
    ) -> Result<(), String> {
        self.audits.lock().unwrap().push(event_type.to_string());
        Ok(())
    }

    async fn list_today_unmatched_sessions(
        &self,
        visit_date: NaiveDate,
    ) -> Result<Vec<StoredIntakeSession>, String> {
        let map = self.sessions.lock().unwrap();
        Ok(map
            .values()
            .filter(|s| {
                s.visit_date == visit_date
                    && s.kcstmr.is_none()
                    && s.match_mode == IntakeMatchMode::UnmatchedFallback
                    && s.confirmed_identity
                    && (s.id_last4_hash.is_some() || s.name_hash.is_some())
            })
            .cloned()
            .collect())
    }

    async fn list_today_registered_patients(
        &self,
        _today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        Ok(self.registered.lock().unwrap().clone())
    }

    async fn claim_unmatched_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        masked_display_name: &str,
    ) -> Result<bool, String> {
        let mut map = self.sessions.lock().unwrap();
        let Some(s) = map.get_mut(&session_id) else {
            return Ok(false);
        };
        if s.kcstmr.is_some() || s.match_mode != IntakeMatchMode::UnmatchedFallback {
            return Ok(false);
        }
        s.kcstmr = Some(format!("{:0>7}", kcstmr.trim()));
        s.match_mode = IntakeMatchMode::Claimed;
        if s.masked_display_name.as_deref().unwrap_or("").is_empty()
            && !masked_display_name.is_empty()
        {
            s.masked_display_name = Some(masked_display_name.to_string());
        }
        Ok(true)
    }

    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        Ok(0)
    }
}

struct FakeLlm {
    configured: bool,
    prompts: Mutex<Vec<String>>,
    responses: Mutex<Vec<Value>>,
}

#[async_trait]
impl LlmClient for FakeLlm {
    fn is_configured(&self) -> bool {
        self.configured
    }

    async fn call_json(
        &self,
        _system_prompt: &str,
        user_prompt: &str,
        _timeout_ms: u64,
        _temperature: f32,
    ) -> Result<LlmJsonOutput, String> {
        self.prompts.lock().unwrap().push(user_prompt.to_string());
        let mut q = self.responses.lock().unwrap();
        if q.is_empty() {
            return Err("no fake response".into());
        }
        Ok(LlmJsonOutput {
            data: q.remove(0),
            model: "fake-gpt-5-mini".into(),
        })
    }
}

fn sample_step1() -> IntakeStep1Data {
    IntakeStep1Data {
        visit_purposes: vec!["身體不適／新症狀".into()],
        symptoms: vec!["咳嗽".into(), "胸悶痛".into()],
        symptom_duration: "2–3 天".into(),
        chief_complaint_note: Some("晚上比較容易咳，手機 0912-345-678".into()),
        home_measurements: IntakeHomeMeasurements {
            systolic_bp: Some(148.0),
            diastolic_bp: Some(92.0),
            temperature_c: Some(37.2),
            ..Default::default()
        },
        medication_status: IntakeMedicationStatus {
            adherence: "regular".into(),
            has_side_effects: false,
            side_effect_note: None,
            has_external_visit_or_otc: false,
            external_visit_or_otc_note: None,
        },
        top_question_for_doctor: Some("需要照 X 光嗎？".into()),
        safety_background: IntakeSafetyBackground {
            has_allergies: "no".into(),
            allergy_note: None,
            pregnancy_or_lactation: "na".into(),
        },
        lifestyle_changes: vec!["睡眠變差".into()],
    }
}

async fn body_json(body: Body) -> Value {
    let bytes = body.collect().await.unwrap().to_bytes();
    serde_json::from_slice(&bytes).unwrap()
}

#[test]
fn parses_flexible_roc_and_gregorian_birth_dates() {
    let now = Utc.with_ymd_and_hms(2026, 12, 4, 2, 0, 0).unwrap();
    let r1 = parse_flexible_birth_date("520315", now).unwrap();
    assert_eq!(r1.roc_date, "0520315");
    assert_eq!(r1.iso_date, "1963-03-15");
    assert_eq!(r1.age_years, 63);

    let r2 = parse_flexible_birth_date("１９６３/０３/１５", now).unwrap();
    assert_eq!(r2.roc_date, "0520315");

    assert!(parse_flexible_birth_date("1990/02/30", now).is_err());
    assert!(parse_flexible_birth_date("2028/01/01", now).is_err());
}

#[test]
fn detects_id_last4_vs_name_and_masks_display_name() {
    assert_eq!(
        normalize_identifier_input(" ６７８９ "),
        Some((IntakeIdentifyMethod::IdLast4, "6789".into()))
    );
    assert_eq!(
        normalize_identifier_input(" 王 小 明 "),
        Some((IntakeIdentifyMethod::Name, "王小明".into()))
    );
    assert_eq!(mask_display_name("測試大明"), "測○○明");
    assert_eq!(mask_display_name("王明"), "王○");
}

#[test]
fn hmac_matches_node_crypto_cross_repo_contract() {
    // Exact golden vector verified against Node crypto.createHmac('sha256', 'secret').update('birth:0520315').digest('hex')
    let digest = hmac_hash("secret", "birth", "0520315");
    assert_eq!(
        digest,
        "c7cf4ac41a3c7199ff1022f10a61ac07ab4a400bf49dbd9946535d9e34082b15"
    );
    assert_eq!(digest, hmac_hash("secret", "birth", " 0520315 "));
}

#[test]
fn scrubs_phi_and_guards_step2_and_summary() {
    let cleaned = scrub_free_text(
        "我是測試病患，身分證 A123456789，手機 0912-345-678，email a@b.com",
        Some("測試病患"),
    );
    assert!(!cleaned.contains("測試病患"));
    assert!(!cleaned.contains("A123456789"));
    assert!(!cleaned.contains("0912-345-678"));
    assert!(verify_de_identified(&json!({ "note": cleaned }), Some("測試病患")).safe);

    // Privacy guard blocks lab values/units in Step 2 questions
    let leaking = json!({
        "questions": [
            { "id": "q1", "prompt": "您上次 HbA1c 8.4% 偏高，最近會頭暈嗎？", "type": "single_choice", "options": ["有", "沒有"] },
            { "id": "q2", "prompt": "最近睡眠如何？", "type": "single_choice", "options": ["好", "不好"] }
        ]
    });
    assert!(validate_step2_questions(&leaking, None).is_err());

    // Anti-anchoring guard blocks diagnostic assertions in Phase 1 doctor summary
    let bad_summary = json!({
        "chiefComplaintSummary": "病人確診為急性支氣管炎，建議開立抗生素",
        "homeMeasurementsSummary": "未填寫",
        "medicationAndChangesSummary": "規律服藥",
        "patientTopQuestion": null,
        "historyContextBullets": [],
        "historyGapsToAsk": ["詢問痰液顏色"],
        "subjectiveDraftText": "確診為支氣管炎"
    });
    assert!(validate_objective_summary(&bad_summary).is_err());
}

#[test]
fn report_preserves_answer_context_and_labels_incomplete_measurements() {
    let mut step1 = sample_step1();
    step1.symptom_duration = "無特別不適".into();
    step1.home_measurements.diastolic_bp = None;
    step1.home_measurements.blood_glucose = Some(110.0);
    let question = IntakeStep2Question {
        id: "q1".into(),
        prompt: "何時較明顯？".into(),
        question_type: "single_choice".into(),
        options: vec!["晚上".into()],
        allow_text: None,
        clinical_purpose: None,
    };
    let answer = IntakeStep2Answer {
        question_id: question.id.clone(),
        selected_options: vec!["晚上".into()],
        free_text: None,
    };
    let summary = build_deterministic_summary(&step1, &[question], &[answer], None);
    assert!(summary
        .chief_complaint_summary
        .starts_with("自述咳嗽、胸悶痛"));
    assert!(summary.chief_complaint_summary.contains("病程未註明"));
    for section in [
        &summary.chief_complaint_summary,
        &summary.subjective_draft_text,
    ] {
        assert!(section.contains("何時較明顯？　晚上"));
    }
    assert!(summary
        .home_measurements_summary
        .contains("收縮壓 148 mmHg"));
    assert!(summary
        .home_measurements_summary
        .contains("血糖 110 mg/dL（量測時機未註明）"));
    step1.home_measurements = IntakeHomeMeasurements {
        skipped: Some(true),
        ..Default::default()
    };
    let skipped = build_deterministic_summary(&step1, &[], &[], None);
    assert!(skipped.home_measurements_summary.contains("最近沒量"));
}

#[test]
fn deterministic_red_flags_detect_chips_keywords_and_vitals() {
    let mut s1 = sample_step1();
    s1.chief_complaint_note = Some("昨天解黑便且早上左手腳無力".into());
    s1.home_measurements.temperature_c = Some(39.3);
    s1.home_measurements.systolic_bp = Some(185.0);
    s1.home_measurements.blood_glucose = Some(60.0);

    let flags = evaluate_red_flags(Some(&s1), &[]);
    let codes: Vec<&str> = flags.iter().map(|f| f.code.as_str()).collect();
    assert!(codes.contains(&"RF_CHEST_PAIN"));
    assert!(codes.contains(&"RF_BLEEDING"));
    assert!(codes.contains(&"RF_NEURO_DEFICIT"));
    assert!(codes.contains(&"RF_HIGH_FEVER"));
    assert!(codes.contains(&"RF_SEVERE_HYPERTENSION"));
    assert!(codes.contains(&"RF_LOW_GLUCOSE"));
}

#[tokio::test]
async fn recent_visit_context_is_private_to_verified_followups() {
    let history = RawPatientHistoryForIntake {
        recent_visits: vec![IntakeVisit {
            diagnoses: vec!["歷史診斷甲".into()],
            medications: vec!["測試藥品乙".into()],
        }],
        ..Default::default()
    };
    let questions = json!({ "questions": [
        { "prompt": "這次不舒服有影響睡眠嗎？", "options": ["有", "沒有"] },
        { "prompt": "最近服藥的感受如何？", "options": ["沒有變化", "測試藥品乙讓我不舒服"] }
    ] });
    let llm = FakeLlm {
        configured: true,
        prompts: Mutex::new(Vec::new()),
        responses: Mutex::new(vec![questions, json!({})]),
    };
    let step1 = sample_step1();
    let blocked = generate_step2_questions(
        &llm,
        8000,
        &IntakeMatchMode::Matched,
        &step1,
        Some(&history),
        None,
    )
    .await;
    assert!(blocked.phi_blocked);
    assert!(llm.prompts.lock().unwrap().is_empty());

    let rejected = generate_step2_questions(
        &llm,
        8000,
        &IntakeMatchMode::Matched,
        &step1,
        Some(&history),
        Some("測試姓名"),
    )
    .await;
    assert_eq!(rejected.source, IntakeStep2Source::RuleFallback);
    assert!(!serde_json::to_string(&rejected.questions)
        .unwrap()
        .contains("測試藥品乙"));
    assert!(rejected
        .questions
        .iter()
        .any(|q| q.id == "fb_episode_duration"));

    generate_step2_questions(
        &llm,
        8000,
        &IntakeMatchMode::UnmatchedFallback,
        &step1,
        Some(&history),
        None,
    )
    .await;
    let prompts = llm.prompts.lock().unwrap();
    let symptom_only: Value = serde_json::from_str(&prompts[1]).unwrap();
    assert_eq!(symptom_only["recentVisits"], json!([]));
    assert!(symptom_only["deIdentifiedHistory"].is_null());
}

#[tokio::test]
async fn e2e_matched_flow_scrubs_phi_and_generates_objective_summary() {
    let store = Arc::new(InMemoryStore::default());
    store
        .registered
        .lock()
        .unwrap()
        .push(RegisteredPatientMatch {
            kcstmr: "0001234".into(),
            patient_name: "測試大明".into(),
            gender: "男".into(),
            birth_roc: "0520315".into(),
            id_last4: "6789".into(),
        });
    store.histories.lock().unwrap().insert(
        "0001234".into(),
        RawPatientHistoryForIntake {
            age_years: Some(63),
            gender: "男".into(),
            visit_count_last_12_months: 4,
            last_visit_days_ago: Some(30),
            recent_diagnoses: vec!["高血壓".into()],
            active_medications: vec!["Amlodipine 5mg".into()],
            abnormal_lab_hints: vec!["LDL".into()],
            recent_visits: Vec::new(),
        },
    );
    store.visits.lock().unwrap().insert(
        "0001234".into(),
        vec![
            IntakeVisit {
                diagnoses: vec!["測試大明 測試診斷甲".into()],
                medications: vec!["測試藥甲".into()],
            },
            IntakeVisit {
                diagnoses: vec!["測試診斷乙".into()],
                medications: vec![],
            },
            IntakeVisit {
                diagnoses: vec!["測試診斷丙".into()],
                medications: vec![],
            },
            IntakeVisit {
                diagnoses: vec!["第四次病史".into()],
                medications: vec![],
            },
        ],
    );

    let llm = Arc::new(FakeLlm {
        configured: true,
        prompts: Mutex::new(Vec::new()),
        responses: Mutex::new(vec![
            json!({
                "questions": [
                    {
                        "id": "q1",
                        "prompt": "最近早上剛站起來時，有沒有覺得頭暈或腳軟？",
                        "type": "single_choice",
                        "options": ["沒有", "偶爾一點點", "經常發生"],
                        "clinicalPurpose": "評估姿勢性低血壓"
                    },
                    {
                        "id": "q2",
                        "prompt": "胸口悶痛通常在走路活動時較明顯，還是休息時也會？",
                        "type": "single_choice",
                        "options": ["活動時較明顯", "休息時也會", "都很輕微"],
                        "clinicalPurpose": "區分勞力性胸悶特徵"
                    }
                ]
            }),
            json!({
                "chiefComplaintSummary": "病人自述近 2–3 天咳嗽合併胸悶痛，夜間較明顯。",
                "homeMeasurementsSummary": "血壓 148/92 mmHg；體溫 37.2°C",
                "medicationAndChangesSummary": "規律服藥，無自述副作用。",
                "patientTopQuestion": "需要照 X 光嗎？",
                "historyContextBullets": ["既有高血壓追蹤紀錄"],
                "historyGapsToAsk": ["確認胸悶持續時間與是否合併冒冷汗"],
                "subjectiveDraftText": "[診前問卷] 咳嗽合併胸悶痛 2–3 天。"
            }),
        ]),
    });

    let mut state = Arc::try_unwrap(AppState::new(
        ServerConfig::for_test(),
        store.clone(),
        llm.clone(),
    ))
    .ok()
    .unwrap();
    state.sync_summary_in_tests = true;
    let app = build_router(Arc::new(state), None);

    // 1. Identify
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "520315",
                        "identifier": "6789",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v2"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let cookie = res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let id_json = body_json(res.into_body()).await;
    assert_eq!(id_json["mode"], "matched");
    assert_eq!(id_json["requiresNameConfirm"], true);
    assert_eq!(id_json["maskedName"], "測○○明");
    assert!(store.visit_calls.lock().unwrap().is_empty());

    // 2. Confirm masked name
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/confirm-identity")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(json!({ "confirmed": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 3. Submit Step 1 (with phone number that MUST be scrubbed before LLM)
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/step1")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(serde_json::to_string(&sample_step1()).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let step1_json = body_json(res.into_body()).await;
    assert_eq!(step1_json["step2Source"], "ai_personalized");
    assert!(step1_json["questions"][0].get("clinicalPurpose").is_none());
    assert!(!step1_json.to_string().contains("測試藥甲"));

    {
        let prompts = llm.prompts.lock().unwrap();
        assert!(!prompts[0].contains("0912-345-678"));
        assert!(!prompts[0].contains("測試大明"));
        let prompt: Value = serde_json::from_str(&prompts[0]).unwrap();
        let visits = prompt["recentVisits"].as_array().unwrap();
        assert_eq!(visits.len(), 3);
        assert_eq!(visits[0]["medications"][0], "測試藥甲");
        assert_eq!(visits[2]["diagnoses"][0], "測試診斷丙");
        assert!(!prompts[0].contains("第四次病史"));
    }

    // 4. Submit Step 2
    let res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/step2")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(
                    json!({
                        "answers": [
                            { "questionId": "q1", "selectedOptions": ["沒有"] },
                            { "questionId": "q2", "selectedOptions": ["活動時較明顯"] }
                        ]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    let saved = store
        .sessions
        .lock()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert_eq!(
        *store.visit_calls.lock().unwrap(),
        vec![("0001234".into(), saved.visit_date)]
    );
    assert_eq!(saved.kcstmr.as_deref(), Some("0001234"));
    assert_eq!(saved.status, IntakeSessionStatus::SummaryReady);
    assert!(saved.red_flags.iter().any(|f| f.code == "RF_CHEST_PAIN"));
    assert_eq!(
        saved
            .summary
            .as_ref()
            .and_then(|s| s.patient_top_question.as_deref()),
        Some("需要照 X 光嗎？")
    );
}

#[tokio::test]
async fn unmatched_new_patient_never_touches_history_and_rate_limit_blocks_probing() {
    let store = Arc::new(InMemoryStore::default());
    let llm = Arc::new(FakeLlm {
        configured: false,
        prompts: Mutex::new(Vec::new()),
        responses: Mutex::new(Vec::new()),
    });
    let mut state = Arc::try_unwrap(AppState::new(ServerConfig::for_test(), store.clone(), llm))
        .ok()
        .unwrap();
    state.sync_summary_in_tests = true;
    let app = build_router(Arc::new(state), None);

    // First 8 attempts for same DOB succeed as unmatched fallback
    for i in 0..8 {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/intake/identify")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "birthDate": "1990/05/20",
                            "identifier": format!("{}", 1000 + i),
                            "consentAccepted": true,
                            "consentVersion": "2026-12-v1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    // 9th attempt hits birth-date rate limit (429)
    let blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "1990/05/20",
                        "identifier": "9999",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(store.history_calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn delayed_rematch_claims_walkin_after_sync_and_respects_ambiguity_and_rejection() {
    let store = Arc::new(InMemoryStore::default());
    let cfg = ServerConfig::for_test();
    let secret = cfg.hash_secret.clone();
    let llm = Arc::new(FakeLlm {
        configured: false,
        prompts: Mutex::new(Vec::new()),
        responses: Mutex::new(Vec::new()),
    });
    let mut state = Arc::try_unwrap(AppState::new(cfg, store.clone(), llm))
        .ok()
        .unwrap();
    state.sync_summary_in_tests = true;
    let app = build_router(Arc::new(state), None);

    // 1. Walk-in patient scans QR BEFORE co05t sync -> enters unmatched_fallback
    let id_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "0620315",
                        "identifier": "6789",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(id_res.status(), StatusCode::OK);
    let cookie = id_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let id_json: Value =
        serde_json::from_slice(&id_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(id_json["mode"], "unmatched_fallback");
    let session_id = Uuid::parse_str(id_json["sessionId"].as_str().unwrap()).unwrap();

    // Patient skips optional name entry -> confirmed_identity = true, still unmatched_fallback
    let conf_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/confirm-identity")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(json!({ "fallbackName": "" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conf_res.status(), StatusCode::OK);

    // 2. co05t syncs the walk-in patient 15s later -> delayed rematch pass claims it!
    store
        .registered
        .lock()
        .unwrap()
        .push(RegisteredPatientMatch {
            kcstmr: "0001234".into(),
            patient_name: "林測試".into(),
            gender: "男".into(),
            birth_roc: "0620315".into(),
            id_last4: "6789".into(),
        });

    // A second identifier entered by the patient must also agree.
    store
        .sessions
        .lock()
        .unwrap()
        .get_mut(&session_id)
        .unwrap()
        .name_hash = Some(hmac_hash(&secret, "name", "不同測試名"));
    assert_eq!(
        run_delayed_rematch_pass(store.as_ref(), &secret, Utc::now(), "test_conflict")
            .await
            .unwrap(),
        0
    );
    store
        .sessions
        .lock()
        .unwrap()
        .get_mut(&session_id)
        .unwrap()
        .name_hash = None;
    let mut duplicate = store.registered.lock().unwrap()[0].clone();
    duplicate.kcstmr = "0009999".into();
    store.registered.lock().unwrap().push(duplicate);
    assert_eq!(
        run_delayed_rematch_pass(store.as_ref(), &secret, Utc::now(), "test_ambiguous")
            .await
            .unwrap(),
        0
    );
    store.registered.lock().unwrap().pop();

    let claimed = run_delayed_rematch_pass(store.as_ref(), &secret, Utc::now(), "test_periodic")
        .await
        .unwrap();
    assert_eq!(claimed, 1);

    let updated = store
        .sessions
        .lock()
        .unwrap()
        .get(&session_id)
        .unwrap()
        .clone();
    assert_eq!(updated.kcstmr.as_deref(), Some("0001234"));
    assert_eq!(updated.match_mode, IntakeMatchMode::Claimed);
    assert_eq!(updated.masked_display_name.as_deref(), Some("林○試"));
    assert!(store
        .audits
        .lock()
        .unwrap()
        .contains(&"delayed_rematch".to_string()));

    // 3. Explicit rejection ("不是我") clears id_last4_hash so delayed rematch NEVER re-binds
    let rej_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "0620315",
                        "identifier": "6789",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let rej_cookie = rej_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let rej_json: Value =
        serde_json::from_slice(&rej_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let rej_id = Uuid::parse_str(rej_json["sessionId"].as_str().unwrap()).unwrap();

    // Reject masked name
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/confirm-identity")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &rej_cookie)
                .body(Body::from(json!({ "confirmed": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    // Skip fallback name
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/intake/confirm-identity")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &rej_cookie)
                .body(Body::from(json!({ "fallbackName": "" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();

    let claimed_after_reject =
        run_delayed_rematch_pass(store.as_ref(), &secret, Utc::now(), "test_after_reject")
            .await
            .unwrap();
    assert_eq!(claimed_after_reject, 0);
    let rej_session = store.sessions.lock().unwrap().get(&rej_id).unwrap().clone();
    assert_eq!(rej_session.kcstmr, None);
    assert_eq!(rej_session.match_mode, IntakeMatchMode::UnmatchedFallback);
}
