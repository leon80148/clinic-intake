use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;
use uuid::Uuid;

use clinic_intake::ai::llm_client::{DynamicLlmClient, LlmClient, LlmJsonOutput};
use clinic_intake::config::ServerConfig;
use clinic_intake::db::{
    ConsultDurationStats, CreateFeedbackOptIn, CreateSessionInput, FeedbackDataStore, FeedbackJob,
    FeedbackListFilter, FeedbackListResult, FeedbackRequestRow, FeedbackSummaryStats,
    IdentityPatch, IntakeDataStore, IntakeMetrics, PublicFeedbackRecord, RegisteredPatientMatch,
    SettingsStore, StaffBoardData, StaffBoardPatient, StaffDataStore, StoredIntakeSession,
};
use clinic_intake::feedback::compute_send_after;
use clinic_intake::feedback::line_gateway::{
    DynamicLineGatewayClient, LineGatewayClient, LineQuotaInfo, LineSendOutcome,
};
use clinic_intake::feedback::mailer::{
    format_alert_email, DynamicSmtpMailer, FeedbackAlertEmail, FeedbackMailer,
};
use clinic_intake::feedback::sms::{DynamicSmsSender, SmsSender};
use clinic_intake::feedback::worker::run_feedback_tick;
use clinic_intake::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use clinic_intake::routes::{build_router, AppState};
use clinic_intake::security::{mask_mobile, normalize_tw_mobile, sha256_hex};
use clinic_intake::settings::RuntimeSettings;
use clinic_intake::staff::auth::{
    compute_trusted_proxy_signature, hash_password, StaffRole, STAFF_PROXY_ROLE_HEADER,
    STAFF_PROXY_SIGNATURE_HEADER, STAFF_PROXY_TIMESTAMP_HEADER, STAFF_PROXY_USER_HEADER,
};
use clinic_intake::staff::routes::{build_staff_router, StaffAppState};
use clinic_intake::types::{
    IntakeIdentifyMethod, IntakeObjectiveSummary, IntakeRedFlag, IntakeSessionStatus,
    IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question, IntakeStep2Source,
};

#[derive(Default)]
struct MockStore {
    sessions: Mutex<HashMap<Uuid, StoredIntakeSession>>,
    registered: Mutex<Vec<RegisteredPatientMatch>>,
    mobiles: Mutex<HashMap<String, String>>,
    audits: Mutex<Vec<String>>,
    audit_entries: Mutex<Vec<(String, Value)>>,
    board_patients: Mutex<Vec<StaffBoardPatient>>,
    feedbacks: Mutex<Vec<FeedbackRowInternal>>,
    opt_outs: Mutex<HashSet<String>>,
    finished_kcstmrs: Mutex<HashMap<String, DateTime<Utc>>>,
    settings: Mutex<HashMap<String, Value>>,
}

#[derive(Clone)]
struct FeedbackRowInternal {
    row: FeedbackRequestRow,
    phone: Option<String>,
    phone_hash: Option<String>,
    kcstmr_hash: Option<String>,
    token_hash: Option<String>,
    token_expires_at: Option<DateTime<Utc>>,
    lease_id: Option<Uuid>,
}

#[async_trait]
impl IntakeDataStore for MockStore {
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
        Ok(self
            .registered
            .lock()
            .unwrap()
            .iter()
            .filter(|p| {
                p.birth_roc == birth_roc
                    && match method {
                        IntakeIdentifyMethod::IdLast4 => p.id_last4 == normalized_identifier,
                        IntakeIdentifyMethod::Name => p.patient_name == normalized_identifier,
                    }
            })
            .cloned()
            .collect())
    }

    async fn get_patient_history(
        &self,
        _kcstmr: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        Ok(None)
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
        _session_id: Uuid,
        _patch: IdentityPatch,
    ) -> Result<Option<StoredIntakeSession>, String> {
        Ok(None)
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
        let s = map.get_mut(&session_id).ok_or("missing session")?;
        s.step1 = Some(step1.clone());
        s.red_flags = red_flags.to_vec();
        s.step2_source = Some(step2_source.clone());
        s.step2_questions = step2_questions.to_vec();
        s.status = status.clone();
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
        let s = map.get_mut(&session_id).ok_or("missing session")?;
        s.step2_answers = step2_answers.to_vec();
        if let Some(src) = step2_source {
            s.step2_source = Some(src.clone());
        }
        s.red_flags = red_flags.to_vec();
        s.status = status.clone();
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
        let s = map.get_mut(&session_id).ok_or("missing session")?;
        s.status = status.clone();
        s.summary = summary.cloned();
        s.summary_model = model.map(ToString::to_string);
        s.summary_prompt_ver = prompt_ver.map(ToString::to_string);
        s.summary_error = error.map(ToString::to_string);
        Ok(())
    }

    async fn write_audit_log(
        &self,
        _session_id: Option<Uuid>,
        event_type: &str,
        _actor_type: &str,
        meta: Value,
    ) -> Result<(), String> {
        self.audits.lock().unwrap().push(event_type.to_string());
        self.audit_entries
            .lock()
            .unwrap()
            .push((event_type.to_string(), meta));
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
        Ok(self.registered.lock().unwrap().clone())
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

    async fn get_patient_mobile(&self, kcstmr: &str) -> Result<Option<String>, String> {
        Ok(self.mobiles.lock().unwrap().get(kcstmr).cloned())
    }
}

#[async_trait]
impl StaffDataStore for MockStore {
    async fn list_board(&self, visit_date: NaiveDate) -> Result<StaffBoardData, String> {
        Ok(StaffBoardData {
            visit_date: visit_date.format("%Y-%m-%d").to_string(),
            his_mode: "vision_pg".into(),
            patients: self.board_patients.lock().unwrap().clone(),
            unmatched_sessions: Vec::new(),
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
            total_visits: 100,
            with_intake_consult: ConsultDurationStats {
                count: 40,
                median_minutes: Some(1.5),
                p75_minutes: Some(2.2),
                avg_minutes: Some(1.6),
            },
            without_intake_consult: ConsultDurationStats {
                count: 60,
                median_minutes: Some(2.4),
                p75_minutes: Some(3.8),
                avg_minutes: Some(2.6),
            },
            ..Default::default()
        })
    }
}

