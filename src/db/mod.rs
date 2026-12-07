pub mod migrations;
pub mod pg_staff_feedback;
pub mod pg_store;
pub mod sqlite_migrations;
pub mod sqlite_staff_feedback;
pub mod sqlite_store;

use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::his::HisMode;
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::types::{
    IntakeIdentifyMethod, IntakeMatchMode, IntakeObjectiveSummary, IntakeRedFlag,
    IntakeSessionStatus, IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question,
    IntakeStep2Source,
};

#[derive(Debug, Clone)]
pub struct RegisteredPatientMatch {
    pub kcstmr: String,
    pub patient_name: String,
    pub gender: String,
    pub birth_roc: String,
    pub id_last4: String,
}

#[derive(Debug, Clone)]
pub struct StoredIntakeSession {
    pub id: Uuid,
    pub visit_date: NaiveDate,
    pub session_token_hash: String,
    pub kcstmr: Option<String>,
    pub match_mode: IntakeMatchMode,
    pub identify_method: IntakeIdentifyMethod,
    pub birth_date_hash: String,
    pub id_last4_hash: Option<String>,
    pub name_hash: Option<String>,
    pub masked_display_name: Option<String>,
    pub confirmed_identity: bool,
    pub consent_version: String,
    pub consent_at: DateTime<Utc>,
    pub status: IntakeSessionStatus,
    pub step1: Option<IntakeStep1Data>,
    pub step2_source: Option<IntakeStep2Source>,
    pub step2_questions: Vec<IntakeStep2Question>,
    pub step2_answers: Vec<IntakeStep2Answer>,
    pub red_flags: Vec<IntakeRedFlag>,
    pub summary: Option<IntakeObjectiveSummary>,
    pub summary_model: Option<String>,
    pub summary_prompt_ver: Option<String>,
    pub summary_error: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct CreateSessionInput {
    pub visit_date: NaiveDate,
    pub session_token_hash: String,
    pub kcstmr: Option<String>,
    pub match_mode: IntakeMatchMode,
    pub identify_method: IntakeIdentifyMethod,
    pub birth_date_hash: String,
    pub id_last4_hash: Option<String>,
    pub name_hash: Option<String>,
    pub masked_display_name: Option<String>,
    pub confirmed_identity: bool,
    pub consent_version: String,
    pub retention_days: i64,
}

#[derive(Debug, Clone)]
pub struct IdentityPatch {
    pub kcstmr: Option<Option<String>>,
    pub match_mode: Option<IntakeMatchMode>,
    pub id_last4_hash: Option<Option<String>>,
    pub name_hash: Option<Option<String>>,
    pub masked_display_name: Option<Option<String>>,
    pub confirmed_identity: bool,
}

#[async_trait]
pub trait IntakeDataStore: Send + Sync {
    fn his_mode(&self) -> HisMode {
        HisMode::VisionPg
    }

    async fn check_health(&self) -> bool;

