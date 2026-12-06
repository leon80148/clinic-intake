use std::collections::HashSet;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;

use crate::db::{ConsultDurationStats, RegisteredPatientMatch};
use crate::his::{
    compute_duration_stats, normalize_roc_or_iso_date_to_roc, HisAdapter, HisHealthCheck, HisMode,
    HisQueueEntry, HisVisitStats,
};
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::security::normalize_tw_mobile;
use crate::types::IntakeIdentifyMethod;

/// Generic HTTP/REST Bridge adapter for integrating any clinic HIS without touching core code.
pub struct HttpHisAdapter {
    http: reqwest::Client,
    base_url: String,
    api_key: String,
    timeout: Duration,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeHealthPayload {
    #[serde(default = "default_true")]
    ok: bool,
    detail: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgePatientItem {
    patient_key: String,
    patient_name: String,
    #[serde(default)]
    gender: String,
    birth_roc: Option<String>,
    birth_date: Option<String>,
    #[serde(default)]
    id_last4: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgePatientsEnvelope {
    #[serde(default)]
    patients: Vec<BridgePatientItem>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeQueueItem {
    patient_key: String,
    #[serde(default)]
    queue_no: String,
    #[serde(default)]
    full_name: String,
    #[serde(default = "default_other")]
    visit_status: String,
    #[serde(default)]
    visit_status_raw: String,
    #[serde(default)]
    reg_time: String,
    consult_start_time: Option<String>,
    consult_end_time: Option<String>,
    room: Option<String>,
}

fn default_other() -> String {
    "other".to_string()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeQueueEnvelope {
    #[serde(default)]
    queue: Vec<BridgeQueueItem>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct BridgeVisitInput {
    #[serde(default)]
    diagnoses: Vec<String>,
    #[serde(default)]
    medications: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct BridgeHistoryInput {
    age_years: Option<i32>,
    #[serde(default)]
    gender: String,
    #[serde(default)]
    visit_count_last_12_months: i32,
    last_visit_days_ago: Option<i64>,
    #[serde(default)]
    recent_diagnoses: Vec<String>,
    #[serde(default)]
    active_medications: Vec<String>,
    #[serde(default)]
    abnormal_lab_hints: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct BridgePatientContext {
    name: Option<String>,
    mobile: Option<String>,
    history: Option<BridgeHistoryInput>,
    #[serde(default)]
    recent_visits: Vec<BridgeVisitInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeVisitEndedResponse {
    ended_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeVisitDurationEntry {
    date: String,
    patient_key: String,
    consult_minutes: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BridgeMetricsResponse {
    #[serde(default)]
    total_visits: i64,
    waiting_median_minutes: Option<f64>,
    with_intake_consult: Option<ConsultDurationStats>,
    without_intake_consult: Option<ConsultDurationStats>,
    #[serde(default)]
    visits: Vec<BridgeVisitDurationEntry>,
}

impl HttpHisAdapter {
    pub fn new(base_url: String, api_key: String, timeout_ms: u64) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.trim().trim_end_matches('/').to_string(),
            api_key: api_key.trim().to_string(),
            timeout: Duration::from_millis(timeout_ms.clamp(500, 15000)),
        }
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let req = req.timeout(self.timeout);
        if self.api_key.is_empty() {
            req
        } else {
            req.bearer_auth(&self.api_key)
        }
    }

    fn to_match(item: BridgePatientItem) -> RegisteredPatientMatch {
        let birth_roc = item
            .birth_roc
            .as_deref()
            .and_then(normalize_roc_or_iso_date_to_roc)
            .or_else(|| {
                item.birth_date
                    .as_deref()
                    .and_then(normalize_roc_or_iso_date_to_roc)
            })
            .unwrap_or_default();
        RegisteredPatientMatch {
            kcstmr: item.patient_key.trim().to_string(),
            patient_name: item.patient_name.trim().to_string(),
            gender: if item.gender.trim().is_empty() {
                "未知".to_string()
            } else {
                item.gender.trim().to_string()
            },
            birth_roc,
            id_last4: item.id_last4.trim().to_ascii_uppercase(),
        }
    }

    async fn fetch_context(
        &self,
        patient_key: &str,
        before: Option<NaiveDate>,
    ) -> Result<Option<BridgePatientContext>, String> {
        if self.base_url.is_empty() {
            return Err("HIS_BRIDGE_BASE_URL 未設定".into());
        }
        let encoded_key = urlencoding_path_segment(patient_key.trim());
        let mut req = self.apply_auth(self.http.get(format!(
            "{}/v1/patients/{encoded_key}/context",
            self.base_url
        )));
        if let Some(b) = before {
            req = req.query(&[("before", b.format("%Y-%m-%d").to_string())]);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("HIS bridge context request failed: {e}"))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!(
                "HIS bridge context HTTP {}",
                resp.status().as_u16()
            ));
        }
        let ctx: BridgePatientContext = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge context decode failed: {e}"))?;
        Ok(Some(ctx))
    }
}

fn urlencoding_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[async_trait]
impl HisAdapter for HttpHisAdapter {
    fn mode(&self) -> HisMode {
        HisMode::Http
    }

    async fn check_connection(&self) -> HisHealthCheck {
        if self.base_url.is_empty() {
            return HisHealthCheck {
                ok: false,
                mode: self.mode().as_str().to_string(),
                detail: "尚未設定 HIS_BRIDGE_BASE_URL".into(),
            };
        }
        let url = format!("{}/v1/health", self.base_url);
        let resp = match self.apply_auth(self.http.get(url)).send().await {
            Ok(r) => r,
            Err(err) => {
                return HisHealthCheck {
                    ok: false,
                    mode: self.mode().as_str().to_string(),
                    detail: format!("無法連線至 HIS Bridge：{err}"),
                };
            }
        };
        let status = resp.status();
        if !status.is_success() {
            return HisHealthCheck {
                ok: false,
                mode: self.mode().as_str().to_string(),
                detail: format!("HIS Bridge 回應 HTTP {}", status.as_u16()),
            };
        }
        let payload = resp.json::<BridgeHealthPayload>().await.ok();
        let ok = payload.as_ref().is_none_or(|p| p.ok);
        let detail = payload
            .and_then(|p| p.detail)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "HIS Bridge 連線正常".to_string());
        HisHealthCheck {
            ok,
            mode: self.mode().as_str().to_string(),
            detail,
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn find_today_registered_matches(
        &self,
        visit_date: NaiveDate,
        _today_roc: &str,
        birth_iso: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        if self.base_url.is_empty() {
            return Err("HIS_BRIDGE_BASE_URL 未設定".into());
        }
        let url = format!("{}/v1/patients/match", self.base_url);
        let resp = self
            .apply_auth(self.http.get(url).query(&[
                ("date", visit_date.format("%Y-%m-%d").to_string()),
                ("birth", birth_iso.to_string()),
                ("birthRoc", birth_roc.to_string()),
                ("method", method.as_str().to_string()),
                ("value", normalized_identifier.to_string()),
                ("includeCompleted", include_completed.to_string()),
            ]))
            .send()
            .await
            .map_err(|e| format!("HIS bridge match failed: {e}"))?;

        if resp.status().as_u16() == 404 {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(format!("HIS bridge match HTTP {}", resp.status().as_u16()));
        }
        let env: BridgePatientsEnvelope = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge match decode failed: {e}"))?;
        Ok(env.patients.into_iter().map(Self::to_match).collect())
    }

    async fn list_today_registered_patients(
        &self,
        visit_date: NaiveDate,
        _today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        if self.base_url.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/v1/patients/today", self.base_url);
        let resp = self
            .apply_auth(
                self.http
                    .get(url)
                    .query(&[("date", visit_date.format("%Y-%m-%d").to_string())]),
            )
            .send()
            .await
            .map_err(|e| format!("HIS bridge today patients failed: {e}"))?;
        if matches!(resp.status().as_u16(), 404 | 501) {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(format!(
                "HIS bridge today patients HTTP {}",
                resp.status().as_u16()
            ));
        }
        let env: BridgePatientsEnvelope = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge today patients decode failed: {e}"))?;
        Ok(env.patients.into_iter().map(Self::to_match).collect())
    }

    async fn list_today_queue(&self, visit_date: NaiveDate) -> Result<Vec<HisQueueEntry>, String> {
        if self.base_url.is_empty() {
            return Ok(Vec::new());
        }
        let url = format!("{}/v1/queue/today", self.base_url);
        let resp = self
            .apply_auth(
                self.http
                    .get(url)
                    .query(&[("date", visit_date.format("%Y-%m-%d").to_string())]),
            )
            .send()
            .await
            .map_err(|e| format!("HIS bridge queue failed: {e}"))?;
        if matches!(resp.status().as_u16(), 404 | 501) {
            return Ok(Vec::new());
        }
        if !resp.status().is_success() {
            return Err(format!("HIS bridge queue HTTP {}", resp.status().as_u16()));
        }
        let env: BridgeQueueEnvelope = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge queue decode failed: {e}"))?;
        Ok(env
            .queue
            .into_iter()
            .map(|q| HisQueueEntry {
                patient_key: q.patient_key.trim().to_string(),
                queue_no: q.queue_no,
                full_name: q.full_name,
                visit_status: q.visit_status,
                visit_status_raw: q.visit_status_raw,
                reg_time: q.reg_time,
                consult_start_time: q.consult_start_time,
                consult_end_time: q.consult_end_time,
                room: q.room,
            })
            .collect())
    }

    async fn get_patient_name(&self, patient_key: &str) -> Result<Option<String>, String> {
        let Some(ctx) = self.fetch_context(patient_key, None).await? else {
            return Ok(None);
        };
        Ok(ctx
            .name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    async fn get_patient_mobile(&self, patient_key: &str) -> Result<Option<String>, String> {
        let Some(ctx) = self.fetch_context(patient_key, None).await? else {
            return Ok(None);
        };
        Ok(ctx.mobile.and_then(|m| normalize_tw_mobile(&m)))
    }

    async fn get_patient_history(
        &self,
        patient_key: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        let Some(ctx) = self.fetch_context(patient_key, None).await? else {
            return Ok(None);
        };
        let Some(h) = ctx.history else {
            return Ok(None);
        };
        Ok(Some(RawPatientHistoryForIntake {
            age_years: h.age_years,
            gender: if h.gender.trim().is_empty() {
                "未知".to_string()
            } else {
                h.gender.trim().to_string()
            },
            visit_count_last_12_months: h.visit_count_last_12_months,
            last_visit_days_ago: h.last_visit_days_ago,
            recent_diagnoses: h.recent_diagnoses,
            active_medications: h.active_medications,
            abnormal_lab_hints: h.abnormal_lab_hints,
            recent_visits: Vec::new(),
        }))
    }

    async fn get_recent_visits(
        &self,
        patient_key: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        let Some(ctx) = self.fetch_context(patient_key, Some(before)).await? else {
            return Ok(Vec::new());
        };
        Ok(ctx
            .recent_visits
            .into_iter()
            .map(|v| IntakeVisit {
                diagnoses: v.diagnoses,
                medications: v.medications,
            })
            .collect())
    }

    async fn find_visit_ended_at(
        &self,
        visit_date: NaiveDate,
        patient_key: &str,
    ) -> Result<Option<DateTime<Utc>>, String> {
        if self.base_url.is_empty() {
            return Ok(None);
        }
        let url = format!("{}/v1/visits/ended", self.base_url);
        let resp = self
            .apply_auth(self.http.get(url).query(&[
                ("date", visit_date.format("%Y-%m-%d").to_string()),
                ("patientKey", patient_key.trim().to_string()),
            ]))
            .send()
            .await
            .map_err(|e| format!("HIS bridge visit ended failed: {e}"))?;
        if matches!(resp.status().as_u16(), 404 | 501) {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!(
                "HIS bridge visit ended HTTP {}",
                resp.status().as_u16()
            ));
        }
        let payload: BridgeVisitEndedResponse = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge visit ended decode failed: {e}"))?;
        Ok(payload.ended_at)
    }

    async fn get_visit_stats(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
        intake_keys: &HashSet<(NaiveDate, String)>,
    ) -> Result<Option<HisVisitStats>, String> {
        if self.base_url.is_empty() {
            return Ok(None);
        }
        let url = format!("{}/v1/metrics/visits", self.base_url);
        let resp = self
            .apply_auth(self.http.get(url).query(&[
                ("from", from_date.format("%Y-%m-%d").to_string()),
                ("to", to_date.format("%Y-%m-%d").to_string()),
            ]))
            .send()
            .await
            .map_err(|e| format!("HIS bridge metrics failed: {e}"))?;
        if matches!(resp.status().as_u16(), 404 | 501) {
            return Ok(None);
        }
        if !resp.status().is_success() {
            return Err(format!(
                "HIS bridge metrics HTTP {}",
                resp.status().as_u16()
            ));
        }
        let payload: BridgeMetricsResponse = resp
            .json()
            .await
            .map_err(|e| format!("HIS bridge metrics decode failed: {e}"))?;

        let (with_intake_consult, without_intake_consult) = if let (Some(w), Some(wo)) =
            (payload.with_intake_consult, payload.without_intake_consult)
        {
            (w, wo)
        } else {
            let mut with_vals = Vec::new();
            let mut without_vals = Vec::new();
            for v in payload.visits {
                if v.consult_minutes < 0.0 || v.consult_minutes > 60.0 {
                    continue;
                }
                let Ok(d) = NaiveDate::parse_from_str(v.date.trim(), "%Y-%m-%d") else {
                    continue;
                };
                if intake_keys.contains(&(d, v.patient_key.trim().to_string())) {
                    with_vals.push(v.consult_minutes);
                } else {
                    without_vals.push(v.consult_minutes);
                }
            }
            (
                compute_duration_stats(with_vals),
                compute_duration_stats(without_vals),
            )
        };

        Ok(Some(HisVisitStats {
            total_visits: payload.total_visits,
            waiting_median_minutes: payload.waiting_median_minutes,
            with_intake_consult,
            without_intake_consult,
        }))
    }
}