#[async_trait]
impl FeedbackDataStore for MockStore {
    async fn upsert_opt_in(
        &self,
        input: CreateFeedbackOptIn,
    ) -> Result<FeedbackRequestRow, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let now = input.consent_at;
        let row = FeedbackRequestRow {
            id: Uuid::new_v4(),
            session_id: Some(input.session_id),
            visit_date: input.visit_date,
            kcstmr: input.kcstmr.clone(),
            masked_name: input.masked_name.clone(),
            has_phone: input.phone.is_some(),
            channel_used: None,
            status: "waiting_visit".into(),
            visit_ended_at: None,
            send_after: None,
            sent_at: None,
            send_error: None,
            rating: None,
            comment: None,
            rated_at: None,
            routed_to: None,
            google_clicked_at: None,
            email_sent_at: None,
            handle_status: "open".into(),
            handle_note: None,
            handled_at: None,
            created_at: now,
            updated_at: now,
        };
        list.push(FeedbackRowInternal {
            row: row.clone(),
            phone: input.phone,
            phone_hash: input.phone_hash,
            kcstmr_hash: input.kcstmr_hash,
            token_hash: None,
            token_expires_at: None,
            lease_id: None,
        });
        Ok(row)
    }

    async fn get_opt_in_by_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        Ok(self
            .feedbacks
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.row.session_id == Some(session_id))
            .map(|r| r.row.clone()))
    }

    async fn sync_kcstmr_by_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        kcstmr_hash: &str,
        masked_name: &str,
    ) -> Result<(), String> {
        let mut list = self.feedbacks.lock().unwrap();
        if let Some(item) = list
            .iter_mut()
            .find(|r| r.row.session_id == Some(session_id))
        {
            item.row.kcstmr = Some(kcstmr.to_string());
            item.kcstmr_hash = Some(kcstmr_hash.to_string());
            if item.row.masked_name.is_none() {
                item.row.masked_name = Some(masked_name.to_string());
            }
        }
        Ok(())
    }

    async fn schedule_finished_visits(
        &self,
        delay_minutes: i64,
        window_start: (u32, u32),
        window_end: (u32, u32),
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let finished = self.finished_kcstmrs.lock().unwrap().clone();
        let mut list = self.feedbacks.lock().unwrap();
        let mut count = 0;
        for item in list.iter_mut() {
            if item.row.status == "waiting_visit" {
                if let Some(ref k) = item.row.kcstmr {
                    if let Some(&ended) = finished.get(k) {
                        item.row.status = "scheduled".into();
                        item.row.visit_ended_at = Some(ended);
                        item.row.send_after = Some(compute_send_after(
                            ended,
                            delay_minutes,
                            window_start,
                            window_end,
                        ));
                        item.row.updated_at = now;
                        count += 1;
                    }
                }
            }
        }
        Ok(count)
    }

    async fn claim_due_feedback_job(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackJob>, String> {
        let mut list = self.feedbacks.lock().unwrap();
        for item in list.iter_mut() {
            if item.row.status == "scheduled" && item.row.send_after.is_some_and(|s| s <= now) {
                let lease = Uuid::new_v4();
                item.row.status = "sending".into();
                item.lease_id = Some(lease);
                return Ok(Some(FeedbackJob {
                    id: item.row.id,
                    lease_id: lease,
                    visit_date: item.row.visit_date,
                    kcstmr: item.row.kcstmr.clone(),
                    masked_name: item.row.masked_name.clone(),
                    phone: item.phone.clone(),
                    phone_hash: item.phone_hash.clone(),
                    kcstmr_hash: item.kcstmr_hash.clone(),
                }));
            }
        }
        Ok(None)
    }

    async fn is_opted_out_or_in_cooldown(
        &self,
        phone_hash: Option<&str>,
        kcstmr_hash: Option<&str>,
        min_days_between: i64,
        now: DateTime<Utc>,
    ) -> Result<Option<&'static str>, String> {
        let opt = self.opt_outs.lock().unwrap();
        for h in [phone_hash, kcstmr_hash].into_iter().flatten() {
            if opt.contains(h) {
                return Ok(Some("opted_out"));
            }
        }
        let cutoff = now - Duration::days(min_days_between);
        let list = self.feedbacks.lock().unwrap();
        let hit = list.iter().any(|r| {
            r.row.sent_at.is_some_and(|s| s > cutoff)
                && ((phone_hash.is_some() && r.phone_hash.as_deref() == phone_hash)
                    || (kcstmr_hash.is_some() && r.kcstmr_hash.as_deref() == kcstmr_hash))
        });
        Ok(hit.then_some("skipped_cooldown"))
    }

    async fn mark_feedback_sent(
        &self,
        id: Uuid,
        lease_id: Uuid,
        channel: &str,
        token_hash: &str,
        token_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list
            .iter_mut()
            .find(|r| r.row.id == id && r.lease_id == Some(lease_id))
        else {
            return Ok(false);
        };
        item.row.status = "sent".into();
        item.row.channel_used = Some(channel.into());
        item.row.sent_at = Some(now);
        item.row.updated_at = now;
        item.token_hash = Some(token_hash.into());
        item.token_expires_at = Some(token_expires_at);
        item.lease_id = None;
        Ok(true)
    }

    async fn mark_feedback_terminal(
        &self,
        id: Uuid,
        lease_id: Uuid,
        status: &str,
        error: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list
            .iter_mut()
            .find(|r| r.row.id == id && r.lease_id == Some(lease_id))
        else {
            return Ok(false);
        };
        item.row.status = status.into();
        item.row.send_error = error.map(ToString::to_string);
        item.row.updated_at = now;
        item.lease_id = None;
        Ok(true)
    }

    async fn get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        Ok(self
            .feedbacks
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.token_hash.as_deref() == Some(token_hash))
            .map(|item| PublicFeedbackRecord {
                id: item.row.id,
                visit_date: item.row.visit_date,
                kcstmr: item.row.kcstmr.clone(),
                masked_name: item.row.masked_name.clone(),
                phone_hash: item.phone_hash.clone(),
                kcstmr_hash: item.kcstmr_hash.clone(),
                status: item.row.status.clone(),
                token_expires_at: item.token_expires_at,
                rating: item.row.rating,
                comment: item.row.comment.clone(),
                rated_at: item.row.rated_at,
                routed_to: item.row.routed_to.clone(),
            }))
    }

    async fn submit_rating(
        &self,
        token_hash: &str,
        rating: i16,
        comment: Option<&str>,
        routed_to: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list.iter_mut().find(|r| {
            r.token_hash.as_deref() == Some(token_hash)
                && r.row.rated_at.is_none()
                && r.row.status == "sent"
                && r.token_expires_at.is_some_and(|e| e > now)
        }) else {
            return Ok(None);
        };
        item.row.rating = Some(rating);
        item.row.comment = comment.map(ToString::to_string);
        item.row.routed_to = Some(routed_to.into());
        item.row.rated_at = Some(now);
        item.row.status = "rated".into();
        item.row.updated_at = now;
        Ok(Some(PublicFeedbackRecord {
            id: item.row.id,
            visit_date: item.row.visit_date,
            kcstmr: item.row.kcstmr.clone(),
            masked_name: item.row.masked_name.clone(),
            phone_hash: item.phone_hash.clone(),
            kcstmr_hash: item.kcstmr_hash.clone(),
            status: item.row.status.clone(),
            token_expires_at: item.token_expires_at,
            rating: item.row.rating,
            comment: item.row.comment.clone(),
            rated_at: item.row.rated_at,
            routed_to: item.row.routed_to.clone(),
        }))
    }

    async fn mark_email_sent(&self, id: Uuid, now: DateTime<Utc>) -> Result<(), String> {
        let mut list = self.feedbacks.lock().unwrap();
        if let Some(item) = list.iter_mut().find(|r| r.row.id == id) {
            item.row.email_sent_at = Some(now);
        }
        Ok(())
    }

    async fn mark_google_clicked(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list
            .iter_mut()
            .find(|r| r.token_hash.as_deref() == Some(token_hash))
        else {
            return Ok(false);
        };
        item.row.google_clicked_at = Some(now);
        Ok(true)
    }

    async fn opt_out_by_token_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list
            .iter_mut()
            .find(|r| r.token_hash.as_deref() == Some(token_hash))
        else {
            return Ok(false);
        };
        let mut opt = self.opt_outs.lock().unwrap();
        for h in [item.phone_hash.as_ref(), item.kcstmr_hash.as_ref()]
            .into_iter()
            .flatten()
        {
            opt.insert(h.clone());
        }
        item.row.status = "opted_out".into();
        item.row.updated_at = now;
        Ok(true)
    }

    async fn expire_and_purge_feedback(&self, now: DateTime<Utc>) -> Result<(u64, u64), String> {
        let mut list = self.feedbacks.lock().unwrap();
        let mut exp = 0;
        let mut purged = 0;
        let purge_cutoff = now - Duration::days(14);
        for item in list.iter_mut() {
            if item.row.status == "sent" && item.token_expires_at.is_some_and(|e| e <= now) {
                item.row.status = "expired".into();
                item.row.updated_at = now;
                exp += 1;
            }
            if item.phone.is_some()
                && item.row.updated_at < purge_cutoff
                && matches!(
                    item.row.status.as_str(),
                    "rated" | "expired" | "failed" | "opted_out" | "skipped_cooldown"
                )
            {
                item.phone = None;
                item.row.has_phone = false;
                purged += 1;
            }
        }
        Ok((exp, purged))
    }

    async fn list_feedback_for_staff(
        &self,
        _filter: &FeedbackListFilter,
    ) -> Result<FeedbackListResult, String> {
        let items: Vec<FeedbackRequestRow> = self
            .feedbacks
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.row.clone())
            .collect();
        Ok(FeedbackListResult {
            items,
            stats: FeedbackSummaryStats::default(),
        })
    }

    async fn update_feedback_handling(
        &self,
        id: Uuid,
        handle_status: &str,
        handle_note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        let mut list = self.feedbacks.lock().unwrap();
        let Some(item) = list.iter_mut().find(|r| r.row.id == id) else {
            return Ok(None);
        };
        item.row.handle_status = handle_status.into();
        item.row.handle_note = handle_note.map(ToString::to_string);
        item.row.handled_at = Some(now);
        item.row.updated_at = now;
        Ok(Some(item.row.clone()))
    }
}

