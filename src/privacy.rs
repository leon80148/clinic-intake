use once_cell::sync::Lazy;
use regex::Regex;
use serde::Serialize;

use crate::types::{IntakeStep1Data, IntakeStep2Answer};

/// PHI 樣式單一來源（去識別化規則）
pub static TAIWAN_ID_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[A-Za-z][12]\d{8}").unwrap());
pub static PHONE_MOBILE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"09\d{2}[-\s]?\d{3}[-\s]?\d{3}").unwrap());
pub static PHONE_LANDLINE_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"0\d{1,2}[-\s]\d{6,8}").unwrap());
pub static EMAIL_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}").unwrap());

#[derive(Debug, Clone, Default)]
pub struct RawPatientHistoryForIntake {
    pub age_years: Option<i32>,
    pub gender: String,
    pub visit_count_last_12_months: i32,
    pub last_visit_days_ago: Option<i64>,
    pub recent_diagnoses: Vec<String>,
    pub active_medications: Vec<String>,
    pub abnormal_lab_hints: Vec<String>,
    pub recent_visits: Vec<IntakeVisit>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct IntakeVisit {
    pub diagnoses: Vec<String>,
    pub medications: Vec<String>,
}

impl IntakeVisit {
    pub fn de_identified(&self, patient_name: Option<&str>) -> Self {
        Self {
            diagnoses: self
                .diagnoses
                .iter()
                .take(10)
                .map(|s| scrub_free_text(s, patient_name))
                .collect(),
            medications: self
                .medications
                .iter()
                .take(15)
                .map(|s| scrub_free_text(s, patient_name))
                .collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeIdentifiedHistoryForIntake {
    pub age_years: Option<i32>,
    pub gender: String,
    pub visit_count_last_12_months: i32,
    pub recent_diagnoses: Vec<String>,
    pub active_medications: Vec<String>,
    pub abnormal_lab_hints: Vec<String>,
}

pub fn scrub_free_text(text: &str, patient_name: Option<&str>) -> String {
    if text.is_empty() {
        return String::new();
    }
    let out = TAIWAN_ID_RE.replace_all(text, "[ID]");
    let out = PHONE_MOBILE_RE.replace_all(&out, "[PHONE]");
    let out = PHONE_LANDLINE_RE.replace_all(&out, "[PHONE]");
    let mut out = EMAIL_RE.replace_all(&out, "[EMAIL]").into_owned();

    if let Some(name) = patient_name
        .map(str::trim)
        .filter(|n| n.chars().count() >= 2)
    {
        let chars: Vec<char> = name.chars().collect();
        let tail_len = chars.len() - 1;
        let masked_x = format!("{}{}", chars[0], "X".repeat(tail_len));
        let masked_o = format!("{}{}", chars[0], "O".repeat(tail_len));
        let masked_circle = format!("{}{}", chars[0], "○".repeat(tail_len));
        for variant in [
            name,
            masked_x.as_str(),
            masked_o.as_str(),
            masked_circle.as_str(),
        ] {
            out = out.replace(variant, "○○○");
        }
    }

    out
}

pub fn de_identify_history(
    raw: &RawPatientHistoryForIntake,
    patient_name: Option<&str>,
) -> DeIdentifiedHistoryForIntake {
    DeIdentifiedHistoryForIntake {
        age_years: raw.age_years,
        gender: raw.gender.clone(),
        visit_count_last_12_months: raw.visit_count_last_12_months,
        recent_diagnoses: raw
            .recent_diagnoses
            .iter()
            .take(10)
            .map(|d| scrub_free_text(d, patient_name))
            .collect(),
        active_medications: raw
            .active_medications
            .iter()
            .take(15)
            .map(|m| scrub_free_text(m, patient_name))
            .collect(),
        abnormal_lab_hints: raw
            .abnormal_lab_hints
            .iter()
            .take(10)
            .map(|h| scrub_free_text(h, patient_name))
            .collect(),
    }
}

pub fn scrub_step1_for_ai(step1: &IntakeStep1Data, patient_name: Option<&str>) -> IntakeStep1Data {
    let mut cloned = step1.clone();
    cloned.chief_complaint_note = cloned
        .chief_complaint_note
        .as_deref()
        .map(|s| scrub_free_text(s, patient_name));
    cloned.top_question_for_doctor = cloned
        .top_question_for_doctor
        .as_deref()
        .map(|s| scrub_free_text(s, patient_name));
    cloned.medication_status.side_effect_note = cloned
        .medication_status
        .side_effect_note
        .as_deref()
        .map(|s| scrub_free_text(s, patient_name));
    cloned.medication_status.external_visit_or_otc_note = cloned
        .medication_status
        .external_visit_or_otc_note
        .as_deref()
        .map(|s| scrub_free_text(s, patient_name));
    cloned.safety_background.allergy_note = cloned
        .safety_background
        .allergy_note
        .as_deref()
        .map(|s| scrub_free_text(s, patient_name));
    cloned
}

pub fn scrub_step2_answers_for_ai(
    answers: &[IntakeStep2Answer],
    patient_name: Option<&str>,
) -> Vec<IntakeStep2Answer> {
    answers
        .iter()
        .map(|a| IntakeStep2Answer {
            question_id: a.question_id.clone(),
            selected_options: a
                .selected_options
                .iter()
                .map(|o| scrub_free_text(o, patient_name))
                .collect(),
            free_text: a
                .free_text
                .as_deref()
                .map(|t| scrub_free_text(t, patient_name)),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct VerificationResult {
    pub safe: bool,
    pub violations: Vec<String>,
}

/// Fail-closed 去識別化驗證：驗證不過即禁止外送 LLM
pub fn verify_de_identified<T: Serialize>(
    data: &T,
    patient_name: Option<&str>,
) -> VerificationResult {
    let serialized = match serde_json::to_string(data) {
        Ok(s) => s,
        Err(_) => {
            return VerificationResult {
                safe: false,
                violations: vec!["Failed to serialize AI payload".into()],
            };
        }
    };

    let mut violations = Vec::new();
    if TAIWAN_ID_RE.is_match(&serialized) {
        violations.push("Detected Taiwan national ID pattern".into());
    }
    if PHONE_MOBILE_RE.is_match(&serialized) {
        violations.push("Detected Taiwan mobile phone pattern".into());
    }
    if PHONE_LANDLINE_RE.is_match(&serialized) {
        violations.push("Detected Taiwan landline phone pattern".into());
    }
    if EMAIL_RE.is_match(&serialized) {
        violations.push("Detected email address pattern".into());
    }
    if let Some(name) = patient_name
        .map(str::trim)
        .filter(|n| n.chars().count() >= 2)
    {
        if serialized.contains(name) {
            violations.push("Detected raw patient name in AI payload".into());
        }
    }

    VerificationResult {
        safe: violations.is_empty(),
        violations,
    }
}
