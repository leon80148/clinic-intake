use std::collections::HashMap;

use once_cell::sync::Lazy;
use regex::Regex;
use serde_json::{json, Value};

use crate::ai::llm_client::LlmClient;
use crate::privacy::{
    de_identify_history, scrub_step1_for_ai, scrub_step2_answers_for_ai, verify_de_identified,
    RawPatientHistoryForIntake,
};
use crate::types::{
    IntakeMatchMode, IntakeObjectiveSummary, IntakeStep1Data, IntakeStep2Answer,
    IntakeStep2Question,
};

pub const SUMMARY_PROMPT_VERSION: &str = "intake-summary-phase1-v2";

const SUMMARY_SYSTEM_PROMPT: &str = r#"你是台灣家醫科醫師的門診前病歷整理助理。
請將病患於候診時自填的問卷（及去識別化既有病歷脈絡），整理成客觀、精簡、便於醫師 15 秒內掃描的繁體中文結構化摘要。

嚴格合規與防錨定紅線（Phase 1，違反任一條即退件）：
1. 嚴禁輸出任何診斷名稱結論、鑑別診斷清單、ICD-10 碼、檢驗判讀結論或治療／用藥／開單建議。
2. 禁止使用「確診為」「診斷為」「高度懷疑為」「建議開立」「處方」「應安排」等斷言或處置詞彙。
3. 僅客觀轉述「病人自述」與「既病史事實」，兩者清楚區隔。
4. 先讀兩階段答案。主訴先寫最困擾的症狀或回診目的，再寫已填的起始時間、變化、誘發情境或生活影響。把追問得到的細節放入對應欄位。
5. 量測值保留單位與病人填的量測時機。漏填、略過與明確否認要區分。症狀與「無特別不適」同時出現時，病程記為未註明。
6. historyGapsToAsk 每項只問一件尚未回答的事，最多四項，沒有具體缺口時回傳空陣列。
7. subjectiveDraftText 依主訴與病程、居家量測、用藥、病人想問的事分行，只寫有資料的項目，可直接貼入病歷 S 段，不含 O/A/P。

請僅輸出合法 JSON，符合以下欄位：
{
  "chiefComplaintSummary": "1-2 句客觀主訴與病程整理",
  "homeMeasurementsSummary": "居家血壓/血糖/體溫/體重彙整，未填寫則明示「未填寫」",
  "medicationAndChangesSummary": "服藥遵從、疑似副作用、外院就醫或自購成藥整理",
  "patientTopQuestion": "病人最想問醫師的一件事，未填則 null",
  "historyContextBullets": ["與既有病歷的客觀事實對照，無既病史則空陣列"],
  "historyGapsToAsk": ["尚待釐清的具體病史問題"],
  "subjectiveDraftText": "精簡客觀的 S 段草稿"
}"#;

static FORBIDDEN_ASSERTION_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)確診為|診斷為|高度懷疑為|初步診斷|鑑別診斷|建議開立|建議處方|應開立|ICD-?10")
        .unwrap()
});

fn adherence_label(raw: &str) -> &'static str {
    match raw {
        "regular" => "規律服藥",
        "occasional_miss" => "偶爾忘記服藥",
        "stopped_or_reduced" => "曾自行停藥或減藥",
        "no_chronic_meds" => "目前無固定慢性病用藥",
        _ => "未註明",
    }
}