struct MockLlm;
#[async_trait]
impl LlmClient for MockLlm {
    fn is_configured(&self) -> bool {
        true
    }
    async fn call_json(
        &self,
        sys: &str,
        user: &str,
        _timeout_ms: u64,
        _temperature: f32,
    ) -> Result<LlmJsonOutput, String> {
        if sys.contains("病歷整理助理") || user.contains("deIdentifiedHistory") {
            Ok(LlmJsonOutput {
                data: json!({
                    "chiefComplaintSummary": "AI 摘要：咳嗽 2–3 天",
                    "homeMeasurementsSummary": "未填寫",
                    "medicationAndChangesSummary": "規律服藥",
                    "patientTopQuestion": null,
                    "historyContextBullets": [],
                    "historyGapsToAsk": [],
                    "subjectiveDraftText": "[診前問卷] AI 摘要"
                }),
                model: "mock-ai".into(),
            })
        } else {
            Ok(LlmJsonOutput {
                data: json!({
                    "questions": [{
                        "id": "q1",
                        "prompt": "咳嗽有痰嗎？",
                        "type": "single_choice",
                        "options": ["乾咳", "有痰"]
                    }]
                }),
                model: "mock-ai".into(),
            })
        }
    }
}

struct MockLineGateway {
    configured: bool,
    bound_mrns: HashSet<String>,
    sent: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl LineGatewayClient for MockLineGateway {
    fn is_configured(&self) -> bool {
        self.configured
    }

    async fn check_line_status(&self, mrns: &[String]) -> Result<HashMap<String, bool>, String> {
        Ok(mrns
            .iter()
            .map(|m| (m.clone(), self.bound_mrns.contains(m)))
            .collect())
    }

    async fn send_text(&self, mrn: &str, text: &str, _request_id: &str) -> LineSendOutcome {
        if self.bound_mrns.contains(mrn) {
            self.sent.lock().unwrap().push((mrn.into(), text.into()));
            LineSendOutcome::Sent
        } else {
            LineSendOutcome::NotBound
        }
    }

    async fn get_quota(&self) -> Result<Option<LineQuotaInfo>, String> {
        Ok(Some(LineQuotaInfo {
            r#type: Some("limited".into()),
            value: Some(8000),
            used: Some(10),
            remaining: Some(7990),
            consumption_rate: Some(0.001),
            reset_date: Some("2026-12-31".into()),
        }))
    }
}

#[derive(Default)]
struct MockSms {
    configured: bool,
    sent: Mutex<Vec<(String, String)>>,
}

#[async_trait]
impl SmsSender for MockSms {
    fn is_configured(&self) -> bool {
        self.configured
    }

    async fn send_sms(&self, phone: &str, message: &str) -> Result<String, String> {
        self.sent
            .lock()
            .unwrap()
            .push((phone.into(), message.into()));
        Ok("sms-ok".into())
    }
}

#[derive(Default)]
struct MockMailer {
    configured: bool,
    sent: Mutex<Vec<FeedbackAlertEmail>>,
}

#[async_trait]
impl FeedbackMailer for MockMailer {
    fn is_configured(&self) -> bool {
        self.configured
    }

    async fn send_low_rating_alert(&self, alert: &FeedbackAlertEmail) -> Result<(), String> {
        self.sent.lock().unwrap().push(alert.clone());
        Ok(())
    }
}

async fn json_resp(res: axum::response::Response) -> (StatusCode, Value) {
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, val)
}

#[test]
fn phone_normalization_and_send_window_work() {
    assert_eq!(
        normalize_tw_mobile("0912-345-678").as_deref(),
        Some("0912345678")
    );
    assert_eq!(
        normalize_tw_mobile("+886 912 345 678").as_deref(),
        Some("0912345678")
    );
    assert_eq!(normalize_tw_mobile("05-2775367"), None);
    assert_eq!(mask_mobile("0912345678"), "0912***678");

    // 20:45 Taipei (12:45 UTC) + 30 min = 21:15 Taipei -> clamps to next day 09:00 Taipei (01:00 UTC)
    let late = Utc.with_ymd_and_hms(2026, 12, 5, 12, 45, 0).unwrap();
    let next_morning = compute_send_after(late, 30, (9, 0), (21, 0));
    assert_eq!(
        next_morning,
        Utc.with_ymd_and_hms(2026, 12, 6, 1, 0, 0).unwrap()
    );

    // 08:10 Taipei (00:10 UTC) + 30 min = 08:40 Taipei -> clamps to same day 09:00 Taipei (01:00 UTC)
    let early = Utc.with_ymd_and_hms(2026, 12, 5, 0, 10, 0).unwrap();
    let same_morning = compute_send_after(early, 30, (9, 0), (21, 0));
    assert_eq!(
        same_morning,
        Utc.with_ymd_and_hms(2026, 12, 5, 1, 0, 0).unwrap()
    );

    // 14:00 Taipei (06:00 UTC) + 30 min = 14:30 Taipei (06:30 UTC)
    let midday = Utc.with_ymd_and_hms(2026, 12, 5, 6, 0, 0).unwrap();
    assert_eq!(
        compute_send_after(midday, 30, (9, 0), (21, 0)),
        Utc.with_ymd_and_hms(2026, 12, 5, 6, 30, 0).unwrap()
    );
}