    async fn find_today_registered_matches(
        &self,
        today_roc: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String>;

    async fn get_patient_history(
        &self,
        kcstmr: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String>;

    async fn get_patient_name(&self, kcstmr: &str) -> Result<Option<String>, String>;

    async fn get_recent_visits(
        &self,
        kcstmr: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String>;

    async fn create_session(
        &self,
        input: CreateSessionInput,
    ) -> Result<StoredIntakeSession, String>;

    async fn get_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<StoredIntakeSession>, String>;

    async fn update_identity(
        &self,
        session_id: Uuid,
        patch: IdentityPatch,
    ) -> Result<Option<StoredIntakeSession>, String>;

    async fn save_step1_and_questions(
        &self,
        session_id: Uuid,
        step1: &IntakeStep1Data,
        red_flags: &[IntakeRedFlag],
        step2_source: &IntakeStep2Source,
        step2_questions: &[IntakeStep2Question],
        status: &IntakeSessionStatus,
    ) -> Result<(), String>;

    async fn save_step2_answers(
        &self,
        session_id: Uuid,
        step2_answers: &[IntakeStep2Answer],
        step2_source: Option<&IntakeStep2Source>,
        red_flags: &[IntakeRedFlag],
        status: &IntakeSessionStatus,
    ) -> Result<(), String>;

    async fn save_summary(
        &self,
        session_id: Uuid,
        status: &IntakeSessionStatus,
        summary: Option<&IntakeObjectiveSummary>,
        model: Option<&str>,
        prompt_ver: Option<&str>,
        error: Option<&str>,
    ) -> Result<(), String>;

    async fn write_audit_log(
        &self,
        session_id: Option<Uuid>,
        event_type: &str,
        actor_type: &str,
        meta: Value,
    ) -> Result<(), String>;

    async fn list_today_unmatched_sessions(
        &self,
        visit_date: NaiveDate,
    ) -> Result<Vec<StoredIntakeSession>, String>;

    async fn list_today_registered_patients(
        &self,
        today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String>;

    async fn claim_unmatched_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        masked_display_name: &str,
    ) -> Result<bool, String>;

    async fn cleanup_expired_sessions(&self) -> Result<u64, String>;

    async fn get_patient_mobile(&self, _kcstmr: &str) -> Result<Option<String>, String> {
        Ok(None)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffBoardPatient {
    pub kcstmr: String,
    pub queue_no: String,
    pub masked_name: String,
    pub full_name: String,
    pub visit_status: String,
    pub visit_status_raw: String,
    pub reg_time: String,
    pub consult_start_time: Option<String>,
    pub consult_end_time: Option<String>,
    pub room: Option<String>,
    pub session_id: Option<String>,
    pub intake_status: Option<IntakeSessionStatus>,
    pub red_flags: Vec<IntakeRedFlag>,
    pub chief_complaint_preview: Option<String>,
    pub doctor_viewed: bool,
    pub line_bound: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmatchedBoardSession {
    pub session_id: String,
    pub masked_name: String,
    pub status: IntakeSessionStatus,
    pub red_flags: Vec<IntakeRedFlag>,
    pub chief_complaint_preview: Option<String>,
    #[serde(default)]
    pub has_summary: bool,
    #[serde(default)]
    pub doctor_viewed: bool,
    #[serde(default)]
    pub feedback_status: Option<String>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffBoardData {
    pub visit_date: String,
    #[serde(default)]
    pub his_mode: String,
    pub patients: Vec<StaffBoardPatient>,
    pub unmatched_sessions: Vec<UnmatchedBoardSession>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffSessionDetail {
    pub session_id: String,
    pub visit_date: String,
    pub kcstmr: Option<String>,
    pub match_mode: IntakeMatchMode,
    pub masked_name: String,
    pub status: IntakeSessionStatus,
    pub red_flags: Vec<IntakeRedFlag>,
    pub step1: Option<IntakeStep1Data>,
    pub step2_source: Option<IntakeStep2Source>,
    pub step2_questions: Vec<IntakeStep2Question>,
    pub step2_answers: Vec<IntakeStep2Answer>,
    pub summary: Option<IntakeObjectiveSummary>,
    pub copyable_text: String,
    pub doctor_viewed_at: Option<DateTime<Utc>>,
    pub feedback_status: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub fn format_copyable_subjective_text(
    step1: Option<&IntakeStep1Data>,
    summary: Option<&IntakeObjectiveSummary>,
    red_flags: &[IntakeRedFlag],
) -> String {
    if let Some(s) = summary {
        let draft = s.subjective_draft_text.trim();
        if !draft.is_empty() {
            return draft.to_string();
        }
    }
    let Some(s1) = step1 else {
        return String::new();
    };
    let mut lines: Vec<String> = Vec::new();
    if !red_flags.is_empty() {
        let labels: Vec<&str> = red_flags.iter().map(|r| r.label.as_str()).collect();
        lines.push(format!("[紅旗警訊] {}", labels.join("、")));
    }
    if !s1.visit_purposes.is_empty() {
        lines.push(format!("來診目的：{}", s1.visit_purposes.join("、")));
    }
    if !s1.symptoms.is_empty() {
        lines.push(format!(
            "主訴與症狀：{}（{}）",
            s1.symptoms.join("、"),
            s1.symptom_duration
        ));
    }
    if let Some(note) = s1
        .chief_complaint_note
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        lines.push(format!("病人自述：{note}"));
    }
    if let Some(q) = s1
        .top_question_for_doctor
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        lines.push(format!("想問醫師：{q}"));
    }
    lines.join("\n")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConsultDurationStats {
    pub count: i64,
    pub median_minutes: Option<f64>,
    pub p75_minutes: Option<f64>,
    pub avg_minutes: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IntakeMetrics {
    pub from_date: String,
    pub to_date: String,
    pub total_visits: i64,
    pub sessions_created: i64,
    pub matched_or_claimed_sessions: i64,
    pub step1_submitted_count: i64,
    pub completed_count: i64,
    pub summary_ready_before_view_count: i64,
    pub doctor_viewed_count: i64,
    pub subjective_copied_count: i64,
    pub red_flag_sessions_count: i64,
    pub avg_fill_seconds: Option<f64>,
    pub waiting_median_minutes: Option<f64>,
    pub with_intake_consult: ConsultDurationStats,
    pub without_intake_consult: ConsultDurationStats,
}

#[async_trait]
pub trait StaffDataStore: Send + Sync {
    async fn list_board(&self, visit_date: NaiveDate) -> Result<StaffBoardData, String>;
    async fn compute_metrics(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
    ) -> Result<IntakeMetrics, String>;

    async fn get_session_detail(
        &self,
        _session_id: Uuid,
    ) -> Result<Option<StaffSessionDetail>, String> {
        Ok(None)
    }

    async fn mark_session_viewed(
        &self,
        _session_id: Uuid,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackRequestRow {
    pub id: Uuid,
    pub session_id: Option<Uuid>,
    pub visit_date: NaiveDate,
    pub kcstmr: Option<String>,
    pub masked_name: Option<String>,
    pub has_phone: bool,
    pub channel_used: Option<String>,
    pub status: String,
    pub visit_ended_at: Option<DateTime<Utc>>,
    pub send_after: Option<DateTime<Utc>>,
    pub sent_at: Option<DateTime<Utc>>,
    pub send_error: Option<String>,
    pub rating: Option<i16>,
    pub comment: Option<String>,
    pub rated_at: Option<DateTime<Utc>>,
    pub routed_to: Option<String>,
    pub google_clicked_at: Option<DateTime<Utc>>,
    pub email_sent_at: Option<DateTime<Utc>>,
    pub handle_status: String,
    pub handle_note: Option<String>,
    pub handled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct CreateFeedbackOptIn {
    pub session_id: Uuid,
    pub visit_date: NaiveDate,
    pub kcstmr: Option<String>,
    pub masked_name: Option<String>,
    pub phone: Option<String>,
    pub phone_hash: Option<String>,
    pub kcstmr_hash: Option<String>,
    pub consent_version: String,
    pub consent_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct FeedbackJob {
    pub id: Uuid,
    pub lease_id: Uuid,
    pub visit_date: NaiveDate,
    pub kcstmr: Option<String>,
    pub masked_name: Option<String>,
    pub phone: Option<String>,
    pub phone_hash: Option<String>,
    pub kcstmr_hash: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PublicFeedbackRecord {
    pub id: Uuid,
    pub visit_date: NaiveDate,
    pub kcstmr: Option<String>,
    pub masked_name: Option<String>,
    pub phone_hash: Option<String>,
    pub kcstmr_hash: Option<String>,
    pub status: String,
    pub token_expires_at: Option<DateTime<Utc>>,
    pub rating: Option<i16>,
    pub comment: Option<String>,
    pub rated_at: Option<DateTime<Utc>>,
    pub routed_to: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct FeedbackListFilter {
    pub status: Option<String>,
    pub rating: Option<i16>,
    pub from_date: Option<NaiveDate>,
    pub to_date: Option<NaiveDate>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackSummaryStats {
    pub total_requests: i64,
    pub sent_count: i64,
    pub rated_count: i64,
    pub avg_rating: Option<f64>,
    pub five_star_count: i64,
    pub low_star_count: i64,
    pub open_low_star_count: i64,
    pub line_sent_count: i64,
    pub sms_sent_count: i64,
    pub google_click_count: i64,
    pub star_distribution: [i64; 5],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedbackListResult {
    pub items: Vec<FeedbackRequestRow>,
    pub stats: FeedbackSummaryStats,
}

#[async_trait]
pub trait FeedbackDataStore: Send + Sync {
    async fn upsert_opt_in(&self, input: CreateFeedbackOptIn)
        -> Result<FeedbackRequestRow, String>;

    async fn get_opt_in_by_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<FeedbackRequestRow>, String>;

    async fn sync_kcstmr_by_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        kcstmr_hash: &str,
        masked_name: &str,
    ) -> Result<(), String>;

    async fn schedule_finished_visits(
        &self,
        delay_minutes: i64,
        window_start: (u32, u32),
        window_end: (u32, u32),
        now: DateTime<Utc>,
    ) -> Result<u64, String>;

    async fn claim_due_feedback_job(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackJob>, String>;

    async fn is_opted_out_or_in_cooldown(
        &self,
        phone_hash: Option<&str>,
        kcstmr_hash: Option<&str>,
        min_days_between: i64,
        now: DateTime<Utc>,
    ) -> Result<Option<&'static str>, String>;

    async fn mark_feedback_sent(
        &self,
        id: Uuid,
        lease_id: Uuid,
        channel: &str,
        token_hash: &str,
        token_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, String>;

    async fn mark_feedback_terminal(
        &self,
        id: Uuid,
        lease_id: Uuid,
        status: &str,
        error: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, String>;

    async fn get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PublicFeedbackRecord>, String>;

    async fn submit_rating(
        &self,
        token_hash: &str,
        rating: i16,
        comment: Option<&str>,
        routed_to: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PublicFeedbackRecord>, String>;

    async fn mark_email_sent(&self, id: Uuid, now: DateTime<Utc>) -> Result<(), String>;

    async fn mark_google_clicked(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String>;

    async fn opt_out_by_token_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String>;

    async fn expire_and_purge_feedback(&self, now: DateTime<Utc>) -> Result<(u64, u64), String>;

    async fn list_feedback_for_staff(
        &self,
        filter: &FeedbackListFilter,
    ) -> Result<FeedbackListResult, String>;

    async fn update_feedback_handling(
        &self,
        id: Uuid,
        handle_status: &str,
        handle_note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackRequestRow>, String>;

    async fn schedule_manual_finish(
        &self,
        _session_id: Uuid,
        _delay_minutes: i64,
        _window_start: (u32, u32),
        _window_end: (u32, u32),
        _now: DateTime<Utc>,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

#[async_trait]
pub trait SettingsStore: Send + Sync {
    async fn load_settings(&self) -> Result<HashMap<String, Value>, String>;
    async fn save_setting(&self, key: &str, value: &Value) -> Result<(), String>;
}
