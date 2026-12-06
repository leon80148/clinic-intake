use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use sqlx::postgres::{PgPoolOptions, PgRow};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::config::PgConfig;
use crate::db::{
    CreateSessionInput, IdentityPatch, IntakeDataStore, RegisteredPatientMatch, StoredIntakeSession,
};
use crate::his::standalone::StandaloneHisAdapter;
use crate::his::{HisAdapter, HisMode};
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::roc_date::naive_date_to_roc;
use crate::types::{
    IntakeIdentifyMethod, IntakeMatchMode, IntakeObjectiveSummary, IntakeRedFlag,
    IntakeSessionStatus, IntakeStep1Data, IntakeStep2Answer, IntakeStep2Question,
    IntakeStep2Source,
};

pub(super) fn map_row(row: &PgRow) -> Result<StoredIntakeSession, String> {
    let step1_val: Option<Value> = row.try_get("step1_json").map_err(|e| e.to_string())?;
    let q_val: Option<Value> = row
        .try_get("step2_questions_json")
        .map_err(|e| e.to_string())?;
    let a_val: Option<Value> = row
        .try_get("step2_answers_json")
        .map_err(|e| e.to_string())?;
    let rf_val: Option<Value> = row.try_get("red_flags_json").map_err(|e| e.to_string())?;
    let sum_val: Option<Value> = row.try_get("summary_json").map_err(|e| e.to_string())?;

    let match_mode_str: String = row.try_get("match_mode").map_err(|e| e.to_string())?;
    let id_method_str: String = row.try_get("identify_method").map_err(|e| e.to_string())?;
    let status_str: String = row.try_get("status").map_err(|e| e.to_string())?;
    let step2_src: Option<String> = row.try_get("step2_source").map_err(|e| e.to_string())?;

    Ok(StoredIntakeSession {
        id: row.try_get("id").map_err(|e| e.to_string())?,
        visit_date: row.try_get("visit_date").map_err(|e| e.to_string())?,
        session_token_hash: row
            .try_get("session_token_hash")
            .map_err(|e| e.to_string())?,
        kcstmr: row.try_get("kcstmr").map_err(|e| e.to_string())?,
        match_mode: IntakeMatchMode::from_db(&match_mode_str),
        identify_method: IntakeIdentifyMethod::from_db(&id_method_str),
        birth_date_hash: row.try_get("birth_date_hash").map_err(|e| e.to_string())?,
        id_last4_hash: row.try_get("id_last4_hash").map_err(|e| e.to_string())?,
        name_hash: row.try_get("name_hash").map_err(|e| e.to_string())?,
        masked_display_name: row
            .try_get("masked_display_name")
            .map_err(|e| e.to_string())?,
        confirmed_identity: row
            .try_get("confirmed_identity")
            .map_err(|e| e.to_string())?,
        consent_version: row.try_get("consent_version").map_err(|e| e.to_string())?,
        consent_at: row.try_get("consent_at").map_err(|e| e.to_string())?,
        status: IntakeSessionStatus::from_db(&status_str),
        step1: step1_val.and_then(|v| serde_json::from_value(v).ok()),
        step2_source: step2_src.as_deref().and_then(IntakeStep2Source::from_db),
        step2_questions: q_val
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        step2_answers: a_val
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        red_flags: rf_val
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        summary: sum_val.and_then(|v| serde_json::from_value(v).ok()),
        summary_model: row.try_get("summary_model").map_err(|e| e.to_string())?,
        summary_prompt_ver: row
            .try_get("summary_prompt_ver")
            .map_err(|e| e.to_string())?,
        summary_error: row.try_get("summary_error").map_err(|e| e.to_string())?,
        created_at: row.try_get("created_at").map_err(|e| e.to_string())?,
        updated_at: row.try_get("updated_at").map_err(|e| e.to_string())?,
    })
}

pub struct PostgresIntakeStore {
    pub(super) pool: PgPool,
    pub(super) his: Arc<dyn HisAdapter>,
}