#[tokio::test]
async fn step1_saves_instant_deterministic_summary_and_step2_upgrades_to_ai() {
    let store = Arc::new(MockStore::default());
    store
        .registered
        .lock()
        .unwrap()
        .push(RegisteredPatientMatch {
            kcstmr: "0000123".into(),
            patient_name: "王小明".into(),
            gender: "男".into(),
            birth_roc: "0600101".into(),
            id_last4: "4321".into(),
        });
    let mut cfg = ServerConfig::for_test();
    cfg.feedback.enabled = false;
    let mut state_inner = Arc::try_unwrap(AppState::with_all(
        cfg,
        store.clone(),
        Arc::new(MockLlm),
        Arc::new(MockLlm),
        Some(store.clone()),
        Arc::new(MockLineGateway {
            configured: false,
            bound_mrns: HashSet::new(),
            sent: Mutex::new(Vec::new()),
        }),
        Arc::new(MockMailer::default()),
    ))
    .ok()
    .unwrap();
    state_inner.sync_summary_in_tests = true;
    let app = build_router(Arc::new(state_inner), None);

    // 1. Identify by name
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "600101",
                        "identifier": "王小明",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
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

    // 2. Submit Step 1 -> summary_json immediately populated!
    let res = app
        .clone()
        .oneshot(
            Request::post("/api/intake/step1")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(
                    json!({
                        "visitPurposes": ["身體不適／新症狀"],
                        "symptoms": ["咳嗽"],
                        "symptomDuration": "2–3 天",
                        "homeMeasurements": { "skipped": true },
                        "medicationStatus": {
                            "adherence": "regular",
                            "hasSideEffects": false,
                            "hasExternalVisitOrOtc": false
                        },
                        "safetyBackground": { "hasAllergies": "no", "pregnancyOrLactation": "na" },
                        "lifestyleChanges": []
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    {
        let sessions = store.sessions.lock().unwrap();
        let s = sessions.values().next().unwrap();
        assert_eq!(s.status, IntakeSessionStatus::Step2Ready);
        assert_eq!(s.summary_model.as_deref(), Some("deterministic"));
        assert!(s.summary.is_some());
    }

    // 3. Submit Step 2 -> summary upgraded to AI
    let res = app
        .oneshot(
            Request::post("/api/intake/step2")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(
                    json!({ "answers": [], "skipped": true }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let sessions = store.sessions.lock().unwrap();
    let s = sessions.values().next().unwrap();
    assert_eq!(s.status, IntakeSessionStatus::SummaryReady);
    assert_eq!(s.summary_model.as_deref(), Some("mock-ai"));
}

#[tokio::test]
async fn dual_port_isolation_and_staff_rbac_work() {
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.staff.enabled = true;
    cfg.staff.frontdesk_password_hash = hash_password("frontdesk-pass-123").unwrap();
    cfg.staff.admin_password_hash = hash_password("admin-pass-123").unwrap();

    // Patient router MUST return 404 for staff routes
    let patient_app = build_router(
        AppState::new(cfg.clone(), store.clone(), Arc::new(MockLlm)),
        None,
    );
    let r404 = patient_app
        .clone()
        .oneshot(
            Request::get("/api/staff/board")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r404.status(), StatusCode::NOT_FOUND);

    // Staff router checks
    let staff_state =
        StaffAppState::new(cfg, store.clone(), store.clone(), Some(store.clone()), None);
    let staff_app = build_staff_router(staff_state, None);

    // Cloudflare proxy headers rejected with 403
    let r_cf = staff_app
        .clone()
        .oneshot(
            Request::get("/health")
                .header("cf-connecting-ip", "1.2.3.4")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_cf.status(), StatusCode::FORBIDDEN);

    // Unauthenticated board returns 401
    let r_unauth = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/board")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r_unauth.status(), StatusCode::UNAUTHORIZED);

    // Frontdesk login succeeds, can view board & metrics, but CANNOT access /api/staff/feedback (403)
    let login_fd = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "frontdesk", "password": "frontdesk-pass-123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_fd.status(), StatusCode::OK);
    let fd_cookie = login_fd
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let fd_board = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/board")
                .header(header::COOKIE, &fd_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_board.status(), StatusCode::OK);

    let fd_metrics = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/metrics")
                .header(header::COOKIE, &fd_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (m_status, m_json) = json_resp(fd_metrics).await;
    assert_eq!(m_status, StatusCode::OK);
    assert_eq!(m_json["metrics"]["withIntakeConsult"]["medianMinutes"], 1.5);

    let fd_fb = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/feedback")
                .header(header::COOKIE, &fd_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_fb.status(), StatusCode::FORBIDDEN);

    // Admin login accesses feedback
    let login_adm = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "admin", "password": "admin-pass-123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let adm_cookie = login_adm
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let adm_fb = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/feedback")
                .header(header::COOKIE, &adm_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(adm_fb.status(), StatusCode::OK);
}

#[tokio::test]
async fn feedback_end_to_end_line_first_sms_fallback_and_compliant_routing() {
    let store = Arc::new(MockStore::default());
    store
        .registered
        .lock()
        .unwrap()
        .push(RegisteredPatientMatch {
            kcstmr: "0000100".into(),
            patient_name: "林小華".into(),
            gender: "女".into(),
            birth_roc: "0700505".into(),
            id_last4: "9999".into(),
        });
    store
        .mobiles
        .lock()
        .unwrap()
        .insert("0000100".into(), "0912345678".into());

    let line = Arc::new(MockLineGateway {
        configured: true,
        bound_mrns: HashSet::from(["0000100".to_string()]),
        sent: Mutex::new(Vec::new()),
    });
    let sms = Arc::new(MockSms {
        configured: true,
        sent: Mutex::new(Vec::new()),
    });
    let mailer = Arc::new(MockMailer {
        configured: true,
        sent: Mutex::new(Vec::new()),
    });

    let mut cfg = ServerConfig::for_test();
    cfg.feedback.enabled = true;
    cfg.feedback.alert_to = vec!["boss@clinic.tw".into()];

    let mut state_inner = Arc::try_unwrap(AppState::with_all(
        cfg.clone(),
        store.clone(),
        Arc::new(MockLlm),
        Arc::new(MockLlm),
        Some(store.clone()),
        line.clone(),
        mailer.clone(),
    ))
    .ok()
    .unwrap();
    state_inner.sync_summary_in_tests = true;
    let app = build_router(Arc::new(state_inner), None);

    // 1. Identify
    let id_res = app
        .clone()
        .oneshot(
            Request::post("/api/intake/identify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "birthDate": "700505",
                        "identifier": "林小華",
                        "consentAccepted": true,
                        "consentVersion": "2026-12-v1"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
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

    // 2. Prefill must mask phone and NEVER leak raw phone 0912345678
    let pre = app
        .clone()
        .oneshot(
            Request::get("/api/intake/feedback-prefill")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (pre_status, pre_json) = json_resp(pre).await;
    assert_eq!(pre_status, StatusCode::OK);
    assert_eq!(pre_json["lineBound"], true);
    assert_eq!(pre_json["maskedPhone"], "0912***678");
    assert!(!pre_json.to_string().contains("0912345678"));

    // 3. Opt-in requires consent
    let bad_opt = app
        .clone()
        .oneshot(
            Request::post("/api/intake/feedback-opt-in")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(json!({ "consentAccepted": false }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_opt.status(), StatusCode::BAD_REQUEST);

    // 4. LINE-bound patient can opt in without phone
    let ok_opt = app
        .clone()
        .oneshot(
            Request::post("/api/intake/feedback-opt-in")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &cookie)
                .body(Body::from(json!({ "consentAccepted": true }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_opt.status(), StatusCode::OK);

    // 5. Visit completes at 10:00 Taipei (02:00 UTC) -> worker runs at 10:35 Taipei (02:35 UTC)
    let visit_end = Utc.with_ymd_and_hms(2026, 12, 6, 2, 0, 0).unwrap();
    store
        .finished_kcstmrs
        .lock()
        .unwrap()
        .insert("0000100".into(), visit_end);

    let tick1 = run_feedback_tick(
        &cfg.feedback,
        store.as_ref(),
        line.as_ref(),
        sms.as_ref(),
        visit_end + Duration::minutes(35),
    )
    .await
    .unwrap();
    assert_eq!(tick1.scheduled, 1);
    assert_eq!(tick1.sent_line, 1);
    assert_eq!(tick1.sent_sms, 0);
    assert_eq!(sms.sent.lock().unwrap().len(), 0);

    // Verify LINE message contains ?openExternalBrowser=1
    let sent_line_msg = line.sent.lock().unwrap()[0].1.clone();
    assert!(sent_line_msg.contains("?openExternalBrowser=1"));

    // Extract raw token from LINE URL and submit 3-star rating
    let token = sent_line_msg
        .split("/f/")
        .nth(1)
        .unwrap()
        .split('?')
        .next()
        .unwrap()
        .to_string();

    let submit_low = app
        .clone()
        .oneshot(
            Request::post(format!("/api/feedback/{token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "rating": 3, "comment": "候診稍微久一點" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let (s_status, s_json) = json_resp(submit_low).await;
    assert_eq!(s_status, StatusCode::OK);
    assert_eq!(s_json["routedTo"], "internal_with_link");
    assert_eq!(
        s_json["googleReviewUrl"],
        "https://search.google.com/local/writereview?placeid=TEST"
    );

    // Duplicate rating rejected with 409
    let dup = app
        .clone()
        .oneshot(
            Request::post(format!("/api/feedback/{token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "rating": 5 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(dup.status(), StatusCode::CONFLICT);

    // Alert email sent and contains NO phone number
    {
        let emails = mailer.sent.lock().unwrap();
        assert_eq!(emails.len(), 1);
        let (subj, body) = format_alert_email("範例診所", &emails[0]);
        assert!(subj.contains("3 星"));
        assert!(body.contains("候診稍微久一點"));
        assert!(!body.contains("0912345678"));
    }

    // 6. Unbound patient falls back to SMS (no ?openExternalBrowser=1) & 5-star sends NO email
    let sms_token = "unbound_patient_5star_token_123456";
    let sms_job_id = Uuid::new_v4();
    store.feedbacks.lock().unwrap().push(FeedbackRowInternal {
        row: FeedbackRequestRow {
            id: sms_job_id,
            session_id: None,
            visit_date: NaiveDate::from_ymd_opt(2026, 12, 6).unwrap(),
            kcstmr: Some("0000999".into()),
            masked_name: Some("陳○宏".into()),
            has_phone: true,
            channel_used: None,
            status: "scheduled".into(),
            visit_ended_at: Some(visit_end),
            send_after: Some(visit_end + Duration::minutes(30)),
            sent_at: None,
            send_error: None,
            rating: None,
            comment: None,
            rated_at: None,
            routed_to: None,
            google_clicked_at: None,
            email_sent_at: None,
            handle_status: "open".into(),
            handle_note: None,
            handled_at: None,
            created_at: visit_end,
            updated_at: visit_end,
        },
        phone: Some("0988777666".into()),
        phone_hash: Some("ph_unbound".into()),
        kcstmr_hash: Some("kh_unbound".into()),
        token_hash: None,
        token_expires_at: None,
        lease_id: None,
    });

    let tick2 = run_feedback_tick(
        &cfg.feedback,
        store.as_ref(),
        line.as_ref(),
        sms.as_ref(),
        visit_end + Duration::minutes(35),
    )
    .await
    .unwrap();
    assert_eq!(tick2.sent_sms, 1);
    let sms_msg = sms.sent.lock().unwrap()[0].1.clone();
    assert!(!sms_msg.contains("openExternalBrowser"));

    // Replace token_hash for deterministic 5-star test
    store
        .feedbacks
        .lock()
        .unwrap()
        .last_mut()
        .unwrap()
        .token_hash = Some(sha256_hex(sms_token));

    let submit_five = app
        .clone()
        .oneshot(
            Request::post(format!("/api/feedback/{sms_token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "rating": 5 }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let (five_status, five_json) = json_resp(submit_five).await;
    assert_eq!(five_status, StatusCode::OK);
    assert_eq!(five_json["routedTo"], "google_cta");
    assert_eq!(mailer.sent.lock().unwrap().len(), 1); // Still 1! No email for 5 stars

    // 7. 14-day purge clears phone
    let later = std::cmp::max(visit_end, Utc::now()) + Duration::days(15);
    let (_, purged) = store.expire_and_purge_feedback(later).await.unwrap();
    assert_eq!(purged, 1);
    assert!(store
        .feedbacks
        .lock()
        .unwrap()
        .last()
        .unwrap()
        .phone
        .is_none());
}

#[async_trait]
impl SettingsStore for MockStore {
    async fn load_settings(&self) -> Result<HashMap<String, Value>, String> {
        Ok(self.settings.lock().unwrap().clone())
    }

    async fn save_setting(&self, key: &str, value: &Value) -> Result<(), String> {
        self.settings
            .lock()
            .unwrap()
            .insert(key.to_string(), value.clone());
        Ok(())
    }
}

#[tokio::test]
async fn staff_settings_live_update_and_password_change_work() {
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.staff.enabled = true;
    cfg.staff.frontdesk_password_hash = hash_password("old-desk-pw-123").unwrap();
    cfg.staff.admin_password_hash = hash_password("admin-pw-12345").unwrap();
    cfg.feedback.enabled = false;

    let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg)));
    let line = Arc::new(MockLineGateway {
        configured: true,
        bound_mrns: HashSet::new(),
        sent: Mutex::new(Vec::new()),
    });
    let mailer = Arc::new(MockMailer::default());

    let patient_app = build_router(
        AppState::with_runtime(
            cfg.clone(),
            store.clone(),
            Arc::new(MockLlm),
            Arc::new(MockLlm),
            Some(store.clone()),
            line.clone(),
            mailer.clone(),
            rt.clone(),
            false,
        ),
        None,
    );

    let staff_app = build_staff_router(
        StaffAppState::with_runtime(
            cfg,
            store.clone(),
            store.clone(),
            Some(store.clone()),
            Some(store.clone()),
            Some(line),
            mailer,
            rt.clone(),
            false,
        ),
        None,
    );

    // Frontdesk cannot read/write settings (403)
    let fd_login = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "frontdesk", "password": "old-desk-pw-123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let fd_cookie = fd_login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    let fd_settings = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/settings")
                .header(header::COOKIE, &fd_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_settings.status(), StatusCode::FORBIDDEN);

    // Admin logs in and reads settings
    let adm_login = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "admin", "password": "admin-pw-12345" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let adm_cookie = adm_login
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Validation rejects bad URL / send window
    let bad_put = staff_app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &adm_cookie)
                .body(Body::from(
                    json!({
                        "clinicName": "範例診所",
                        "feedbackEnabled": true,
                        "googleReviewUrl": "not-a-url",
                        "feedbackDelayMinutes": 30,
                        "feedbackSendWindow": "09:00-21:00",
                        "feedbackMinDaysBetween": 30,
                        "feedbackAlertTo": "",
                        "clinicLineOaUrl": "https://lin.ee/X7ucNlw",
                        "hidePhoneWhenNoSms": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_put.status(), StatusCode::BAD_REQUEST);

    // Valid PUT persists & immediately activates feedback on patient router without restart
    let good_put = staff_app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &adm_cookie)
                .body(Body::from(
                    json!({
                        "clinicName": "範例診所測試",
                        "feedbackEnabled": true,
                        "googleReviewUrl": "https://g.page/r/NEW/review",
                        "feedbackDelayMinutes": 45,
                        "feedbackSendWindow": "10:00-20:00",
                        "feedbackMinDaysBetween": 15,
                        "feedbackAlertTo": "a@b.tw",
                        "clinicLineOaUrl": "https://lin.ee/X7ucNlw",
                        "hidePhoneWhenNoSms": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(good_put.status(), StatusCode::OK);
    assert!(store.settings.lock().unwrap().contains_key("editable"));

    // Patient router reflects feedbackEnabled=true & new googleReviewUrl immediately
    let token = "live_updated_token_1234567890";
    let now = Utc::now();
    store.feedbacks.lock().unwrap().push(FeedbackRowInternal {
        row: FeedbackRequestRow {
            id: Uuid::new_v4(),
            session_id: None,
            visit_date: NaiveDate::from_ymd_opt(2026, 12, 6).unwrap(),
            kcstmr: Some("0000100".into()),
            masked_name: None,
            has_phone: false,
            channel_used: Some("line".into()),
            status: "sent".into(),
            visit_ended_at: Some(now),
            send_after: Some(now),
            sent_at: Some(now),
            send_error: None,
            rating: None,
            comment: None,
            rated_at: None,
            routed_to: None,
            google_clicked_at: None,
            email_sent_at: None,
            handle_status: "open".into(),
            handle_note: None,
            handled_at: None,
            created_at: now,
            updated_at: now,
        },
        phone: None,
        phone_hash: None,
        kcstmr_hash: None,
        token_hash: Some(sha256_hex(token)),
        token_expires_at: Some(now + Duration::days(7)),
        lease_id: None,
    });

    let p_get = patient_app
        .oneshot(
            Request::get(format!("/api/feedback/{token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (p_st, p_json) = json_resp(p_get).await;
    assert_eq!(p_st, StatusCode::OK);
    assert_eq!(p_json["clinicName"], "範例診所測試");
    assert_eq!(p_json["googleReviewUrl"], "https://g.page/r/NEW/review");

    // Admin updates frontdesk password -> old password fails, new password succeeds
    let pw_res = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/settings/password")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &adm_cookie)
                .body(Body::from(
                    json!({ "role": "frontdesk", "newPassword": "new-desk-pw-999" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pw_res.status(), StatusCode::OK);

    let old_try = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "frontdesk", "password": "old-desk-pw-123" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(old_try.status(), StatusCode::UNAUTHORIZED);

    let new_try = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "frontdesk", "password": "new-desk-pw-999" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(new_try.status(), StatusCode::OK);

    // Unauthenticated QR request returns 401; authenticated returns 200 SVG
    let qr_unauth = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/qr.svg")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_unauth.status(), StatusCode::UNAUTHORIZED);

    let qr_ok = staff_app
        .oneshot(
            Request::get("/api/staff/qr.svg")
                .header(header::COOKIE, &adm_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_ok.status(), StatusCode::OK);
    assert_eq!(
        qr_ok.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/svg+xml; charset=utf-8"
    );
    let svg_body = String::from_utf8(
        qr_ok
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(svg_body.contains("<svg"));
}

#[tokio::test]
async fn staff_trusted_proxy_sso_validates_hmac_enforces_roles_and_logs_actor() {
    let golden_secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    let golden_ts = 1_796_582_400_i64;
    let golden_sig =
        compute_trusted_proxy_signature(golden_secret, golden_ts, StaffRole::Admin, "usr_owner_01");
    assert_eq!(
        golden_sig,
        "339bc638ee5fe64838e01257463473ec74d83ec740ec97601b7a3c4a52ddb230"
    );

    let fixed_now = Utc.timestamp_opt(golden_ts, 0).single().unwrap();
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.staff.enabled = true;
    cfg.staff.trusted_proxy_secret = golden_secret.into();
    cfg.staff.trusted_proxy_only = false;
    cfg.staff.admin_password_hash = hash_password("adm-cookie-pw").unwrap();

    let state = StaffAppState::with_runtime(
        cfg.clone(),
        store.clone(),
        store.clone(),
        Some(store.clone()),
        Some(store.clone()),
        None,
        Arc::new(MockMailer::default()),
        Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg))),
        false,
    );
    let mut state_mut = Arc::try_unwrap(state).ok().unwrap();
    state_mut.now_fn = Arc::new(move || fixed_now);
    let app = build_staff_router(Arc::new(state_mut), None);

    // 1. Valid admin proxy headers -> 200 on /me and /settings
    let me_res = app
        .clone()
        .oneshot(
            Request::get("/api/staff/me")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &golden_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let (me_st, me_json) = json_resp(me_res).await;
    assert_eq!(me_st, StatusCode::OK);
    assert_eq!(me_json["role"], "admin");
    assert_eq!(me_json["authMode"], "trusted_proxy");
    assert_eq!(me_json["actorId"], "usr_owner_01");

    // Settings update records actorId in audit metadata
    let put_res = app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &golden_sig)
                .body(Body::from(
                    json!({
                        "clinicName": "範例整合測試",
                        "feedbackEnabled": true,
                        "googleReviewUrl": "https://g.page/r/TEST/review",
                        "feedbackDelayMinutes": 30,
                        "feedbackSendWindow": "09:00-21:00",
                        "feedbackMinDaysBetween": 30,
                        "feedbackAlertTo": "",
                        "clinicLineOaUrl": "",
                        "hidePhoneWhenNoSms": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);
    let audits = store.audit_entries.lock().unwrap().clone();
    assert!(audits.iter().any(|(ev, meta)| {
        ev == "staff_settings_updated"
            && meta["actorId"] == "usr_owner_01"
            && meta["authMode"] == "trusted_proxy"
    }));

    // 2. Frontdesk proxy headers -> /board 200, /settings 403
    let fd_sig = compute_trusted_proxy_signature(
        golden_secret,
        golden_ts,
        StaffRole::Frontdesk,
        "usr_op_02",
    );
    let fd_board = app
        .clone()
        .oneshot(
            Request::get("/api/staff/board")
                .header(STAFF_PROXY_USER_HEADER, "usr_op_02")
                .header(STAFF_PROXY_ROLE_HEADER, "frontdesk")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &fd_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_board.status(), StatusCode::OK);

    let fd_settings = app
        .clone()
        .oneshot(
            Request::get("/api/staff/settings")
                .header(STAFF_PROXY_USER_HEADER, "usr_op_02")
                .header(STAFF_PROXY_ROLE_HEADER, "frontdesk")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &fd_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_settings.status(), StatusCode::FORBIDDEN);

    // 3. Cookie login works in hybrid mode, EXCEPT forged proxy headers never fall back to cookie
    let login_res = app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "admin", "password": "adm-cookie-pw" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_res.status(), StatusCode::OK);
    let adm_cookie = login_res
        .headers()
        .get(header::SET_COOKIE)
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();

    // Bad signature WITH valid cookie must still fail closed with 401
    let bad_sig_with_cookie = app
        .clone()
        .oneshot(
            Request::get("/api/staff/me")
                .header(header::COOKIE, &adm_cookie)
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, "0".repeat(64))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_sig_with_cookie.status(), StatusCode::UNAUTHORIZED);

    // 4. Expired / future timestamps, missing header, invalid user chars -> 401
    for (ts, user, sig_override) in [
        (golden_ts - 61, "usr_owner_01", None),
        (golden_ts + 61, "usr_owner_01", None),
        (golden_ts, "bad user with spaces", None),
        (golden_ts, "usr_owner_01", Some("not-hex")),
    ] {
        let sig = sig_override.map(ToString::to_string).unwrap_or_else(|| {
            compute_trusted_proxy_signature(golden_secret, ts, StaffRole::Admin, user)
        });
        let res = app
            .clone()
            .oneshot(
                Request::get("/api/staff/me")
                    .header(STAFF_PROXY_USER_HEADER, user)
                    .header(STAFF_PROXY_ROLE_HEADER, "admin")
                    .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                    .header(STAFF_PROXY_SIGNATURE_HEADER, sig)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }

    // Missing signature header
    let missing_hdr = app
        .clone()
        .oneshot(
            Request::get("/api/staff/me")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_hdr.status(), StatusCode::UNAUTHORIZED);

    // 5. Cloudflare proxy header still blocked (403) even with valid HMAC
    let cf_res = app
        .clone()
        .oneshot(
            Request::get("/api/staff/me")
                .header("cf-ray", "123456-TPE")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, golden_ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &golden_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cf_res.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn staff_trusted_proxy_only_locks_cookie_login_logout_and_password_endpoints() {
    let secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    let ts = 1_796_582_400_i64;
    let fixed_now = Utc.timestamp_opt(ts, 0).single().unwrap();
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.staff.enabled = true;
    cfg.staff.trusted_proxy_secret = secret.into();
    cfg.staff.trusted_proxy_only = true;
    cfg.staff.admin_password_hash = hash_password("adm-cookie-pw").unwrap();

    let state = StaffAppState::with_runtime(
        cfg.clone(),
        store.clone(),
        store.clone(),
        None,
        Some(store),
        None,
        Arc::new(MockMailer::default()),
        Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg))),
        false,
    );
    let mut state_mut = Arc::try_unwrap(state).ok().unwrap();
    state_mut.now_fn = Arc::new(move || fixed_now);
    let app = build_staff_router(Arc::new(state_mut), None);

    let login_res = app
        .clone()
        .oneshot(
            Request::post("/api/staff/login")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "role": "admin", "password": "adm-cookie-pw" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(login_res.status(), StatusCode::FORBIDDEN);

    let logout_res = app
        .clone()
        .oneshot(
            Request::post("/api/staff/logout")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(logout_res.status(), StatusCode::FORBIDDEN);

    let sig = compute_trusted_proxy_signature(secret, ts, StaffRole::Admin, "usr_owner_01");
    let pw_res = app
        .clone()
        .oneshot(
            Request::post("/api/staff/settings/password")
                .header(header::CONTENT_TYPE, "application/json")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &sig)
                .body(Body::from(
                    json!({ "role": "frontdesk", "newPassword": "new-desk-pw-999" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pw_res.status(), StatusCode::FORBIDDEN);

    // Without proxy headers -> 401
    let no_hdr = app
        .oneshot(Request::get("/api/staff/me").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(no_hdr.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn staff_ignores_proxy_headers_when_secret_not_configured() {
    let secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    let ts = Utc::now().timestamp();
    let sig = compute_trusted_proxy_signature(secret, ts, StaffRole::Admin, "usr_owner_01");
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.staff.enabled = true;
    // trusted_proxy_secret intentionally empty
    let state = StaffAppState::new(cfg, store.clone(), store, None, None);
    let app = build_staff_router(state, None);

    let res = app
        .oneshot(
            Request::get("/api/staff/me")
                .header(STAFF_PROXY_USER_HEADER, "usr_owner_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn expanded_settings_aes_gcm_secrets_keep_clear_and_reload() {
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.hash_secret = "synthetic-aes-settings-key-material-32chars".into();
    cfg.staff.enabled = true;
    cfg.staff.trusted_proxy_only = true;
    let proxy_secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    cfg.staff.trusted_proxy_secret = proxy_secret.into();
    cfg.ai.api_key = "env-ai-secret-should-be-cleared".into();

    let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg)));
    let state = StaffAppState::with_runtime(
        cfg.clone(),
        store.clone(),
        store.clone(),
        Some(store.clone()),
        Some(store.clone()),
        Some(Arc::new(DynamicLineGatewayClient::new(
            cfg.feedback.clone(),
            Arc::clone(&rt),
        ))),
        Arc::new(DynamicSmtpMailer::new(
            cfg.feedback.clone(),
            Arc::clone(&rt),
        )),
        Arc::clone(&rt),
        false,
    );
    let fixed_now = Utc::now();
    let mut state_mut = Arc::try_unwrap(state).ok().unwrap();
    state_mut.now_fn = Arc::new(move || fixed_now);
    let app = build_staff_router(Arc::new(state_mut), None);

    let ts = fixed_now.timestamp();
    let admin_sig =
        compute_trusted_proxy_signature(proxy_secret, ts, StaffRole::Admin, "usr_admin_01");

    // 1. Save expanded settings + AES-GCM encrypted secrets
    let raw_ai_key = "sk-synthetic-test-ai-secret-value";
    let raw_smtp_pw = "synthetic-smtp-app-pass";
    let put_res = app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::from(
                    json!({
                        "clinicName": "合成全端測試診所",
                        "retentionDays": 60,
                        "includeCompletedRegistrations": false,
                        "publicBaseUrl": "https://intake.synthetic.test/",
                        "staffBaseUrl": "https://hub.synthetic.test:8443/ui/intake/",
                        "ddxAutoEnabled": true,
                        "aiProvider": "gemini",
                        "aiBaseUrl": "https://generativelanguage.googleapis.com/v1beta/openai/",
                        "aiModel": "gemini-2.5-flash",
                        "aiSummaryModel": "gemini-2.5-pro",
                        "aiStep2TimeoutMs": 9500,
                        "aiSummaryTimeoutMs": 18000,
                        "lineGatewayBaseUrl": "https://gw.synthetic.test/",
                        "smtpHost": "smtp.gmail.com",
                        "smtpPort": 587,
                        "smtpUser": "alerts@synthetic.test",
                        "smtpFrom": "noreply@synthetic.test",
                        "smsProvider": "webhook",
                        "smsApiUrl": "https://sms.synthetic.test/send",
                        "secrets": {
                            "aiApiKey": { "action": "set", "value": raw_ai_key },
                            "smtpPassword": { "action": "set", "value": raw_smtp_pw }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);

    // 2. DB stores ciphertext enc:v1:..., never plaintext
    let db_snapshot = store.settings.lock().unwrap().clone();
    let stored_ai = db_snapshot
        .get("secret_ai_api_key")
        .expect("stored ai secret");
    assert_eq!(stored_ai.get("mode").and_then(|v| v.as_str()), Some("set"));
    let enc_str = stored_ai
        .get("encrypted")
        .and_then(|v| v.as_str())
        .expect("encrypted field");
    assert!(enc_str.starts_with("enc:v1:"));
    assert!(!enc_str.contains(raw_ai_key));

    // 3. GET settings never echoes secret strings; reports secretSources="db"
    let get_res = app
        .clone()
        .oneshot(
            Request::get("/api/staff/settings")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_res.status(), StatusCode::OK);
    let get_bytes = get_res.into_body().collect().await.unwrap().to_bytes();
    let get_text = String::from_utf8(get_bytes.to_vec()).unwrap();
    assert!(!get_text.contains(raw_ai_key));
    assert!(!get_text.contains(raw_smtp_pw));
    let get_json: Value = serde_json::from_str(&get_text).unwrap();
    assert_eq!(get_json["secretSources"]["aiApiKey"], "db");
    assert_eq!(get_json["secretSources"]["smtpPassword"], "db");
    assert_eq!(get_json["settings"]["retentionDays"], 60);
    assert_eq!(
        get_json["settings"]["publicBaseUrl"],
        "https://intake.synthetic.test"
    );
    assert_eq!(get_json["settings"]["ddxAutoEnabled"], true);
    assert_eq!(get_json["status"]["aiConfigured"], true);
    assert_eq!(get_json["status"]["smtpConfigured"], true);

    // 4. Audit log records changed key names only, never raw secret values
    let audits = store.audit_entries.lock().unwrap().clone();
    let audit_serialized = serde_json::to_string(&audits).unwrap();
    assert!(!audit_serialized.contains(raw_ai_key));
    assert!(!audit_serialized.contains(raw_smtp_pw));
    assert!(audit_serialized.contains("secret_ai_api_key"));

    // 5. Simulated restart reload from DB map recovers decrypted secrets & partial fields
    let mut reloaded = RuntimeSettings::from_config(&cfg);
    reloaded.apply_db_map_with_secret(&db_snapshot, &cfg.hash_secret);
    let eff_ai = reloaded.effective_ai_config(&cfg.ai);
    assert_eq!(eff_ai.api_key, raw_ai_key);
    assert_eq!(eff_ai.model, "gemini-2.5-flash");
    assert_eq!(reloaded.effective_retention_days(), 60);
    assert!(!reloaded.effective_include_completed());
    assert!(reloaded.effective_ddx_auto_enabled());

    // 6. Partial PUT without secrets preserves encrypted DB secrets; keep preserves; clear removes without falling back to env
    let keep_put = app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::from(
                    json!({
                        "clinicName": "合成全端測試診所2",
                        "secrets": {
                            "smtpPassword": { "action": "keep" },
                            "aiApiKey": { "action": "clear" }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(keep_put.status(), StatusCode::OK);
    let keep_body: Value =
        serde_json::from_slice(&keep_put.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(keep_body["settings"]["retentionDays"], 60);
    assert_eq!(keep_body["settings"]["clinicName"], "合成全端測試診所2");
    assert_eq!(keep_body["secretSources"]["smtpPassword"], "db");
    assert_eq!(keep_body["secretSources"]["aiApiKey"], "unset");

    let db_after_clear = store.settings.lock().unwrap().clone();
    let mut reloaded_after_clear = RuntimeSettings::from_config(&cfg);
    reloaded_after_clear.apply_db_map_with_secret(&db_after_clear, &cfg.hash_secret);
    assert_eq!(
        reloaded_after_clear.effective_ai_config(&cfg.ai).api_key,
        "",
        "cleared secret must NOT silently fall back to env var"
    );
    assert_eq!(
        reloaded_after_clear
            .effective_feedback_config(&cfg.feedback)
            .smtp_password,
        raw_smtp_pw
    );
}

#[tokio::test]
async fn dynamic_clients_and_live_settings_hot_reload_without_restart() {
    let store = Arc::new(MockStore::default());
    let mut cfg = ServerConfig::for_test();
    cfg.hash_secret = "synthetic-dynamic-clients-key-32chars!".into();
    cfg.staff.enabled = true;
    cfg.staff.trusted_proxy_only = true;
    let proxy_secret = "synthetic-trusted-proxy-secret-0123456789abcdef";
    cfg.staff.trusted_proxy_secret = proxy_secret.into();
    cfg.feedback.public_base_url = "https://initial.clinic.tw".into();

    let rt = Arc::new(RwLock::new(RuntimeSettings::from_config(&cfg)));
    let dyn_llm = Arc::new(DynamicLlmClient::new(
        cfg.ai.clone(),
        Arc::clone(&rt),
        false,
    ));
    let dyn_line = Arc::new(DynamicLineGatewayClient::new(
        cfg.feedback.clone(),
        Arc::clone(&rt),
    ));
    let dyn_mailer = Arc::new(DynamicSmtpMailer::new(
        cfg.feedback.clone(),
        Arc::clone(&rt),
    ));
    let dyn_sms = Arc::new(DynamicSmsSender::new(cfg.feedback.clone(), Arc::clone(&rt)));

    assert!(!dyn_llm.is_configured());
    assert!(!dyn_line.is_configured());
    assert!(!dyn_mailer.has_smtp_credentials());
    assert!(!dyn_sms.is_configured());

    let fixed_now = Utc::now();
    let state = StaffAppState::with_runtime_his_and_llm(
        cfg.clone(),
        store.clone(),
        store.clone(),
        Arc::new(clinic_intake::his::standalone::StandaloneHisAdapter),
        Some(store.clone()),
        Some(store.clone()),
        Some(dyn_line.clone()),
        dyn_mailer.clone(),
        Arc::clone(&rt),
        false,
        Some(Arc::new(MockLlm)),
    );
    let mut state_mut = Arc::try_unwrap(state).ok().unwrap();
    state_mut.now_fn = Arc::new(move || fixed_now);
    let staff_app = build_staff_router(Arc::new(state_mut), None);

    let ts = fixed_now.timestamp();
    let admin_sig =
        compute_trusted_proxy_signature(proxy_secret, ts, StaffRole::Admin, "usr_admin_01");
    let fd_sig =
        compute_trusted_proxy_signature(proxy_secret, ts, StaffRole::Frontdesk, "usr_fd_01");

    // Hot-update channels & publicBaseUrl
    let put_res = staff_app
        .clone()
        .oneshot(
            Request::put("/api/staff/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::from(
                    json!({
                        "publicBaseUrl": "https://updated.clinic.tw",
                        "aiBaseUrl": "https://api.openai.com/v1",
                        "aiModel": "gpt-4o-mini",
                        "lineGatewayBaseUrl": "https://line-gw.clinic.tw",
                        "smtpHost": "smtp.gmail.com",
                        "smtpPort": 587,
                        "smtpUser": "clinic@gmail.com",
                        "smsProvider": "mitake",
                        "smsApiUrl": "https://smsapi.mitake.com.tw/api/mtk/SmSend",
                        "smsUser": "mitake-user",
                        "secrets": {
                            "aiApiKey": { "action": "set", "value": "sk-live-hotreload" },
                            "lineGatewayApiKey": { "action": "set", "value": "line-key-hotreload" },
                            "smtpPassword": { "action": "set", "value": "smtp-pass-hotreload" },
                            "smsPassword": { "action": "set", "value": "sms-pass-hotreload" }
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(put_res.status(), StatusCode::OK);

    assert!(dyn_llm.is_configured());
    assert!(dyn_line.is_configured());
    assert!(dyn_mailer.has_smtp_credentials());
    assert!(dyn_sms.is_configured());

    // /api/staff/me and /api/staff/qr.svg reflect updated publicBaseUrl immediately
    let me_res = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/me")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(me_res.status(), StatusCode::OK);
    let me_json: Value =
        serde_json::from_slice(&me_res.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(me_json["publicBaseUrl"], "https://updated.clinic.tw");

    let qr_res = staff_app
        .clone()
        .oneshot(
            Request::get("/api/staff/qr.svg")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(qr_res.status(), StatusCode::OK);

    // POST /api/staff/settings/test-ai: admin 200, frontdesk 403
    let fd_ai_test = staff_app
        .clone()
        .oneshot(
            Request::post("/api/staff/settings/test-ai")
                .header(STAFF_PROXY_USER_HEADER, "usr_fd_01")
                .header(STAFF_PROXY_ROLE_HEADER, "frontdesk")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &fd_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fd_ai_test.status(), StatusCode::FORBIDDEN);

    let adm_ai_test = staff_app
        .oneshot(
            Request::post("/api/staff/settings/test-ai")
                .header(STAFF_PROXY_USER_HEADER, "usr_admin_01")
                .header(STAFF_PROXY_ROLE_HEADER, "admin")
                .header(STAFF_PROXY_TIMESTAMP_HEADER, ts.to_string())
                .header(STAFF_PROXY_SIGNATURE_HEADER, &admin_sig)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(adm_ai_test.status(), StatusCode::OK);
    let ai_json: Value =
        serde_json::from_slice(&adm_ai_test.into_body().collect().await.unwrap().to_bytes())
            .unwrap();
    assert_eq!(ai_json["ok"], true);
    assert_eq!(ai_json["model"], "mock-ai");
}
