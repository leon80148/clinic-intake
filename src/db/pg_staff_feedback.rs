use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{QueryBuilder, Row};
use uuid::Uuid;

use crate::db::pg_store::{map_row, PostgresIntakeStore};
use crate::db::{
    format_copyable_subjective_text, ConsultDurationStats, CreateFeedbackOptIn, FeedbackDataStore,
    FeedbackJob, FeedbackListFilter, FeedbackListResult, FeedbackRequestRow, FeedbackSummaryStats,
    IntakeMetrics, PublicFeedbackRecord, SettingsStore, StaffBoardData, StaffBoardPatient,
    StaffDataStore, StaffSessionDetail, UnmatchedBoardSession,
};
use crate::security::mask_display_name;
use crate::types::{IntakeRedFlag, IntakeSessionStatus, IntakeStep1Data};

fn chief_complaint_preview(step1: Option<&IntakeStep1Data>) -> Option<String> {
    let s1 = step1?;
    if !s1.symptoms.is_empty() {
        return Some(s1.symptoms.join("、"));
    }
    if !s1.visit_purposes.is_empty() {
        return Some(s1.visit_purposes.join("、"));
    }
    s1.chief_complaint_note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(40).collect())
}

fn map_feedback_row(row: &PgRow) -> Result<FeedbackRequestRow, String> {
    let phone: Option<String> = row.try_get("phone").map_err(|e| e.to_string())?;
    Ok(FeedbackRequestRow {
        id: row.try_get("id").map_err(|e| e.to_string())?,
        session_id: row.try_get("session_id").map_err(|e| e.to_string())?,
        visit_date: row.try_get("visit_date").map_err(|e| e.to_string())?,
        kcstmr: row.try_get("kcstmr").map_err(|e| e.to_string())?,
        masked_name: row.try_get("masked_name").map_err(|e| e.to_string())?,
        has_phone: phone.as_deref().is_some_and(|p| !p.trim().is_empty()),
        channel_used: row.try_get("channel_used").map_err(|e| e.to_string())?,
        status: row.try_get("status").map_err(|e| e.to_string())?,
        visit_ended_at: row.try_get("visit_ended_at").map_err(|e| e.to_string())?,
        send_after: row.try_get("send_after").map_err(|e| e.to_string())?,
        sent_at: row.try_get("sent_at").map_err(|e| e.to_string())?,
        send_error: row.try_get("send_error").map_err(|e| e.to_string())?,
        rating: row.try_get("rating").map_err(|e| e.to_string())?,
        comment: row.try_get("comment").map_err(|e| e.to_string())?,
        rated_at: row.try_get("rated_at").map_err(|e| e.to_string())?,
        routed_to: row.try_get("routed_to").map_err(|e| e.to_string())?,
        google_clicked_at: row
            .try_get("google_clicked_at")
            .map_err(|e| e.to_string())?,
        email_sent_at: row.try_get("email_sent_at").map_err(|e| e.to_string())?,
        handle_status: row.try_get("handle_status").map_err(|e| e.to_string())?,
        handle_note: row.try_get("handle_note").map_err(|e| e.to_string())?,
        handled_at: row.try_get("handled_at").map_err(|e| e.to_string())?,
        created_at: row.try_get("created_at").map_err(|e| e.to_string())?,
        updated_at: row.try_get("updated_at").map_err(|e| e.to_string())?,
    })
}

fn map_public_feedback(row: &PgRow) -> Result<PublicFeedbackRecord, String> {
    Ok(PublicFeedbackRecord {
        id: row.try_get("id").map_err(|e| e.to_string())?,
        visit_date: row.try_get("visit_date").map_err(|e| e.to_string())?,
        kcstmr: row.try_get("kcstmr").map_err(|e| e.to_string())?,
        masked_name: row.try_get("masked_name").map_err(|e| e.to_string())?,
        phone_hash: row.try_get("phone_hash").map_err(|e| e.to_string())?,
        kcstmr_hash: row.try_get("kcstmr_hash").map_err(|e| e.to_string())?,
        status: row.try_get("status").map_err(|e| e.to_string())?,
        token_expires_at: row.try_get("token_expires_at").map_err(|e| e.to_string())?,
        rating: row.try_get("rating").map_err(|e| e.to_string())?,
        comment: row.try_get("comment").map_err(|e| e.to_string())?,
        rated_at: row.try_get("rated_at").map_err(|e| e.to_string())?,
        routed_to: row.try_get("routed_to").map_err(|e| e.to_string())?,
    })
}