impl PostgresIntakeStore {
    pub async fn connect_pool(cfg: &PgConfig) -> Result<PgPool, String> {
        PgPoolOptions::new()
            .max_connections(10)
            .acquire_timeout(std::time::Duration::from_secs(5))
            .connect(&cfg.connection_url())
            .await
            .map_err(|e| format!("PostgreSQL connect failed: {e}"))
    }

    pub async fn connect(cfg: &PgConfig) -> Result<Self, String> {
        let pool = Self::connect_pool(cfg).await?;
        Ok(Self::from_pool_and_his(
            pool,
            Arc::new(StandaloneHisAdapter),
        ))
    }

    pub fn from_pool_and_his(pool: PgPool, his: Arc<dyn HisAdapter>) -> Self {
        Self { pool, his }
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    pub fn his_adapter(&self) -> &Arc<dyn HisAdapter> {
        &self.his
    }
}

fn parse_roc_to_naive_date(roc: &str) -> NaiveDate {
    let trimmed = roc.trim();
    if (6..=7).contains(&trimmed.len()) && trimmed.chars().all(|c| c.is_ascii_digit()) {
        let padded = format!("{trimmed:0>7}");
        if let (Ok(y), Ok(m), Ok(d)) = (
            padded[0..3].parse::<i32>(),
            padded[3..5].parse::<u32>(),
            padded[5..7].parse::<u32>(),
        ) {
            if let Some(nd) = NaiveDate::from_ymd_opt(y + 1911, m, d) {
                return nd;
            }
        }
    }
    Utc::now().date_naive()
}

fn roc_or_iso(roc: &str) -> String {
    parse_roc_to_naive_date(roc).format("%Y-%m-%d").to_string()
}

#[async_trait]
impl IntakeDataStore for PostgresIntakeStore {
    fn his_mode(&self) -> HisMode {
        self.his.mode()
    }

    async fn check_health(&self) -> bool {
        sqlx::query("SELECT 1").execute(&self.pool).await.is_ok()
    }

    async fn find_today_registered_matches(
        &self,
        today_roc: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        let visit_date = parse_roc_to_naive_date(today_roc);
        let birth_iso = roc_or_iso(birth_roc);
        self.his
            .find_today_registered_matches(
                visit_date,
                today_roc,
                &birth_iso,
                birth_roc,
                method,
                normalized_identifier,
                include_completed,
            )
            .await
    }

    async fn get_patient_name(&self, kcstmr: &str) -> Result<Option<String>, String> {
        self.his.get_patient_name(kcstmr).await
    }

    async fn get_recent_visits(
        &self,
        kcstmr: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        let _ = naive_date_to_roc(before);
        self.his.get_recent_visits(kcstmr, before).await
    }

    async fn get_patient_history(
        &self,
        kcstmr: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        self.his.get_patient_history(kcstmr).await
    }

    async fn create_session(
        &self,
        input: CreateSessionInput,
    ) -> Result<StoredIntakeSession, String> {
        let expires_at: DateTime<Utc> = Utc::now() + chrono::Duration::days(input.retention_days);
        let row = sqlx::query(
            r#"INSERT INTO intake.sessions (
                visit_date, session_token_hash, kcstmr, match_mode, identify_method,
                birth_date_hash, id_last4_hash, name_hash, masked_display_name,
                confirmed_identity, consent_version, consent_at, status, expires_at
              ) VALUES (
                $1, $2, $3, $4, $5,
                $6, $7, $8, $9,
                $10, $11, NOW(), 'created', $12
              ) RETURNING *"#,
        )
        .bind(input.visit_date)
        .bind(&input.session_token_hash)
        .bind(&input.kcstmr)
        .bind(input.match_mode.as_str())
        .bind(input.identify_method.as_str())
        .bind(&input.birth_date_hash)
        .bind(&input.id_last4_hash)
        .bind(&input.name_hash)
        .bind(&input.masked_display_name)
        .bind(input.confirmed_identity)
        .bind(&input.consent_version)
        .bind(expires_at)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("create_session failed: {e}"))?;

