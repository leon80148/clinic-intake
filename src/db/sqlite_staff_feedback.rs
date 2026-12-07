use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::Value;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite};
use uuid::Uuid;

use crate::db::sqlite_store::{
    fmt_date, fmt_utc, map_sqlite_row, parse_date, parse_json_opt, parse_opt_utc, parse_utc,
    parse_uuid, SqliteIntakeStore,
};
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

fn map_sqlite_feedback_row(row: &SqliteRow) -> Result<FeedbackRequestRow, String> {
    let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
    let sid_str: Option<String> = row.try_get("session_id").map_err(|e| e.to_string())?;
    let visit_str: String = row.try_get("visit_date").map_err(|e| e.to_string())?;
    let phone: Option<String> = row.try_get("phone").map_err(|e| e.to_string())?;
    let rating_i64: Option<i64> = row.try_get("rating").map_err(|e| e.to_string())?;
    let created_str: String = row.try_get("created_at").map_err(|e| e.to_string())?;
    let updated_str: String = row.try_get("updated_at").map_err(|e| e.to_string())?;

    Ok(FeedbackRequestRow {
        id: parse_uuid(&id_str)?,
        session_id: sid_str.map(|s| parse_uuid(&s)).transpose()?,
        visit_date: parse_date(&visit_str)?,
        kcstmr: row.try_get("kcstmr").map_err(|e| e.to_string())?,
        masked_name: row.try_get("masked_name").map_err(|e| e.to_string())?,
        has_phone: phone.as_deref().is_some_and(|p| !p.trim().is_empty()),
        channel_used: row.try_get("channel_used").map_err(|e| e.to_string())?,
        status: row.try_get("status").map_err(|e| e.to_string())?,
        visit_ended_at: parse_opt_utc(row.try_get("visit_ended_at").map_err(|e| e.to_string())?)?,
        send_after: parse_opt_utc(row.try_get("send_after").map_err(|e| e.to_string())?)?,
        sent_at: parse_opt_utc(row.try_get("sent_at").map_err(|e| e.to_string())?)?,
        send_error: row.try_get("send_error").map_err(|e| e.to_string())?,
        rating: rating_i64.map(|r| r as i16),
        comment: row.try_get("comment").map_err(|e| e.to_string())?,
        rated_at: parse_opt_utc(row.try_get("rated_at").map_err(|e| e.to_string())?)?,
        routed_to: row.try_get("routed_to").map_err(|e| e.to_string())?,
        google_clicked_at: parse_opt_utc(
            row.try_get("google_clicked_at")
                .map_err(|e| e.to_string())?,
        )?,
        email_sent_at: parse_opt_utc(row.try_get("email_sent_at").map_err(|e| e.to_string())?)?,
        handle_status: row.try_get("handle_status").map_err(|e| e.to_string())?,
        handle_note: row.try_get("handle_note").map_err(|e| e.to_string())?,
        handled_at: parse_opt_utc(row.try_get("handled_at").map_err(|e| e.to_string())?)?,
        created_at: parse_utc(&created_str)?,
        updated_at: parse_utc(&updated_str)?,
    })
}

fn map_sqlite_public_feedback(row: &SqliteRow) -> Result<PublicFeedbackRecord, String> {
    let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
    let visit_str: String = row.try_get("visit_date").map_err(|e| e.to_string())?;
    let rating_i64: Option<i64> = row.try_get("rating").map_err(|e| e.to_string())?;
    Ok(PublicFeedbackRecord {
        id: parse_uuid(&id_str)?,
        visit_date: parse_date(&visit_str)?,
        kcstmr: row.try_get("kcstmr").map_err(|e| e.to_string())?,
        masked_name: row.try_get("masked_name").map_err(|e| e.to_string())?,
        phone_hash: row.try_get("phone_hash").map_err(|e| e.to_string())?,
        kcstmr_hash: row.try_get("kcstmr_hash").map_err(|e| e.to_string())?,
        status: row.try_get("status").map_err(|e| e.to_string())?,
        token_expires_at: parse_opt_utc(
            row.try_get("token_expires_at").map_err(|e| e.to_string())?,
        )?,
        rating: rating_i64.map(|r| r as i16),
        comment: row.try_get("comment").map_err(|e| e.to_string())?,
        rated_at: parse_opt_utc(row.try_get("rated_at").map_err(|e| e.to_string())?)?,
        routed_to: row.try_get("routed_to").map_err(|e| e.to_string())?,
    })
}