#[async_trait]
impl StaffDataStore for PostgresIntakeStore {
    async fn list_board(&self, visit_date: NaiveDate) -> Result<StaffBoardData, String> {
        let queue = self.his.list_today_queue(visit_date).await?;

        let session_rows = sqlx::query(
            r#"SELECT
                 s.id,
                 s.kcstmr,
                 s.masked_display_name,
                 s.status,
                 s.step1_json,
                 s.red_flags_json,
                 s.summary_json,
                 s.doctor_viewed_at,
                 s.updated_at,
                 f.status AS feedback_status
               FROM intake.sessions s
               LEFT JOIN intake.feedback_requests f ON f.session_id = s.id
               WHERE s.visit_date = $1
                 AND s.expires_at > NOW()
               ORDER BY s.updated_at DESC
               LIMIT 300"#,
        )
        .bind(visit_date)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("list_board sessions failed: {e}"))?;

        struct SessionBoardInfo {
            id: Uuid,
            kcstmr: Option<String>,
            masked_name: Option<String>,
            status: IntakeSessionStatus,
            red_flags: Vec<IntakeRedFlag>,
            chief_complaint_preview: Option<String>,
            has_summary: bool,
            doctor_viewed: bool,
            feedback_status: Option<String>,
            updated_at: DateTime<Utc>,
        }

        let mut all_sessions: Vec<SessionBoardInfo> = Vec::with_capacity(session_rows.len());
        let mut by_kcstmr: HashMap<String, usize> = HashMap::new();

        for row in session_rows {
            let id: Uuid = row.try_get("id").map_err(|e| e.to_string())?;
            let kcstmr: Option<String> = row.try_get("kcstmr").unwrap_or(None);
            let status_str: String = row.try_get("status").unwrap_or_default();
            let masked_name: Option<String> = row.try_get("masked_display_name").unwrap_or(None);
            let step1_val: Option<Value> = row.try_get("step1_json").unwrap_or(None);
            let rf_val: Option<Value> = row.try_get("red_flags_json").unwrap_or(None);
            let summary_val: Option<Value> = row.try_get("summary_json").unwrap_or(None);
            let viewed_at: Option<DateTime<Utc>> = row.try_get("doctor_viewed_at").unwrap_or(None);
            let updated_at: DateTime<Utc> = row.try_get("updated_at").map_err(|e| e.to_string())?;
            let feedback_status: Option<String> = row.try_get("feedback_status").unwrap_or(None);

            let step1: Option<IntakeStep1Data> =
                step1_val.and_then(|v| serde_json::from_value(v).ok());
            let red_flags: Vec<IntakeRedFlag> = rf_val
                .and_then(|v| serde_json::from_value(v).ok())
                .unwrap_or_default();

            let idx = all_sessions.len();
            if let Some(ref k) = kcstmr {
                let clean = k.trim().to_string();
                if !clean.is_empty() {
                    by_kcstmr.entry(clean).or_insert(idx);
                }
            }

            all_sessions.push(SessionBoardInfo {
                id,
                kcstmr,
                masked_name,
                status: IntakeSessionStatus::from_db(&status_str),
                red_flags,
                chief_complaint_preview: chief_complaint_preview(step1.as_ref()),
                has_summary: summary_val.is_some(),
                doctor_viewed: viewed_at.is_some(),
                feedback_status,
                updated_at,
            });
        }

        let mut matched_session_ids: HashSet<Uuid> = HashSet::new();
        let mut patients = Vec::with_capacity(queue.len());

        for q in queue {
            let linked = by_kcstmr
                .get(q.patient_key.trim())
                .map(|&i| &all_sessions[i]);
            if let Some(s) = linked {
                matched_session_ids.insert(s.id);
            }
            patients.push(StaffBoardPatient {
                kcstmr: q.patient_key,
                queue_no: q.queue_no,
                masked_name: mask_display_name(&q.full_name),
                full_name: q.full_name,
                visit_status: q.visit_status,
                visit_status_raw: q.visit_status_raw,
                reg_time: q.reg_time,
                consult_start_time: q.consult_start_time,
                consult_end_time: q.consult_end_time,
                room: q.room,
                session_id: linked.map(|s| s.id.to_string()),
                intake_status: linked.map(|s| s.status.clone()),
                red_flags: linked.map(|s| s.red_flags.clone()).unwrap_or_default(),
                chief_complaint_preview: linked.and_then(|s| s.chief_complaint_preview.clone()),
                doctor_viewed: linked.is_some_and(|s| s.doctor_viewed),
                line_bound: None,
            });
        }