        map_row(&row)
    }

    async fn get_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<StoredIntakeSession>, String> {
        let row = sqlx::query(
            "SELECT * FROM intake.sessions WHERE session_token_hash = $1 AND expires_at > NOW() LIMIT 1",
        )
        .bind(token_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("get_session failed: {e}"))?;

        row.as_ref().map(map_row).transpose()
    }

    async fn update_identity(
        &self,
        session_id: Uuid,
        patch: IdentityPatch,
    ) -> Result<Option<StoredIntakeSession>, String> {
        let current = sqlx::query("SELECT * FROM intake.sessions WHERE id = $1 LIMIT 1")
            .bind(session_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("fetch session for update failed: {e}"))?;
        let Some(cur_row) = current else {
            return Ok(None);
        };
        let cur = map_row(&cur_row)?;

        let new_kcstmr = patch.kcstmr.unwrap_or(cur.kcstmr);
        let new_mode = patch.match_mode.unwrap_or(cur.match_mode);
        let new_id4 = patch.id_last4_hash.unwrap_or(cur.id_last4_hash);
        let new_name = patch.name_hash.unwrap_or(cur.name_hash);
        let new_masked = patch.masked_display_name.unwrap_or(cur.masked_display_name);

        let updated = sqlx::query(
            r#"UPDATE intake.sessions
               SET kcstmr = $2, match_mode = $3, id_last4_hash = $4,
                   name_hash = $5, masked_display_name = $6,
                   confirmed_identity = $7, updated_at = NOW()
               WHERE id = $1 RETURNING *"#,
        )
        .bind(session_id)
        .bind(&new_kcstmr)
        .bind(new_mode.as_str())
        .bind(&new_id4)
        .bind(&new_name)
        .bind(&new_masked)
        .bind(patch.confirmed_identity)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("update_identity failed: {e}"))?;

        updated.as_ref().map(map_row).transpose()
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
        sqlx::query(
            r#"UPDATE intake.sessions
               SET ddx_json = CASE WHEN step1_json IS DISTINCT FROM $2 THEN NULL ELSE ddx_json END,
                   step1_json = $2, red_flags_json = $3, step2_source = $4,
                   step2_questions_json = $5, status = $6, updated_at = NOW()
               WHERE id = $1"#,
        )
        .bind(session_id)
        .bind(serde_json::to_value(step1).map_err(|e| e.to_string())?)
        .bind(serde_json::to_value(red_flags).map_err(|e| e.to_string())?)
        .bind(step2_source.as_str())
        .bind(serde_json::to_value(step2_questions).map_err(|e| e.to_string())?)
        .bind(status.as_str())
        .execute(&self.pool)
        .await
        .map_err(|e| format!("save_step1 failed: {e}"))?;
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
        sqlx::query(
            r#"UPDATE intake.sessions
               SET step2_answers_json = $2,
                   step2_source = COALESCE($3, step2_source),
                   red_flags_json = $4,
                   status = $5,
                   updated_at = NOW()
               WHERE id = $1"#,
        )
        .bind(session_id)
        .bind(serde_json::to_value(step2_answers).map_err(|e| e.to_string())?)
        .bind(step2_source.map(IntakeStep2Source::as_str))
        .bind(serde_json::to_value(red_flags).map_err(|e| e.to_string())?)
        .bind(status.as_str())
        .execute(&self.pool)
        .await
        .map_err(|e| format!("save_step2 failed: {e}"))?;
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
        let summary_val = match summary {
            Some(s) => Some(serde_json::to_value(s).map_err(|e| e.to_string())?),
            None => None,
        };
        sqlx::query(
            r#"UPDATE intake.sessions
               SET status = $2, summary_json = $3, summary_model = $4,
                   summary_prompt_ver = $5, summary_error = $6, updated_at = NOW()
               WHERE id = $1"#,
        )
        .bind(session_id)
        .bind(status.as_str())
        .bind(summary_val)
        .bind(model)
        .bind(prompt_ver)
        .bind(error)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("save_summary failed: {e}"))?;
        Ok(())
    }

    async fn write_audit_log(
        &self,
        session_id: Option<Uuid>,
        event_type: &str,
        actor_type: &str,
        meta: Value,
    ) -> Result<(), String> {
        sqlx::query(
            r#"INSERT INTO intake.audit_logs (session_id, event_type, actor_type, meta_json)
               VALUES ($1, $2, $3, $4)"#,
        )
        .bind(session_id)
        .bind(event_type)
        .bind(actor_type)
        .bind(meta)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("write_audit_log failed: {e}"))?;
        Ok(())
    }

    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        let res = sqlx::query("DELETE FROM intake.sessions WHERE expires_at < NOW()")
            .execute(&self.pool)
            .await
            .map_err(|e| format!("retention cleanup failed: {e}"))?;
        let deleted = res.rows_affected();
        let _ = self
            .write_audit_log(
                None,
                "retention_cleanup",
                "system",
                json!({ "deletedCount": deleted }),
            )
            .await;
        Ok(deleted)
    }

    async fn list_today_unmatched_sessions(
        &self,
        visit_date: NaiveDate,
    ) -> Result<Vec<StoredIntakeSession>, String> {
        let rows = sqlx::query(
            r#"SELECT *
               FROM intake.sessions
               WHERE visit_date = $1
                 AND kcstmr IS NULL
                 AND match_mode = 'unmatched_fallback'
                 AND confirmed_identity = TRUE
                 AND expires_at > NOW()
                 AND (id_last4_hash IS NOT NULL OR name_hash IS NOT NULL)
               ORDER BY created_at ASC
               LIMIT 50"#,
        )
        .bind(visit_date)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("list_today_unmatched_sessions failed: {e}"))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(map_row(row)?);
        }
        Ok(out)
    }

    async fn list_today_registered_patients(
        &self,
        today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        let visit_date = parse_roc_to_naive_date(today_roc);
        self.his
            .list_today_registered_patients(visit_date, today_roc)
            .await
    }

    async fn claim_unmatched_session(
        &self,
        session_id: Uuid,
        kcstmr: &str,
        masked_display_name: &str,
    ) -> Result<bool, String> {
        let clean_key = kcstmr.trim();
        let res = sqlx::query(
            r#"UPDATE intake.sessions
               SET kcstmr = $2,
                   match_mode = 'claimed',
                   claimed_at = NOW(),
                   masked_display_name = COALESCE(NULLIF(masked_display_name, ''), NULLIF($3, '')),
                   updated_at = NOW()
               WHERE id = $1
                 AND kcstmr IS NULL
                 AND match_mode = 'unmatched_fallback'"#,
        )
        .bind(session_id)
        .bind(clean_key)
        .bind(masked_display_name)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("claim_unmatched_session failed: {e}"))?;

        Ok(res.rows_affected() > 0)
    }

    async fn get_patient_mobile(&self, kcstmr: &str) -> Result<Option<String>, String> {
        self.his.get_patient_mobile(kcstmr).await
    }
}