#[async_trait]
impl StaffDataStore for SqliteIntakeStore {
    async fn list_board(&self, visit_date: NaiveDate) -> Result<StaffBoardData, String> {
        let queue = self.his.list_today_queue(visit_date).await?;
        let now_str = fmt_utc(Utc::now());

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
               FROM sessions s
               LEFT JOIN feedback_requests f ON f.session_id = s.id
               WHERE s.visit_date = ?1
                 AND s.expires_at > ?2
               ORDER BY s.updated_at DESC
               LIMIT 300"#,
        )
        .bind(fmt_date(visit_date))
        .bind(now_str)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("sqlite list_board sessions failed: {e}"))?;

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
            let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
            let id = parse_uuid(&id_str)?;
            let kcstmr: Option<String> = row.try_get("kcstmr").unwrap_or(None);
            let status_str: String = row.try_get("status").unwrap_or_default();
            let masked_name: Option<String> = row.try_get("masked_display_name").unwrap_or(None);
            let step1_raw: Option<String> = row.try_get("step1_json").unwrap_or(None);
            let rf_raw: Option<String> = row.try_get("red_flags_json").unwrap_or(None);
            let summary_raw: Option<String> = row.try_get("summary_json").unwrap_or(None);
            let viewed_str: Option<String> = row.try_get("doctor_viewed_at").unwrap_or(None);
            let updated_str: String = row.try_get("updated_at").map_err(|e| e.to_string())?;
            let updated_at = parse_utc(&updated_str)?;
            let feedback_status: Option<String> = row.try_get("feedback_status").unwrap_or(None);

            let step1: Option<IntakeStep1Data> =
                parse_json_opt(step1_raw).and_then(|v| serde_json::from_value(v).ok());
            let red_flags: Vec<IntakeRedFlag> = parse_json_opt(rf_raw)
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
                has_summary: summary_raw.is_some(),
                doctor_viewed: viewed_str.is_some(),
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
            visit_date: fmt_date(visit_date),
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
        let from_str = fmt_date(from_date);
        let to_str = fmt_date(to_date);
        let funnel_row = sqlx::query(
            r#"SELECT
                 COUNT(*) AS total_sessions,
                 COALESCE(SUM(CASE WHEN match_mode IN ('matched', 'claimed') OR kcstmr IS NOT NULL THEN 1 ELSE 0 END), 0) AS matched_sessions,
                 COALESCE(SUM(CASE WHEN step1_json IS NOT NULL THEN 1 ELSE 0 END), 0) AS step1_count,
                 COALESCE(SUM(CASE WHEN status IN ('completed', 'summary_ready', 'summary_failed') THEN 1 ELSE 0 END), 0) AS completed_count,
                 COALESCE(SUM(CASE WHEN doctor_viewed_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS viewed_count,
                 COALESCE(SUM(CASE WHEN doctor_viewed_at IS NOT NULL AND summary_json IS NOT NULL THEN 1 ELSE 0 END), 0) AS ready_before_view_count,
                 COALESCE(SUM(CASE WHEN json_array_length(COALESCE(red_flags_json, '[]')) > 0 THEN 1 ELSE 0 END), 0) AS red_flag_count,
                 AVG(CASE
                   WHEN status IN ('completed', 'summary_ready', 'summary_failed')
                    AND updated_at >= created_at
                    AND (julianday(updated_at) - julianday(created_at)) * 86400.0 <= 1800.0
                   THEN (julianday(updated_at) - julianday(created_at)) * 86400.0
                   ELSE NULL
                 END) AS avg_fill_sec
               FROM sessions
               WHERE visit_date BETWEEN ?1 AND ?2"#,
        )
        .bind(&from_str)
        .bind(&to_str)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("sqlite compute_metrics funnel failed: {e}"))?;

        let subjective_copied_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT a.session_id)
               FROM audit_logs a
               JOIN sessions s ON s.id = a.session_id
               WHERE s.visit_date BETWEEN ?1 AND ?2
                 AND a.event_type IN ('doctor_copied_subjective', 'doctor_copied_s')"#,
        )
        .bind(&from_str)
        .bind(&to_str)
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);

        let his_stats = if self.his.supports_queue() {
            let key_rows = sqlx::query(
                r#"SELECT DISTINCT visit_date, kcstmr
                   FROM sessions
                   WHERE visit_date BETWEEN ?1 AND ?2
                     AND kcstmr IS NOT NULL
                     AND step1_json IS NOT NULL"#,
            )
            .bind(&from_str)
            .bind(&to_str)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            let mut intake_keys: HashSet<(NaiveDate, String)> =
                HashSet::with_capacity(key_rows.len());
            for row in key_rows {
                if let (Ok(d_str), Ok(k)) = (
                    row.try_get::<String, _>("visit_date"),
                    row.try_get::<String, _>("kcstmr"),
                ) {
                    if let Ok(d) = parse_date(&d_str) {
                        intake_keys.insert((d, k.trim().to_string()));
                    }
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
            from_date: from_str,
            to_date: to_str,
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
        let now_str = fmt_utc(Utc::now());
        let row = sqlx::query(
            r#"SELECT s.*, f.status AS feedback_status
               FROM sessions s
               LEFT JOIN feedback_requests f ON f.session_id = s.id
               WHERE s.id = ?1
                 AND s.expires_at > ?2
               LIMIT 1"#,
        )
        .bind(session_id.to_string())
        .bind(now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite get_session_detail failed: {e}"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let s = map_sqlite_row(&row)?;
        let viewed_str: Option<String> = row.try_get("doctor_viewed_at").unwrap_or(None);
        let viewed_at = parse_opt_utc(viewed_str)?;
        let feedback_status: Option<String> = row.try_get("feedback_status").unwrap_or(None);
        let copyable_text =
            format_copyable_subjective_text(s.step1.as_ref(), s.summary.as_ref(), &s.red_flags);

        Ok(Some(StaffSessionDetail {
            session_id: s.id.to_string(),
            visit_date: fmt_date(s.visit_date),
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
            r#"UPDATE sessions
               SET doctor_viewed_at = COALESCE(doctor_viewed_at, ?2)
               WHERE id = ?1"#,
        )
        .bind(session_id.to_string())
        .bind(fmt_utc(now))
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite mark_session_viewed failed: {e}"))?;
        Ok(())
    }
}

#[async_trait]
impl FeedbackDataStore for SqliteIntakeStore {
    async fn upsert_opt_in(
        &self,
        input: CreateFeedbackOptIn,
    ) -> Result<FeedbackRequestRow, String> {
        let id = Uuid::new_v4().to_string();
        let now_str = fmt_utc(Utc::now());
        let consent_str = fmt_utc(input.consent_at);
        let row = sqlx::query(
            r#"INSERT INTO feedback_requests (
                 id, session_id, visit_date, kcstmr, masked_name, phone, phone_hash, kcstmr_hash,
                 consent_version, consent_at, status, handle_status, created_at, updated_at
               )
               VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'waiting_visit', 'open', ?11, ?11)
               ON CONFLICT (session_id) DO UPDATE SET
                 kcstmr = COALESCE(excluded.kcstmr, feedback_requests.kcstmr),
                 masked_name = COALESCE(excluded.masked_name, feedback_requests.masked_name),
                 phone = COALESCE(excluded.phone, feedback_requests.phone),
                 phone_hash = COALESCE(excluded.phone_hash, feedback_requests.phone_hash),
                 kcstmr_hash = COALESCE(excluded.kcstmr_hash, feedback_requests.kcstmr_hash),
                 consent_version = excluded.consent_version,
                 consent_at = excluded.consent_at,
                 updated_at = excluded.updated_at
               WHERE feedback_requests.status = 'waiting_visit'
               RETURNING *"#,
        )
        .bind(&id)
        .bind(input.session_id.to_string())
        .bind(fmt_date(input.visit_date))
        .bind(input.kcstmr)
        .bind(input.masked_name)
        .bind(input.phone)
        .bind(input.phone_hash)
        .bind(input.kcstmr_hash)
        .bind(input.consent_version)
        .bind(consent_str)
        .bind(now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite upsert_opt_in failed: {e}"))?;

        if let Some(r) = row {
            return map_sqlite_feedback_row(&r);
        }
        self.get_opt_in_by_session(input.session_id)
            .await?
            .ok_or_else(|| "feedback request missing after upsert".to_string())
    }

    async fn get_opt_in_by_session(
        &self,
        session_id: Uuid,
    ) -> Result<Option<FeedbackRequestRow>, String> {
        let row = sqlx::query("SELECT * FROM feedback_requests WHERE session_id = ?1 LIMIT 1")
            .bind(session_id.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("sqlite get_opt_in_by_session failed: {e}"))?;
        row.map(|r| map_sqlite_feedback_row(&r)).transpose()
    }

    async fn sync_kcstmr_by_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        kcstmr_hash: &str,
        masked_name: &str,
    ) -> Result<(), String> {
        let clean_key = kcstmr.trim();
        let now_str = fmt_utc(Utc::now());
        sqlx::query(
            r#"UPDATE feedback_requests
               SET kcstmr = ?2,
                   kcstmr_hash = ?3,
                   masked_name = COALESCE(NULLIF(masked_name, ''), NULLIF(?4, '')),
                   updated_at = ?5
               WHERE session_id = ?1 AND kcstmr IS NULL"#,
        )
        .bind(session_id.to_string())
        .bind(clean_key)
        .bind(kcstmr_hash)
        .bind(masked_name)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite sync_kcstmr_by_session failed: {e}"))?;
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
        let min_date = fmt_date((now - Duration::days(3)).date_naive());
        let waiting = sqlx::query(
            r#"SELECT id, visit_date, kcstmr
               FROM feedback_requests
               WHERE status = 'waiting_visit'
                 AND kcstmr IS NOT NULL
                 AND visit_date >= ?1
               LIMIT 100"#,
        )
        .bind(min_date)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("sqlite schedule_finished_visits select failed: {e}"))?;

        if waiting.is_empty() {
            return Ok(0);
        }

        let mut scheduled_count: u64 = 0;
        let now_str = fmt_utc(now);
        for row in waiting {
            let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
            let visit_str: String = row.try_get("visit_date").map_err(|e| e.to_string())?;
            let visit_date = parse_date(&visit_str)?;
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
                r#"UPDATE feedback_requests
                   SET status = 'scheduled',
                       visit_ended_at = ?2,
                       send_after = ?3,
                       updated_at = ?4
                   WHERE id = ?1 AND status = 'waiting_visit'"#,
            )
            .bind(&id_str)
            .bind(fmt_utc(ended_at))
            .bind(fmt_utc(send_after))
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("sqlite schedule_finished_visits update failed: {e}"))?;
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
        let now_str = fmt_utc(now);
        let lease_exp_str = fmt_utc(lease_exp);

        let row = sqlx::query(
            r#"UPDATE feedback_requests
               SET status = 'sending',
                   lease_id = ?2,
                   lease_expires_at = ?3,
                   updated_at = ?1
               WHERE id = (
                 SELECT id
                 FROM feedback_requests
                 WHERE (status = 'scheduled' AND send_after <= ?1)
                    OR (status = 'sending' AND lease_expires_at < ?1)
                 ORDER BY CASE WHEN send_after IS NULL THEN 1 ELSE 0 END, send_after ASC
                 LIMIT 1
               )
               RETURNING id, visit_date, kcstmr, masked_name, phone, phone_hash, kcstmr_hash"#,
        )
        .bind(now_str)
        .bind(lease_id.to_string())
        .bind(lease_exp_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite claim_due_feedback_job failed: {e}"))?;

        row.map(|r| {
            let id_str: String = r.try_get("id").map_err(|e| e.to_string())?;
            let visit_str: String = r.try_get("visit_date").map_err(|e| e.to_string())?;
            Ok(FeedbackJob {
                id: parse_uuid(&id_str)?,
                lease_id,
                visit_date: parse_date(&visit_str)?,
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
        if phone_hash.is_none() && kcstmr_hash.is_none() {
            return Ok(None);
        }

        let opted: i64 = sqlx::query_scalar(
            r#"SELECT EXISTS(
                 SELECT 1 FROM feedback_opt_outs
                 WHERE (?1 IS NOT NULL AND target_hash = ?1)
                    OR (?2 IS NOT NULL AND target_hash = ?2)
               )"#,
        )
        .bind(phone_hash)
        .bind(kcstmr_hash)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("sqlite opt-out check failed: {e}"))?;

        if opted != 0 {
            return Ok(Some("opted_out"));
        }

        let cutoff = fmt_utc(now - Duration::days(min_days_between));
        let in_cooldown: i64 = sqlx::query_scalar(
            r#"SELECT EXISTS(
                 SELECT 1 FROM feedback_requests
                 WHERE sent_at IS NOT NULL
                   AND sent_at > ?1
                   AND (
                     (?2 IS NOT NULL AND phone_hash = ?2)
                     OR (?3 IS NOT NULL AND kcstmr_hash = ?3)
                   )
               )"#,
        )
        .bind(cutoff)
        .bind(phone_hash)
        .bind(kcstmr_hash)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("sqlite cooldown check failed: {e}"))?;

        if in_cooldown != 0 {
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
            r#"UPDATE feedback_requests
               SET status = 'sent',
                   channel_used = ?3,
                   token_hash = ?4,
                   token_expires_at = ?5,
                   sent_at = ?6,
                   send_error = NULL,
                   lease_id = NULL,
                   lease_expires_at = NULL,
                   updated_at = ?6
               WHERE id = ?1 AND lease_id = ?2 AND status = 'sending'"#,
        )
        .bind(id.to_string())
        .bind(lease_id.to_string())
        .bind(channel)
        .bind(token_hash)
        .bind(fmt_utc(token_expires_at))
        .bind(fmt_utc(now))
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite mark_feedback_sent failed: {e}"))?;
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
            r#"UPDATE feedback_requests
               SET status = ?3,
                   channel_used = COALESCE(channel_used, 'none'),
                   send_error = ?4,
                   lease_id = NULL,
                   lease_expires_at = NULL,
                   updated_at = ?5
               WHERE id = ?1 AND lease_id = ?2 AND status = 'sending'"#,
        )
        .bind(id.to_string())
        .bind(lease_id.to_string())
        .bind(status)
        .bind(error)
        .bind(fmt_utc(now))
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite mark_feedback_terminal failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn get_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        let row = sqlx::query("SELECT * FROM feedback_requests WHERE token_hash = ?1 LIMIT 1")
            .bind(token_hash)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("sqlite get_by_token_hash failed: {e}"))?;
        row.map(|r| map_sqlite_public_feedback(&r)).transpose()
    }

    async fn submit_rating(
        &self,
        token_hash: &str,
        rating: i16,
        comment: Option<&str>,
        routed_to: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PublicFeedbackRecord>, String> {
        let now_str = fmt_utc(now);
        let row = sqlx::query(
            r#"UPDATE feedback_requests
               SET rating = ?2,
                   comment = ?3,
                   routed_to = ?4,
                   rated_at = ?5,
                   status = 'rated',
                   updated_at = ?5
               WHERE token_hash = ?1
                 AND rated_at IS NULL
                 AND status = 'sent'
                 AND token_expires_at > ?5
               RETURNING *"#,
        )
        .bind(token_hash)
        .bind(i64::from(rating))
        .bind(comment)
        .bind(routed_to)
        .bind(now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite submit_rating failed: {e}"))?;
        row.map(|r| map_sqlite_public_feedback(&r)).transpose()
    }

    async fn mark_email_sent(&self, id: Uuid, now: DateTime<Utc>) -> Result<(), String> {
        let now_str = fmt_utc(now);
        sqlx::query(
            "UPDATE feedback_requests SET email_sent_at = ?2, updated_at = ?2 WHERE id = ?1",
        )
        .bind(id.to_string())
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite mark_email_sent failed: {e}"))?;
        Ok(())
    }

    async fn mark_google_clicked(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let now_str = fmt_utc(now);
        let res = sqlx::query(
            r#"UPDATE feedback_requests
               SET google_clicked_at = COALESCE(google_clicked_at, ?2),
                   updated_at = ?2
               WHERE token_hash = ?1"#,
        )
        .bind(token_hash)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite mark_google_clicked failed: {e}"))?;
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
        let now_str = fmt_utc(now);
        for hash in [rec.phone_hash, rec.kcstmr_hash].into_iter().flatten() {
            sqlx::query(
                "INSERT INTO feedback_opt_outs (target_hash, created_at) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            )
            .bind(hash)
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("sqlite opt_out insert failed: {e}"))?;
        }
        sqlx::query(
            "UPDATE feedback_requests SET status = 'opted_out', updated_at = ?2 WHERE id = ?1",
        )
        .bind(rec.id.to_string())
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite opt_out update failed: {e}"))?;
        Ok(true)
    }

    async fn expire_and_purge_feedback(&self, now: DateTime<Utc>) -> Result<(u64, u64), String> {
        let now_str = fmt_utc(now);
        let expired = sqlx::query(
            r#"UPDATE feedback_requests
               SET status = 'expired', updated_at = ?1
               WHERE status = 'sent' AND token_expires_at <= ?1"#,
        )
        .bind(&now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite expire feedback failed: {e}"))?
        .rows_affected();

        let purge_before = fmt_utc(now - Duration::days(14));
        let purged = sqlx::query(
            r#"UPDATE feedback_requests
               SET phone = NULL, updated_at = ?1
               WHERE phone IS NOT NULL
                 AND updated_at < ?2
                 AND status IN ('rated', 'expired', 'failed', 'opted_out', 'skipped_cooldown')"#,
        )
        .bind(&now_str)
        .bind(purge_before)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite purge feedback phone failed: {e}"))?
        .rows_affected();

        Ok((expired, purged))
    }

    async fn list_feedback_for_staff(
        &self,
        filter: &FeedbackListFilter,
    ) -> Result<FeedbackListResult, String> {
        let mut qb: QueryBuilder<'_, Sqlite> =
            QueryBuilder::new("SELECT * FROM feedback_requests WHERE 1=1");
        if let Some(ref s) = filter.status {
            if !s.is_empty() && s != "all" {
                qb.push(" AND status = ").push_bind(s);
            }
        }
        if let Some(r) = filter.rating {
            qb.push(" AND rating = ").push_bind(i64::from(r));
        }
        if let Some(from) = filter.from_date {
            qb.push(" AND visit_date >= ").push_bind(fmt_date(from));
        }
        if let Some(to) = filter.to_date {
            qb.push(" AND visit_date <= ").push_bind(fmt_date(to));
        }
        qb.push(" ORDER BY created_at DESC LIMIT 200");

        let rows = qb
            .build()
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("sqlite list_feedback_for_staff failed: {e}"))?;

        let mut items = Vec::with_capacity(rows.len());
        for r in &rows {
            items.push(map_sqlite_feedback_row(r)?);
        }

        let stats_row = sqlx::query(
            r#"SELECT
                 COUNT(*) AS total_requests,
                 COALESCE(SUM(CASE WHEN sent_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS sent_count,
                 COALESCE(SUM(CASE WHEN rating IS NOT NULL THEN 1 ELSE 0 END), 0) AS rated_count,
                 AVG(CAST(rating AS REAL)) AS avg_rating,
                 COALESCE(SUM(CASE WHEN rating = 5 THEN 1 ELSE 0 END), 0) AS five_star_count,
                 COALESCE(SUM(CASE WHEN rating BETWEEN 1 AND 4 THEN 1 ELSE 0 END), 0) AS low_star_count,
                 COALESCE(SUM(CASE WHEN rating BETWEEN 1 AND 4 AND handle_status <> 'resolved' THEN 1 ELSE 0 END), 0) AS open_low_star_count,
                 COALESCE(SUM(CASE WHEN channel_used = 'line' AND sent_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS line_sent_count,
                 COALESCE(SUM(CASE WHEN channel_used = 'sms' AND sent_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS sms_sent_count,
                 COALESCE(SUM(CASE WHEN google_clicked_at IS NOT NULL THEN 1 ELSE 0 END), 0) AS google_click_count,
                 COALESCE(SUM(CASE WHEN rating = 1 THEN 1 ELSE 0 END), 0) AS s1,
                 COALESCE(SUM(CASE WHEN rating = 2 THEN 1 ELSE 0 END), 0) AS s2,
                 COALESCE(SUM(CASE WHEN rating = 3 THEN 1 ELSE 0 END), 0) AS s3,
                 COALESCE(SUM(CASE WHEN rating = 4 THEN 1 ELSE 0 END), 0) AS s4,
                 COALESCE(SUM(CASE WHEN rating = 5 THEN 1 ELSE 0 END), 0) AS s5
               FROM feedback_requests"#,
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("sqlite feedback stats failed: {e}"))?;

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
        let now_str = fmt_utc(now);
        let row = sqlx::query(
            r#"UPDATE feedback_requests
               SET handle_status = ?2,
                   handle_note = ?3,
                   handled_at = ?4,
                   updated_at = ?4
               WHERE id = ?1
               RETURNING *"#,
        )
        .bind(id.to_string())
        .bind(handle_status)
        .bind(handle_note)
        .bind(now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite update_feedback_handling failed: {e}"))?;

        row.map(|r| map_sqlite_feedback_row(&r)).transpose()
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
            r#"UPDATE feedback_requests
               SET status = 'scheduled',
                   visit_ended_at = ?2,
                   send_after = ?3,
                   updated_at = ?2
               WHERE session_id = ?1 AND status = 'waiting_visit'"#,
        )
        .bind(session_id.to_string())
        .bind(fmt_utc(now))
        .bind(fmt_utc(send_after))
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite schedule_manual_finish failed: {e}"))?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl SettingsStore for SqliteIntakeStore {
    async fn load_settings(&self) -> Result<HashMap<String, Value>, String> {
        let exists: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'app_settings')",
        )
        .fetch_one(&self.pool)
        .await
        .unwrap_or(0);
        if exists == 0 {
            return Ok(HashMap::new());
        }

        let rows = sqlx::query("SELECT key, value_json FROM app_settings")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("sqlite load_settings failed: {e}"))?;

        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let k: String = row.try_get("key").map_err(|e| e.to_string())?;
            let v_str: String = row.try_get("value_json").map_err(|e| e.to_string())?;
            if let Ok(v) = serde_json::from_str::<Value>(&v_str) {
                out.insert(k, v);
            }
        }
        Ok(out)
    }

    async fn save_setting(&self, key: &str, value: &Value) -> Result<(), String> {
        let now_str = fmt_utc(Utc::now());
        let val_str = serde_json::to_string(value).map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO app_settings (key, value_json, updated_at)
               VALUES (?1, ?2, ?3)
               ON CONFLICT (key) DO UPDATE SET
                 value_json = excluded.value_json,
                 updated_at = excluded.updated_at"#,
        )
        .bind(key)
        .bind(val_str)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite save_setting failed: {e}"))?;
        Ok(())
    }
}
