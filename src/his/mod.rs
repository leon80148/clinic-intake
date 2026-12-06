pub mod http_bridge;
pub mod standalone;
pub mod vision_pg;

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

use crate::db::{ConsultDurationStats, RegisteredPatientMatch};
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::types::IntakeIdentifyMethod;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HisMode {
    #[default]
    Standalone,
    Http,
    VisionPg,
}

impl HisMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "vision_pg" | "vision" | "pg" => Self::VisionPg,
            "http" | "bridge" | "rest" => Self::Http,
            "standalone" | "none" | "" => Self::Standalone,
            _ => Self::Standalone,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::Http => "http",
            Self::VisionPg => "vision_pg",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HisQueueEntry {
    pub patient_key: String,
    pub queue_no: String,
    pub full_name: String,
    pub visit_status: String,
    pub visit_status_raw: String,
    pub reg_time: String,
    pub consult_start_time: Option<String>,
    pub consult_end_time: Option<String>,
    pub room: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HisVisitStats {
    pub total_visits: i64,
    pub waiting_median_minutes: Option<f64>,
    pub with_intake_consult: ConsultDurationStats,
    pub without_intake_consult: ConsultDurationStats,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HisHealthCheck {
    pub ok: bool,
    pub mode: String,
    pub detail: String,
}

pub fn normalize_roc_or_iso_date_to_roc(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(d) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return Some(crate::roc_date::naive_date_to_roc(d));
    }
    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if (6..=7).contains(&digits.len()) {
        return Some(format!("{digits:0>7}"));
    }
    None
}

pub fn percentile_linear(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let pos = q.clamp(0.0, 1.0) * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    Some(sorted[lo] + (sorted[hi] - sorted[lo]) * frac)
}

pub fn compute_duration_stats(mut values: Vec<f64>) -> ConsultDurationStats {
    if values.is_empty() {
        return ConsultDurationStats::default();
    }
    values.sort_by(|a, b| a.total_cmp(b));
    let sum: f64 = values.iter().sum();
    ConsultDurationStats {
        count: values.len() as i64,
        median_minutes: percentile_linear(&values, 0.5),
        p75_minutes: percentile_linear(&values, 0.75),
        avg_minutes: Some(sum / values.len() as f64),
    }
}

/// Read-only abstraction over any Clinic HIS (standalone, generic HTTP Bridge, or Vision PostgreSQL).
#[async_trait]
pub trait HisAdapter: Send + Sync {
    fn mode(&self) -> HisMode;

    fn supports_registration_lookup(&self) -> bool {
        self.mode() != HisMode::Standalone
    }

    fn supports_queue(&self) -> bool {
        self.mode() != HisMode::Standalone
    }

    async fn check_connection(&self) -> HisHealthCheck;

    #[allow(clippy::too_many_arguments)]
    async fn find_today_registered_matches(
        &self,
        visit_date: NaiveDate,
        today_roc: &str,
        birth_iso: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String>;

    async fn list_today_registered_patients(
        &self,
        visit_date: NaiveDate,
        today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String>;

    async fn list_today_queue(&self, visit_date: NaiveDate) -> Result<Vec<HisQueueEntry>, String>;

    async fn get_patient_name(&self, patient_key: &str) -> Result<Option<String>, String>;

    async fn get_patient_mobile(&self, patient_key: &str) -> Result<Option<String>, String>;

    async fn get_patient_history(
        &self,
        patient_key: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String>;

    async fn get_recent_visits(
        &self,
        patient_key: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String>;

    async fn find_visit_ended_at(
        &self,
        visit_date: NaiveDate,
        patient_key: &str,
    ) -> Result<Option<DateTime<Utc>>, String>;

    async fn get_visit_stats(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
        intake_keys: &HashSet<(NaiveDate, String)>,
    ) -> Result<Option<HisVisitStats>, String>;
}

#[allow(dead_code)]
fn _keep_hashmap_import(_: HashMap<String, String>) {}