#[allow(dead_code)]
fn _keep_naive_date_import(_: NaiveDate) {}

#[async_trait]
impl crate::ai::ddx::DdxJobStore for PostgresIntakeStore {
    async fn claim_ddx(&self) -> Result<Option<crate::ai::ddx::DdxJob>, String> {
        let lease = Uuid::new_v4();
        let row = sqlx::query(include_str!("claim_ddx.sql"))
            .bind(lease.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("claim_ddx failed: {e}"))?;
        row.map(|row| {
            Ok(crate::ai::ddx::DdxJob {
                id: row.try_get("id").map_err(|e| e.to_string())?,
                lease,
                step1: row.try_get("step1_json").map_err(|e| e.to_string())?,
            })
        })
        .transpose()
    }

    async fn finish_ddx(&self, job: &crate::ai::ddx::DdxJob, result: Value) -> Result<(), String> {
        sqlx::query("UPDATE intake.sessions SET ddx_json = $2, updated_at = NOW() WHERE id = $1 AND step1_json = $3 AND ddx_json->>'lease' = $4 AND expires_at > NOW()")
            .bind(job.id).bind(result).bind(&job.step1).bind(job.lease.to_string())
            .execute(&self.pool).await.map_err(|e| format!("finish_ddx failed: {e}"))?;
        Ok(())
    }
}
