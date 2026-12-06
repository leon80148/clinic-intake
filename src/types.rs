use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeMatchMode {
    Matched,
    UnmatchedFallback,
    Claimed,
}

impl IntakeMatchMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::UnmatchedFallback => "unmatched_fallback",
            Self::Claimed => "claimed",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "matched" => Self::Matched,
            "claimed" => Self::Claimed,
            _ => Self::UnmatchedFallback,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeIdentifyMethod {
    IdLast4,
    Name,
}

impl IntakeIdentifyMethod {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::IdLast4 => "id_last4",
            Self::Name => "name",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "id_last4" => Self::IdLast4,
            _ => Self::Name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeSessionStatus {
    Created,
    Step1Submitted,
    Step2Ready,
    Completed,
    SummaryReady,
    SummaryFailed,
}

impl IntakeSessionStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Step1Submitted => "step1_submitted",
            Self::Step2Ready => "step2_ready",
            Self::Completed => "completed",
            Self::SummaryReady => "summary_ready",
            Self::SummaryFailed => "summary_failed",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "step1_submitted" => Self::Step1Submitted,
            "step2_ready" => Self::Step2Ready,
            "completed" => Self::Completed,
            "summary_ready" => Self::SummaryReady,
            "summary_failed" => Self::SummaryFailed,
            _ => Self::Created,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IntakeStep2Source {
    AiPersonalized,
    AiSymptomOnly,
    RuleFallback,
    Skipped,
}

impl IntakeStep2Source {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::AiPersonalized => "ai_personalized",
            Self::AiSymptomOnly => "ai_symptom_only",
            Self::RuleFallback => "rule_fallback",
            Self::Skipped => "skipped",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "ai_personalized" => Some(Self::AiPersonalized),
            "ai_symptom_only" => Some(Self::AiSymptomOnly),
            "rule_fallback" => Some(Self::RuleFallback),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeHomeMeasurements {
    pub systolic_bp: Option<f64>,
    pub diastolic_bp: Option<f64>,
    pub blood_glucose: Option<f64>,
    pub glucose_timing: Option<String>,
    pub temperature_c: Option<f64>,
    pub weight_kg: Option<f64>,
    pub skipped: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeMedicationStatus {
    pub adherence: String,
    pub has_side_effects: bool,
    pub side_effect_note: Option<String>,
    pub has_external_visit_or_otc: bool,
    pub external_visit_or_otc_note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeSafetyBackground {
    pub has_allergies: String,
    pub allergy_note: Option<String>,
    pub pregnancy_or_lactation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeStep1Data {
    pub visit_purposes: Vec<String>,
    pub symptoms: Vec<String>,
    pub symptom_duration: String,
    pub chief_complaint_note: Option<String>,
    pub home_measurements: IntakeHomeMeasurements,
    pub medication_status: IntakeMedicationStatus,
    pub top_question_for_doctor: Option<String>,
    pub safety_background: IntakeSafetyBackground,
    pub lifestyle_changes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeStep2Question {
    pub id: String,
    pub prompt: String,
    #[serde(rename = "type")]
    pub question_type: String,
    pub options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_text: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clinical_purpose: Option<String>,
}

impl IntakeStep2Question {
    /// 傳給病人端手機前移除僅供醫師參考的 clinicalPurpose
    pub fn for_patient(&self) -> Self {
        let mut cloned = self.clone();
        cloned.clinical_purpose = None;
        cloned
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeStep2Answer {
    pub question_id: String,
    pub selected_options: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub free_text: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeRedFlag {
    pub code: String,
    pub label: String,
    pub source: String,
    pub matched_excerpt: String,
    pub rule_version: String,
}

/// Phase 1 醫師端客觀摘要（嚴守 ADR-011 Class I，零診斷標籤）
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeObjectiveSummary {
    pub chief_complaint_summary: String,
    pub home_measurements_summary: String,
    pub medication_and_changes_summary: String,
    pub patient_top_question: Option<String>,
    pub history_context_bullets: Vec<String>,
    pub history_gaps_to_ask: Vec<String>,
    pub subjective_draft_text: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifyRequest {
    pub birth_date: String,
    pub identifier: String,
    pub consent_accepted: bool,
    pub consent_version: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentifyResponse {
    pub ok: bool,
    pub session_id: String,
    pub mode: IntakeMatchMode,
    pub requires_name_confirm: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub masked_name: Option<String>,
    pub requires_name_input: bool,
    pub requires_disambiguation: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disambiguation_hint: Option<String>,
    pub expand_safety_background: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmIdentityRequest {
    pub confirmed: Option<bool>,
    pub supplemental_identifier: Option<String>,
    pub fallback_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Step2SubmitRequest {
    #[serde(default)]
    pub answers: Vec<IntakeStep2Answer>,
    #[serde(default)]
    pub skipped: bool,
}