pub fn build_deterministic_summary(
    step1: &IntakeStep1Data,
    step2_questions: &[IntakeStep2Question],
    step2_answers: &[IntakeStep2Answer],
    history: Option<&RawPatientHistoryForIntake>,
) -> IntakeObjectiveSummary {
    let purpose_text = if step1.visit_purposes.is_empty() {
        "未勾選就診目的".to_string()
    } else {
        step1.visit_purposes.join("、")
    };
    let mut complaint_lines = Vec::new();
    if !step1.symptoms.is_empty() {
        complaint_lines.push(format!("自述{}", step1.symptoms.join("、")));
    }
    if let Some(note) = step1
        .chief_complaint_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        complaint_lines.push(format!("病人補充：{note}"));
    }
    let duration = step1.symptom_duration.trim();
    if !duration.is_empty() && duration != "無特別不適" {
        complaint_lines.push(format!("病程：{duration}"));
    } else if !step1.symptoms.is_empty() {
        complaint_lines.push("病程未註明".into());
    }
    complaint_lines.push(format!("就診目的：{purpose_text}"));

    let hm = &step1.home_measurements;
    let mut vital_parts = Vec::new();
    match (hm.systolic_bp, hm.diastolic_bp) {
        (Some(sys), Some(dia)) => vital_parts.push(format!("血壓 {sys}/{dia} mmHg")),
        (Some(sys), None) => vital_parts.push(format!("收縮壓 {sys} mmHg")),
        (None, Some(dia)) => vital_parts.push(format!("舒張壓 {dia} mmHg")),
        (None, None) => {}
    }
    if let Some(g) = hm.blood_glucose {
        let timing = match hm.glucose_timing.as_deref() {
            Some("fasting") => "空腹",
            Some("postprandial") => "飯後",
            Some("random") => "隨機",
            _ => "量測時機未註明",
        };
        vital_parts.push(format!("血糖 {g} mg/dL（{timing}）"));
    }
    if let Some(t) = hm.temperature_c {
        vital_parts.push(format!("體溫 {t}°C"));
    }
    if let Some(w) = hm.weight_kg {
        vital_parts.push(format!("體重 {w} kg"));
    }
    let home_measurements_summary = if vital_parts.is_empty() && hm.skipped == Some(true) {
        "病人勾選「最近沒量」".to_string()
    } else if vital_parts.is_empty() {
        "本次未填寫居家量測數值".to_string()
    } else {
        vital_parts.join("\n")
    };

    let mut med_parts = vec![adherence_label(&step1.medication_status.adherence).to_string()];
    if step1.medication_status.has_side_effects {
        let extra = step1
            .medication_status
            .side_effect_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("（{s}）"))
            .unwrap_or_default();
        med_parts.push(format!("自述疑似藥物不適{extra}"));
    }
    if step1.medication_status.has_external_visit_or_otc {
        let extra = step1
            .medication_status
            .external_visit_or_otc_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!("（{s}）"))
            .unwrap_or_default();
        med_parts.push(format!("近期有外院就醫或自購成藥{extra}"));
    }

    let mut history_context_bullets = Vec::new();
    if let Some(h) = history {
        if !h.recent_diagnoses.is_empty() {
            history_context_bullets.push(format!(
                "既有門診紀錄含：{}",
                h.recent_diagnoses
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if !h.active_medications.is_empty() {
            history_context_bullets.push(format!(
                "近期連續處方用藥：{}",
                h.active_medications
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
        if !h.abnormal_lab_hints.is_empty() {
            history_context_bullets.push(format!(
                "近一年曾標記異常檢驗項目：{}",
                h.abnormal_lab_hints
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
    }

    let mut gaps = Vec::new();
    if !step1.symptoms.is_empty()
        && step1
            .chief_complaint_note
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        gaps.push("確認症狀誘發／緩解因子與每日發作時段".into());
    }
    if vital_parts.is_empty() && step1.visit_purposes.iter().any(|p| p == "慢性病回診領藥") {
        gaps.push("確認近期居家血壓／血糖量測習慣與紀錄".into());
    }
    if step1.medication_status.adherence == "occasional_miss"
        || step1.medication_status.adherence == "stopped_or_reduced"
    {
        gaps.push("了解漏服或自行調藥的具體原因與困難".into());
    }
    let q_map: HashMap<&str, &str> = step2_questions
        .iter()
        .map(|q| (q.id.as_str(), q.prompt.as_str()))
        .collect();
    let step2_lines: Vec<String> = step2_answers
        .iter()
        .filter(|a| {
            !a.selected_options.is_empty()
                || a.free_text
                    .as_deref()
                    .map(str::trim)
                    .is_some_and(|s| !s.is_empty())
        })
        .map(|a| {
            let title = q_map
                .get(a.question_id.as_str())
                .copied()
                .unwrap_or("補充作答");
            let mut ans_parts = a.selected_options.clone();
            if let Some(ft) = a
                .free_text
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ans_parts.push(ft.to_string());
            }
            format!("{title}　{}", ans_parts.join("、"))
        })
        .collect();

    let top_q = step1
        .top_question_for_doctor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let chief_complaint_summary = complaint_lines.join("\n");
    let mut s_lines = vec![format!("[診前問卷]\n{chief_complaint_summary}")];
    if !vital_parts.is_empty() {
        s_lines.push(format!("居家量測：{}。", vital_parts.join("、")));
    }
    s_lines.push(format!("用藥狀況：{}。", med_parts.join("；")));
    if !step2_lines.is_empty() {
        s_lines.push(format!("追問作答：\n{}", step2_lines.join("\n")));
    }
    if let Some(ref q) = top_q {
        s_lines.push(format!("病人想問：{q}"));
    }

    IntakeObjectiveSummary {
        chief_complaint_summary: if step2_lines.is_empty() {
            chief_complaint_summary
        } else {
            format!(
                "{chief_complaint_summary}\n追問作答：\n{}",
                step2_lines.join("\n")
            )
        },
        home_measurements_summary,
        medication_and_changes_summary: med_parts.join("\n"),
        patient_top_question: top_q,
        history_context_bullets,
        history_gaps_to_ask: gaps,
        subjective_draft_text: s_lines.join("\n"),
    }
}

pub fn validate_objective_summary(raw: &Value) -> Result<IntakeObjectiveSummary, String> {
    let summary: IntakeObjectiveSummary =
        serde_json::from_value(raw.clone()).map_err(|e| format!("Invalid summary schema: {e}"))?;

    if summary.chief_complaint_summary.trim().is_empty()
        || summary.subjective_draft_text.trim().is_empty()
    {
        return Err("Missing required summary fields".into());
    }

    let serialized = serde_json::to_string(&summary).unwrap_or_default();
    if FORBIDDEN_ASSERTION_RE.is_match(&serialized) {
        return Err("Summary violated anti-anchoring/no-diagnosis guard".into());
    }

    Ok(summary)
}

pub struct SummaryGenerationResult {
    pub summary: IntakeObjectiveSummary,
    pub model: String,
    pub prompt_version: String,
    pub error: Option<String>,
    pub phi_blocked: bool,
}

#[allow(clippy::too_many_arguments)]
pub async fn generate_doctor_objective_summary(
    llm: &dyn LlmClient,
    timeout_ms: u64,
    match_mode: &IntakeMatchMode,
    step1: &IntakeStep1Data,
    step2_questions: &[IntakeStep2Question],
    step2_answers: &[IntakeStep2Answer],
    raw_history: Option<&RawPatientHistoryForIntake>,
    patient_name: Option<&str>,
) -> SummaryGenerationResult {
    let has_verified_history = matches!(
        *match_mode,
        IntakeMatchMode::Matched | IntakeMatchMode::Claimed
    );
    let deterministic = build_deterministic_summary(
        step1,
        step2_questions,
        step2_answers,
        if has_verified_history {
            raw_history
        } else {
            None
        },
    );

    if !llm.is_configured() {
        return SummaryGenerationResult {
            summary: deterministic,
            model: "deterministic-v2".into(),
            prompt_version: SUMMARY_PROMPT_VERSION.into(),
            error: None,
            phi_blocked: false,
        };
    }

    if has_verified_history
        && raw_history.is_some()
        && patient_name.map(str::trim).unwrap_or("").is_empty()
    {
        return SummaryGenerationResult {
            summary: deterministic,
            model: "deterministic-fallback".into(),
            prompt_version: SUMMARY_PROMPT_VERSION.into(),
            error: Some("病患姓名無法確認，基於去識別化保護改採確定性整理".into()),
            phi_blocked: true,
        };
    }

    let de_id_history = if has_verified_history {
        raw_history.map(|h| de_identify_history(h, patient_name))
    } else {
        None
    };

    let payload = json!({
        "deIdentifiedHistory": de_id_history,
        "step1": scrub_step1_for_ai(step1, patient_name),
        "step2": if step2_answers.is_empty() {
            Value::Null
        } else {
            json!({
                "questions": step2_questions.iter().map(|q| json!({ "id": q.id, "prompt": q.prompt })).collect::<Vec<_>>(),
                "answers": scrub_step2_answers_for_ai(step2_answers, patient_name),
            })
        }
    });

    let phi = verify_de_identified(&payload, patient_name);
    if !phi.safe {
        return SummaryGenerationResult {
            summary: deterministic,
            model: "deterministic-fallback".into(),
            prompt_version: SUMMARY_PROMPT_VERSION.into(),
            error: Some(format!(
                "去識別化驗證攔截（{}），已降級為確定性整理",
                phi.violations.join("; ")
            )),
            phi_blocked: true,
        };
    }

    match llm
        .call_json(SUMMARY_SYSTEM_PROMPT, &payload.to_string(), timeout_ms, 0.2)
        .await
    {
        Ok(out) => match validate_objective_summary(&out.data) {
            Ok(summary) => SummaryGenerationResult {
                summary,
                model: out.model,
                prompt_version: SUMMARY_PROMPT_VERSION.into(),
                error: None,
                phi_blocked: false,
            },
            Err(reason) => SummaryGenerationResult {
                summary: deterministic,
                model: "deterministic-fallback".into(),
                prompt_version: SUMMARY_PROMPT_VERSION.into(),
                error: Some(format!(
                    "AI 摘要未通過防錨定檢核（{reason}），已降級為確定性整理"
                )),
                phi_blocked: false,
            },
        },
        Err(err) => SummaryGenerationResult {
            summary: deterministic,
            model: "deterministic-fallback".into(),
            prompt_version: SUMMARY_PROMPT_VERSION.into(),
            error: Some(format!("AI 摘要逾時或失敗（{err}），已降級為確定性整理")),
            phi_blocked: false,
        },
    }
}