        let mut unmatched_sessions = Vec::new();
        for s in all_sessions {
            if matched_session_ids.contains(&s.id) {
                continue;
            }
            // In HIS modes, keep only genuinely unmatched sessions in unmatched_sessions;
            // in Standalone mode, `queue` is empty so all today's sessions land here cleanly.
            if self.his.supports_queue() && s.kcstmr.is_some() {
                continue;
            }
            unmatched_sessions.push(UnmatchedBoardSession {
                session_id: s.id.to_string(),
                masked_name: s
                    .masked_name
                    .filter(|m| !m.is_empty())
                    .unwrap_or_else(|| "未填姓名".into()),
                status: s.status,
                red_flags: s.red_flags,
                chief_complaint_preview: s.chief_complaint_preview,
                has_summary: s.has_summary,
                doctor_viewed: s.doctor_viewed,
                feedback_status: s.feedback_status,
                updated_at: s.updated_at,
            });
        }

        Ok(StaffBoardData {
            visit_date: visit_date.format("%Y-%m-%d").to_string(),
            his_mode: self.his.mode().as_str().to_string(),
            patients,
            unmatched_sessions,
        })
    }

    async fn compute_metrics(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
    ) -> Result<IntakeMetrics, String> {
        let funnel_row = sqlx::query(
            r#"SELECT
                 COUNT(*)::bigint AS total_sessions,
                 COUNT(*) FILTER (WHERE match_mode IN ('matched', 'claimed') OR kcstmr IS NOT NULL)::bigint AS matched_sessions,
                 COUNT(*) FILTER (WHERE step1_json IS NOT NULL)::bigint AS step1_count,
                 COUNT(*) FILTER (WHERE status IN ('completed', 'summary_ready', 'summary_failed'))::bigint AS completed_count,
                 COUNT(*) FILTER (WHERE doctor_viewed_at IS NOT NULL)::bigint AS viewed_count,
                 COUNT(*) FILTER (WHERE doctor_viewed_at IS NOT NULL AND summary_json IS NOT NULL)::bigint AS ready_before_view_count,
                 COUNT(*) FILTER (WHERE jsonb_array_length(COALESCE(red_flags_json, '[]'::jsonb)) > 0)::bigint AS red_flag_count,
                 AVG(EXTRACT(EPOCH FROM (updated_at - created_at))) FILTER (
                   WHERE status IN ('completed', 'summary_ready', 'summary_failed')
                     AND updated_at >= created_at
                     AND EXTRACT(EPOCH FROM (updated_at - created_at)) <= 1800
                 )::double precision AS avg_fill_sec
               FROM intake.sessions
               WHERE visit_date BETWEEN $1 AND $2"#,
        )
        .bind(from_date)
        .bind(to_date)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("compute_metrics funnel failed: {e}"))?;

        let subjective_copied_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT a.session_id)::bigint
               FROM intake.audit_logs a
               JOIN intake.sessions s ON s.id = a.session_id
               WHERE s.visit_date BETWEEN $1 AND $2
                 AND a.event_type IN ('doctor_copied_subjective', 'doctor_copied_s')"#,
        )
        .bind(from_date)
        .bind(to_date)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);

        let his_stats = if self.his.supports_queue() {
            let key_rows = sqlx::query(
                r#"SELECT DISTINCT visit_date, kcstmr
                   FROM intake.sessions
                   WHERE visit_date BETWEEN $1 AND $2
                     AND kcstmr IS NOT NULL
                     AND step1_json IS NOT NULL"#,
            )
            .bind(from_date)
            .bind(to_date)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            let mut intake_keys: HashSet<(NaiveDate, String)> =
                HashSet::with_capacity(key_rows.len());
            for row in key_rows {
                if let (Ok(d), Ok(k)) = (
                    row.try_get::<NaiveDate, _>("visit_date"),
                    row.try_get::<String, _>("kcstmr"),
                ) {
                    intake_keys.insert((d, k.trim().to_string()));
                }
            }

            self.his
                .get_visit_stats(from_date, to_date, &intake_keys)
                .await
                .unwrap_or(None)
        } else {
            None
        };

        let (total_visits, waiting_median_minutes, with_intake_consult, without_intake_consult) =
            match his_stats {
                Some(s) => (
                    s.total_visits,
                    s.waiting_median_minutes,
                    s.with_intake_consult,
                    s.without_intake_consult,
                ),
                None => (
                    0,
                    None,
                    ConsultDurationStats::default(),
                    ConsultDurationStats::default(),
                ),
            };

        Ok(IntakeMetrics {
            from_date: from_date.format("%Y-%m-%d").to_string(),
            to_date: to_date.format("%Y-%m-%d").to_string(),
            total_visits,
            sessions_created: funnel_row.try_get("total_sessions").unwrap_or(0),
            matched_or_claimed_sessions: funnel_row.try_get("matched_sessions").unwrap_or(0),
            step1_submitted_count: funnel_row.try_get("step1_count").unwrap_or(0),
            completed_count: funnel_row.try_get("completed_count").unwrap_or(0),
            summary_ready_before_view_count: funnel_row
                .try_get("ready_before_view_count")
                .unwrap_or(0),
            doctor_viewed_count: funnel_row.try_get("viewed_count").unwrap_or(0),
            subjective_copied_count,
            red_flag_sessions_count: funnel_row.try_get("red_flag_count").unwrap_or(0),
            avg_fill_seconds: funnel_row.try_get("avg_fill_sec").unwrap_or(None),
            waiting_median_minutes,
            with_intake_consult,
            without_intake_consult,
        })
    }

    async fn get_session_detail(
        &self,
        session_id: Uuid,
    ) -> Result<Option<StaffSessionDetail>, String> {
        let row = sqlx::query(
            r#"SELECT s.*, f.status AS feedback_status
               FROM intake.sessions s
               LEFT JOIN intake.feedback_requests f ON f.session_id = s.id
               WHERE s.id = $1
                 AND s.expires_at > NOW()
               LIMIT 1"#,
        )
        .bind(session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("get_session_detail failed: {e}"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let s = map_row(&row)?;
        let viewed_at: Option<DateTime<Utc>> = row.try_get("doctor_viewed_at").unwrap_or(None);
        let feedback_status: Option<String> = row.try_get("feedback_status").unwrap_or(None);
        let copyable_text =
            format_copyable_subjective_text(s.step1.as_ref(), s.summary.as_ref(), &s.red_flags);

        Ok(Some(StaffSessionDetail {
            session_id: s.id.to_string(),
            visit_date: s.visit_date.format("%Y-%m-%d").to_string(),
            kcstmr: s.kcstmr,
            match_mode: s.match_mode,
            masked_name: s
                .masked_display_name
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| "未填姓名".into()),
            status: s.status,
            red_flags: s.red_flags,
            step1: s.step1,
            step2_source: s.step2_source,
            step2_questions: s.step2_questions,
            step2_answers: s.step2_answers,
            summary: s.summary,
            copyable_text,
            doctor_viewed_at: viewed_at,
            feedback_status,
            created_at: s.created_at,
            updated_at: s.updated_at,
        }))
    }

    async fn mark_session_viewed(
        &self,
        session_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE intake.sessions
               SET doctor_viewed_at = COALESCE(doctor_viewed_at, $2)
               WHERE id = $1"#,
        )
        .bind(session_id)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("mark_session_viewed failed: {e}"))?;
        Ok(())
    }
}

