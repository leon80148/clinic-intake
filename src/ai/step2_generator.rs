use serde_json::json;

use crate::ai::fallback_questions::build_fallback_step2_questions;
use crate::ai::llm_client::LlmClient;
use crate::ai::step2_guard::{check_history_labels, validate_step2_questions};
use crate::privacy::{
    de_identify_history, scrub_step1_for_ai, verify_de_identified, RawPatientHistoryForIntake,
};
use crate::types::{IntakeMatchMode, IntakeStep1Data, IntakeStep2Question, IntakeStep2Source};

const STEP2_SYSTEM_PROMPT: &str = r#"你是台灣家醫科診所的診前問卷設計助理。
你的任務是根據病患的去識別化資料與本次第 1 頁填寫內容，設計 2 到 4 題簡短、口語化、適合長輩用手機點選的補充問題，協助醫師更有效率了解本次主訴與居家狀況。

嚴格規則（違反任一條即無效）：
1. 僅回傳合法 JSON：{"questions":[{"id":"q1","prompt":"...","type":"single_choice"|"multi_choice","options":["..."],"allowText":false,"clinicalPurpose":"給醫師看的提問目的"}]}。
2. 題數必須為 2 至 4 題；每題題幹不超過 35 字，繁體中文口語；每題 3 至 5 個簡短選項。
3. 隱私不揭露紅線：題幹與選項「絕不可」出現過去檢驗數值（如 %、mg/dL、eGFR、HbA1c、mmHg）、具體過去看診日期、或直呼敏感舊診斷名稱；只能用日常感受提問（例如「最近早上起床或服藥後會頭暈嗎？」）。
4. 嚴禁任何診斷推測、處置建議、用藥指示或恐嚇語氣。
5. 先看病人最想問的事和本次主訴。找出第一頁還沒有的資訊，一題只問一件事，可追問每次持續多久、發作情境、比之前好或壞、具體影響哪項日常活動。已經回答的症狀、起始時間或量測值不要再問；需要細節時可開放文字補充。
6. recentVisits 依最近到最早排列，每筆是一次門診，medications 是當次開過的藥，不代表病人現在有服用。可比較反覆出現的問題或兩次處方的差異，若與本次需求有關，選一個值得向病人確認的生活經驗；不要引用舊病名、藥名、日期，也不要把清單中沒出現的藥當成停藥。
7. 若先前資料不足或與主訴無關，直接依本次問卷深入追問。有急性不適時優先釐清本次症狀。"#;

pub struct Step2GenerationResult {
    pub source: IntakeStep2Source,
    pub questions: Vec<IntakeStep2Question>,
    pub phi_blocked: bool,
    pub fallback_reason: Option<String>,
}

pub async fn generate_step2_questions(
    llm: &dyn LlmClient,
    timeout_ms: u64,
    match_mode: &IntakeMatchMode,
    step1: &IntakeStep1Data,
    raw_history: Option<&RawPatientHistoryForIntake>,
    patient_name: Option<&str>,
) -> Step2GenerationResult {
    if !llm.is_configured() {
        return Step2GenerationResult {
            source: IntakeStep2Source::RuleFallback,
            questions: build_fallback_step2_questions(step1),
            phi_blocked: false,
            fallback_reason: Some("ai_not_configured".into()),
        };
    }

    if *match_mode == IntakeMatchMode::Matched
        && raw_history.is_some()
        && patient_name.map(str::trim).unwrap_or("").is_empty()
    {
        return Step2GenerationResult {
            source: IntakeStep2Source::RuleFallback,
            questions: build_fallback_step2_questions(step1),
            phi_blocked: true,
            fallback_reason: Some("missing_patient_name_fail_closed".into()),
        };
    }

    let scrubbed_step1 = scrub_step1_for_ai(step1, patient_name);
    let de_id_history = if *match_mode == IntakeMatchMode::Matched {
        raw_history.map(|h| de_identify_history(h, patient_name))
    } else {
        None
    };
    let recent_visits: Vec<_> = raw_history
        .filter(|_| *match_mode == IntakeMatchMode::Matched)
        .into_iter()
        .flat_map(|h| h.recent_visits.iter().take(3))
        .map(|visit| visit.de_identified(patient_name))
        .collect();

    let payload = json!({
        "mode": if de_id_history.is_some() { "matched_with_history" } else { "symptom_only" },
        "deIdentifiedHistory": de_id_history,
        "recentVisits": recent_visits,
        "step1Answers": scrubbed_step1,
    });

    let phi = verify_de_identified(&payload, patient_name);
    if !phi.safe {
        return Step2GenerationResult {
            source: IntakeStep2Source::RuleFallback,
            questions: build_fallback_step2_questions(step1),
            phi_blocked: true,
            fallback_reason: Some(format!("phi_blocked:{}", phi.violations.join(","))),
        };
    }

    match llm
        .call_json(STEP2_SYSTEM_PROMPT, &payload.to_string(), timeout_ms, 0.2)
        .await
    {
        Ok(output) => {
            match validate_step2_questions(&output.data, patient_name).and_then(|questions| {
                let visit_terms = recent_visits
                    .iter()
                    .flat_map(|v| v.diagnoses.iter().chain(&v.medications));
                let history_terms = de_id_history
                    .iter()
                    .flat_map(|h| h.recent_diagnoses.iter().chain(&h.active_medications));
                check_history_labels(&questions, visit_terms.chain(history_terms))?;
                Ok(questions)
            }) {
                Ok(questions) => Step2GenerationResult {
                    source: if de_id_history.is_some() {
                        IntakeStep2Source::AiPersonalized
                    } else {
                        IntakeStep2Source::AiSymptomOnly
                    },
                    questions,
                    phi_blocked: false,
                    fallback_reason: None,
                },
                Err(reason) => Step2GenerationResult {
                    source: IntakeStep2Source::RuleFallback,
                    questions: build_fallback_step2_questions(step1),
                    phi_blocked: false,
                    fallback_reason: Some(format!("guard_rejected:{reason}")),
                },
            }
        }
        Err(err) => Step2GenerationResult {
            source: IntakeStep2Source::RuleFallback,
            questions: build_fallback_step2_questions(step1),
            phi_blocked: false,
            fallback_reason: Some(format!("llm_error:{err}")),
        },
    }
}