#[async_trait]
impl FeedbackDataStore for PostgresIntakeStore {
    async fn upsert_opt_in(
        &self,
        input: CreateFeedbackOptIn,
    ) -> Result<FeedbackRequestRow, String> {
        let row = sqlx::query(
            r#"INSERT INTO intake.feedback_requests (
                 session_id, visit_date, kcstmr, masked_name, phone, phone_hash, kcstmr_hash,
                 consent_version, consent_at, status
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'waiting_visit')
               ON CONFLICT (session_id) DO UPDATE SET
                 kcstmr = COALESCE(EXCLUDED.kcstmr, intake.feedback_requests.kcstmr),
                 masked_name = COALESCE(EXCLUDED.masked_name, intake.feedback_requests.masked_name),
                 phone = COALESCE(EXCLUDED.phone, intake.feedback_requests.phone),
                 phone_hash = COALESCE(EXCLUDED.phone_hash, intake.feedback_requests.phone_hash),
                 kcstmr_hash = COALESCE(EXCLUDED.kcstmr_hash, intake.feedback_requests.kcstmr_hash),
                 consent_version = EXCLUDED.consent_version,
                 consent_at = EXCLUDED.consent_at,
                 updated_at = NOW()
               WHERE intake.feedback_requests.status = 'waiting_visit'
               RETURNING *"#,
        )
        .bind(input.session_id)
        .bind(input.visit_date)
        .bind(input.kcstmr)
        .bind(input.masked_name)
        .bind(input.phone)
        .bind(input.phone_hash)
        .bind(input.kcstmr_hash)
        .bind(input.consent_version)
        .bind(input.consent_at)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("upsert_opt_in failed: {e}"))?;

        if let Some(r) = row {
            return map_feedback_row(&r);
        }
        self.get_opt_in_by_session(input.session_id)
            .await?
            .ok_or_else(|| "feedback request missing after upsert".to_string())
    }

    async fn get_opt_in_by_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        let row =
            sqlx::query("SELECT * FROM intake.feedback_requests WHERE session_id = $1 LIMIT 1")
                .bind(session_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| format!("get_opt_in_by_session failed: {e}"))?;
        row.map(|r| map_feedback_row(&r)).transpose()
    }

    async fn sync_kcstmr_by_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        kcstmr_hash: &str,
        masked_name: &str,
    ) -> Result<(), String> {
        let clean_key = kcstmr.trim();
        sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET kcstmr = $2,
                   kcstmr_hash = $3,
                   masked_name = COALESCE(NULLIF(masked_name, ''), NULLIF($4, '')),
                   updated_at = NOW()
               WHERE session_id = $1 AND kcstmr IS NULL"#,
        )
        .bind(session_id)
        .bind(clean_key)
        .bind(kcstmr_hash)
        .bind(masked_name)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sync_kcstmr_by_session failed: {e}"))?;
        Ok(())
    }

    async fn schedule_finished_visits(
        &self,
        delay_minutes: i64,
        window_start: (u32, u32),
        window_end: (u32, u32),
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        if !self.his.supports_queue() {
            return Ok(0);
        }
        let waiting = sqlx::query(
            r#"SELECT id, visit_date, kcstmr
               FROM intake.feedback_requests
               WHERE status = 'waiting_visit'
                 AND kcstmr IS NOT NULL
                 AND visit_date >= $1
               LIMIT 100"#,
        )
        .bind((now - Duration::days(3)).date_naive())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("schedule_finished_visits select failed: {e}"))?;

        if waiting.is_empty() {
            return Ok(0);
        }

        let mut scheduled_count: u64 = 0;
        for row in waiting {
            let id: Uuid = row.try_get("id").map_err(|e| e.to_string())?;
            let visit_date: NaiveDate = row.try_get("visit_date").map_err(|e| e.to_string())?;
            let kcstmr: String = row.try_get("kcstmr").map_err(|e| e.to_string())?;

            let Some(ended_at) = self
                .his
                .find_visit_ended_at(visit_date, &kcstmr)
                .await
                .unwrap_or(None)
            else {
                continue;
            };
            let send_after = crate::feedback::compute_send_after(
                ended_at,
                delay_minutes,
                window_start,
                window_end,
            );

            let res = sqlx::query(
                r#"UPDATE intake.feedback_requests
                   SET status = 'scheduled',
                       visit_ended_at = $2,
                       send_after = $3,
                       updated_at = NOW()
                   WHERE id = $1 AND status = 'waiting_visit'"#,
            )
            .bind(id)
            .bind(ended_at)
            .bind(send_after)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("schedule_finished_visits update failed: {e}"))?;
            scheduled_count += res.rows_affected();
        }

        Ok(scheduled_count)
    }

    async fn claim_due_feedback_job(
        &self,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackJob>, String> {
        let lease_id = Uuid::new_v4();
        let lease_exp = now + Duration::minutes(5);
        let row = sqlx::query(
            r#"WITH candidate AS (
                 SELECT id
                 FROM intake.feedback_requests
                 WHERE (status = 'scheduled' AND send_after <= $1)
                    OR (status = 'sending' AND lease_expires_at < $1)
                 ORDER BY send_after ASC NULLS LAST
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
               )
               UPDATE intake.feedback_requests f
               SET status = 'sending',
                   lease_id = $2,
                   lease_expires_at = $3,
                   updated_at = NOW()
               FROM candidate
               WHERE f.id = candidate.id
               RETURNING f.id, f.visit_date, f.kcstmr, f.masked_name, f.phone, f.phone_hash, f.kcstmr_hash"#,
        )
        .bind(now)
        .bind(lease_id)
        .bind(lease_exp)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("claim_due_feedback_job failed: {e}"))?;

        row.map(|r| {
            Ok(FeedbackJob {
                id: r.try_get("id").map_err(|e| e.to_string())?,
                lease_id,
                visit_date: r.try_get("visit_date").map_err(|e| e.to_string())?,
                kcstmr: r.try_get("kcstmr").map_err(|e| e.to_string())?,
                masked_name: r.try_get("masked_name").map_err(|e| e.to_string())?,
                phone: r.try_get("phone").map_err(|e| e.to_string())?,
                phone_hash: r.try_get("phone_hash").map_err(|e| e.to_string())?,
                kcstmr_hash: r.try_get("kcstmr_hash").map_err(|e| e.to_string())?,
            })
        })
        .transpose()
    }

    async fn is_opted_out_or_in_cooldown(
        &self,
        phone_hash: Option<&str>,
        kcstmr_hash: Option<&str>,
        min_days_between: i64,
        now: DateTime<Utc>,
    ) -> Result<Option<&'static str>, String> {
        let hashes: Vec<&str> = [phone_hash, kcstmr_hash].into_iter().flatten().collect();
        if hashes.is_empty() {
            return Ok(None);
        }

        let opted: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM intake.feedback_opt_outs WHERE target_hash = ANY($1))",
        )
        .bind(&hashes)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("opt-out check failed: {e}"))?;

        if opted {
            return Ok(Some("opted_out"));
        }

        let cutoff = now - Duration::days(min_days_between);
        let in_cooldown: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                 SELECT 1 FROM intake.feedback_requests
                 WHERE sent_at IS NOT NULL
                   AND sent_at > $1
                   AND (
                     ($2::text IS NOT NULL AND phone_hash = $2)
                     OR ($3::text IS NOT NULL AND kcstmr_hash = $3)
                   )
               )"#,
        )
        .bind(cutoff)
        .bind(phone_hash)
        .bind(kcstmr_hash)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("cooldown check failed: {e}"))?;

        if in_cooldown {
            return Ok(Some("skipped_cooldown"));
        }
        Ok(None)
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
        let res = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET status = 'sent',
                   channel_used = $3,
                   token_hash = $4,
                   token_expires_at = $5,
                   sent_at = $6,
                   send_error = NULL,
                   lease_id = NULL,
                   lease_expires_at = NULL,
                   updated_at = $6
               WHERE id = $1 AND lease_id = $2 AND status = 'sending'"#,
        )
        .bind(id)
        .bind(lease_id)
        .bind(channel)
        .bind(token_hash)
        .bind(token_expires_at)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("mark_feedback_sent failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn mark_feedback_terminal(
        &self,
        id: Uuid,
        lease_id: Uuid,
        status: &str,
        error: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let res = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET status = $3,
                   channel_used = COALESCE(channel_used, 'none'),
                   send_error = $4,
                   lease_id = NULL,
                   lease_expires_at = NULL,
                   updated_at = $5
               WHERE id = $1 AND lease_id = $2 AND status = 'sending'"#,
        )
        .bind(id)
        .bind(lease_id)
        .bind(status)
        .bind(error)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("mark_feedback_terminal failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        let row =
            sqlx::query("SELECT * FROM intake.feedback_requests WHERE token_hash = $1 LIMIT 1")
                .bind(token_hash)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| format!("get_by_token_hash failed: {e}"))?;
        row.map(|r| map_public_feedback(&r)).transpose()
    }

    async fn submit_rating(
        &self,
        token_hash: &str,
        rating: i16,
        comment: Option<&str>,
        routed_to: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        let row = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET rating = $2,
                   comment = $3,
                   routed_to = $4,
                   rated_at = $5,
                   status = 'rated',
                   updated_at = $5
               WHERE token_hash = $1
                 AND rated_at IS NULL
                 AND status = 'sent'
                 AND token_expires_at > $5
               RETURNING *"#,
        )
        .bind(token_hash)
        .bind(rating)
        .bind(comment)
        .bind(routed_to)
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("submit_rating failed: {e}"))?;
        row.map(|r| map_public_feedback(&r)).transpose()
    }

    async fn mark_email_sent(&self, id: Uuid, now: DateTime<Utc>) -> Result<(), String> {
        sqlx::query(
            "UPDATE intake.feedback_requests SET email_sent_at = $2, updated_at = $2 WHERE id = $1",
        )
        .bind(id)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("mark_email_sent failed: {e}"))?;
        Ok(())
    }

    async fn mark_google_clicked(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let res = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET google_clicked_at = COALESCE(google_clicked_at, $2),
                   updated_at = $2
               WHERE token_hash = $1"#,
        )
        .bind(token_hash)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("mark_google_clicked failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn opt_out_by_token_hash(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let Some(rec) = self.get_by_token_hash(token_hash).await? else {
            return Ok(false);
        };
        for hash in [rec.phone_hash, rec.kcstmr_hash].into_iter().flatten() {
            sqlx::query(
                "INSERT INTO intake.feedback_opt_outs (target_hash) VALUES ($1) ON CONFLICT DO NOTHING",
            )
            .bind(hash)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("opt_out insert failed: {e}"))?;
        }
        sqlx::query(
            "UPDATE intake.feedback_requests SET status = 'opted_out', updated_at = $2 WHERE id = $1",
        )
        .bind(rec.id)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("opt_out update failed: {e}"))?;
        Ok(true)
    }

    async fn expire_and_purge_feedback(&self, now: DateTime<Utc>) -> Result<(u64, u64), String> {
        let expired = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET status = 'expired', updated_at = $1
               WHERE status = 'sent' AND token_expires_at <= $1"#,
        )
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("expire feedback failed: {e}"))?
        .rows_affected();

        let purge_before = now - Duration::days(14);
        let purged = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET phone = NULL, updated_at = $1
               WHERE phone IS NOT NULL
                 AND updated_at < $2
                 AND status IN ('rated', 'expired', 'failed', 'opted_out', 'skipped_cooldown')"#,
        )
        .bind(now)
        .bind(purge_before)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("purge feedback phone failed: {e}"))?
        .rows_affected();

        Ok((expired, purged))
    }

    async fn list_feedback_for_staff(
        &self,
        filter: &FeedbackListFilter,
    ) -> Result<FeedbackListResult, String> {
        let mut qb = QueryBuilder::new("SELECT * FROM intake.feedback_requests WHERE 1=1");
        if let Some(ref s) = filter.status {
            if !s.is_empty() && s != "all" {
                qb.push(" AND status = ").push_bind(s);
            }
        }
        if let Some(r) = filter.rating {
            qb.push(" AND rating = ").push_bind(r);
        }
        if let Some(from) = filter.from_date {
            qb.push(" AND visit_date >= ").push_bind(from);
        }
        if let Some(to) = filter.to_date {
            qb.push(" AND visit_date <= ").push_bind(to);
        }
        qb.push(" ORDER BY created_at DESC LIMIT 200");

        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("list_feedback_for_staff failed: {e}"))?;

        let mut items = Vec::with_capacity(rows.len());
        for r in &rows {
            items.push(map_feedback_row(r)?);
        }

        let stats_row = sqlx::query(
            r#"SELECT
                 COUNT(*)::bigint AS total_requests,
                 COUNT(*) FILTER (WHERE sent_at IS NOT NULL)::bigint AS sent_count,
                 COUNT(*) FILTER (WHERE rating IS NOT NULL)::bigint AS rated_count,
                 AVG(rating)::double precision AS avg_rating,
                 COUNT(*) FILTER (WHERE rating = 5)::bigint AS five_star_count,
                 COUNT(*) FILTER (WHERE rating BETWEEN 1 AND 4)::bigint AS low_star_count,
                 COUNT(*) FILTER (WHERE rating BETWEEN 1 AND 4 AND handle_status <> 'resolved')::bigint AS open_low_star_count,
                 COUNT(*) FILTER (WHERE channel_used = 'line' AND sent_at IS NOT NULL)::bigint AS line_sent_count,
                 COUNT(*) FILTER (WHERE channel_used = 'sms' AND sent_at IS NOT NULL)::bigint AS sms_sent_count,
                 COUNT(*) FILTER (WHERE google_clicked_at IS NOT NULL)::bigint AS google_click_count,
                 COUNT(*) FILTER (WHERE rating = 1)::bigint AS s1,
                 COUNT(*) FILTER (WHERE rating = 2)::bigint AS s2,
                 COUNT(*) FILTER (WHERE rating = 3)::bigint AS s3,
                 COUNT(*) FILTER (WHERE rating = 4)::bigint AS s4,
                 COUNT(*) FILTER (WHERE rating = 5)::bigint AS s5
               FROM intake.feedback_requests"#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("feedback stats failed: {e}"))?;

        let stats = FeedbackSummaryStats {
            total_requests: stats_row.try_get("total_requests").unwrap_or(0),
            sent_count: stats_row.try_get("sent_count").unwrap_or(0),
            rated_count: stats_row.try_get("rated_count").unwrap_or(0),
            avg_rating: stats_row.try_get("avg_rating").unwrap_or(None),
            five_star_count: stats_row.try_get("five_star_count").unwrap_or(0),
            low_star_count: stats_row.try_get("low_star_count").unwrap_or(0),
            open_low_star_count: stats_row.try_get("open_low_star_count").unwrap_or(0),
            line_sent_count: stats_row.try_get("line_sent_count").unwrap_or(0),
            sms_sent_count: stats_row.try_get("sms_sent_count").unwrap_or(0),
            google_click_count: stats_row.try_get("google_click_count").unwrap_or(0),
            star_distribution: [
                stats_row.try_get("s1").unwrap_or(0),
                stats_row.try_get("s2").unwrap_or(0),
                stats_row.try_get("s3").unwrap_or(0),
                stats_row.try_get("s4").unwrap_or(0),
                stats_row.try_get("s5").unwrap_or(0),
            ],
        };

        Ok(FeedbackListResult { items, stats })
    }

    async fn update_feedback_handling(
        &self,
        id: Uuid,
        handle_status: &str,
        handle_note: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        let row = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET handle_status = $2,
                   handle_note = $3,
                   handled_at = $4,
                   updated_at = $4
               WHERE id = $1
               RETURNING *"#,
        )
        .bind(id)
        .bind(handle_status)
        .bind(handle_note)
        .bind(now)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("update_feedback_handling failed: {e}"))?;

        row.map(|r| map_feedback_row(&r)).transpose()
    }

    async fn schedule_manual_finish(
        &self,
        session_id: Uuid,
        delay_minutes: i64,
        window_start: (u32, u32),
        window_end: (u32, u32),
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let send_after =
            crate::feedback::compute_send_after(now, delay_minutes, window_start, window_end);
        let res = sqlx::query(
            r#"UPDATE intake.feedback_requests
               SET status = 'scheduled',
                   visit_ended_at = $2,
                   send_after = $3,
                   updated_at = $2
               WHERE session_id = $1 AND status = 'waiting_visit'"#,
        )
        .bind(session_id)
        .bind(now)
        .bind(send_after)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("schedule_manual_finish failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl SettingsStore for PostgresIntakeStore {
    async fn load_settings(&self) -> Result<HashMap<String, Value>, String> {
        let exists: bool =
            sqlx::query_scalar("SELECT to_regclass('intake.app_settings') IS NOT NULL")
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false);
        if !exists {
            return Ok(HashMap::new());
        }

        let rows = sqlx::query("SELECT key, value_json FROM intake.app_settings")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("load_settings failed: {e}"))?;

        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let k: String = row.try_get("key").map_err(|e| e.to_string())?;
            let v: Value = row.try_get("value_json").map_err(|e| e.to_string())?;
            out.insert(k, v);
        }
        Ok(out)
    }

    async fn save_setting(&self, key: &str, value: &Value) -> Result<(), String> {
        sqlx::query(
            r#"INSERT INTO intake.app_settings (key, value_json, updated_at)
               VALUES ($1, $2, NOW())
               ON CONFLICT (key) DO UPDATE SET
                 value_json = EXCLUDED.value_json,
                 updated_at = NOW()"#,
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("save_setting failed: {e}"))?;
        Ok(())
    }
}
