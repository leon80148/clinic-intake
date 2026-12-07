use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Row, SqlitePool};
use uuid::Uuid;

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

pub(super) fn fmt_utc(dt: DateTime<Utc>) -> String {
    dt.format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string()
}

pub(super) fn parse_utc(raw: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| format!("invalid UTC timestamp {raw:?}: {e}"))
}

pub(super) fn parse_opt_utc(raw: Option<String>) -> Result<Option<DateTime<Utc>>, String> {
    raw.map(|s| parse_utc(&s)).transpose()
}

pub(super) fn fmt_date(d: NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub(super) fn parse_date(raw: &str) -> Result<NaiveDate, String> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d").map_err(|e| format!("invalid date {raw:?}: {e}"))
}

pub(super) fn parse_uuid(raw: &str) -> Result<Uuid, String> {
    Uuid::from_str(raw.trim()).map_err(|e| format!("invalid uuid {raw:?}: {e}"))
}

pub(super) fn parse_json_opt(raw: Option<String>) -> Option<Value> {
    raw.and_then(|s| serde_json::from_str(&s).ok())
}

pub(super) fn map_sqlite_row(row: &SqliteRow) -> Result<StoredIntakeSession, String> {
    let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
    let visit_str: String = row.try_get("visit_date").map_err(|e| e.to_string())?;
    let consent_str: String = row.try_get("consent_at").map_err(|e| e.to_string())?;
    let created_str: String = row.try_get("created_at").map_err(|e| e.to_string())?;
    let updated_str: String = row.try_get("updated_at").map_err(|e| e.to_string())?;
    let confirmed_int: i64 = row
        .try_get("confirmed_identity")
        .map_err(|e| e.to_string())?;

    let step1_raw: Option<String> = row.try_get("step1_json").map_err(|e| e.to_string())?;
    let q_raw: Option<String> = row
        .try_get("step2_questions_json")
        .map_err(|e| e.to_string())?;
    let a_raw: Option<String> = row
        .try_get("step2_answers_json")
        .map_err(|e| e.to_string())?;
    let rf_raw: Option<String> = row.try_get("red_flags_json").map_err(|e| e.to_string())?;
    let sum_raw: Option<String> = row.try_get("summary_json").map_err(|e| e.to_string())?;

    let match_mode_str: String = row.try_get("match_mode").map_err(|e| e.to_string())?;
    let id_method_str: String = row.try_get("identify_method").map_err(|e| e.to_string())?;
    let status_str: String = row.try_get("status").map_err(|e| e.to_string())?;
    let step2_src: Option<String> = row.try_get("step2_source").map_err(|e| e.to_string())?;

    Ok(StoredIntakeSession {
        id: parse_uuid(&id_str)?,
        visit_date: parse_date(&visit_str)?,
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
        confirmed_identity: confirmed_int != 0,
        consent_version: row.try_get("consent_version").map_err(|e| e.to_string())?,
        consent_at: parse_utc(&consent_str)?,
        status: IntakeSessionStatus::from_db(&status_str),
        step1: parse_json_opt(step1_raw).and_then(|v| serde_json::from_value(v).ok()),
        step2_source: step2_src.as_deref().and_then(IntakeStep2Source::from_db),
        step2_questions: parse_json_opt(q_raw)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        step2_answers: parse_json_opt(a_raw)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        red_flags: parse_json_opt(rf_raw)
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default(),
        summary: parse_json_opt(sum_raw).and_then(|v| serde_json::from_value(v).ok()),
        summary_model: row.try_get("summary_model").map_err(|e| e.to_string())?,
        summary_prompt_ver: row
            .try_get("summary_prompt_ver")
            .map_err(|e| e.to_string())?,
        summary_error: row.try_get("summary_error").map_err(|e| e.to_string())?,
        created_at: parse_utc(&created_str)?,
        updated_at: parse_utc(&updated_str)?,
    })
}

pub struct SqliteIntakeStore {
    pub(super) pool: SqlitePool,
    pub(super) his: Arc<dyn HisAdapter>,
}

impl SqliteIntakeStore {
    pub async fn connect_pool(path: &Path) -> Result<SqlitePool, String> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create SQLite dir {}: {e}", parent.display()))?;
        }
        let opts = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true);
        SqlitePoolOptions::new()
            .max_connections(4)
            .acquire_timeout(Duration::from_secs(5))
            .connect_with(opts)
            .await
            .map_err(|e| format!("SQLite connect failed ({}): {e}", path.display()))
    }

    pub async fn connect(path: &Path) -> Result<Self, String> {
        let pool = Self::connect_pool(path).await?;
        Ok(Self::from_pool_and_his(
            pool,
            Arc::new(StandaloneHisAdapter),
        ))
    }

    pub fn from_pool_and_his(pool: SqlitePool, his: Arc<dyn HisAdapter>) -> Self {
        Self { pool, his }
    }

    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    pub fn his_adapter(&self) -> &Arc<dyn HisAdapter> {
        &self.his
    }
}

pub async fn backup_sqlite_file(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() {
        return Err(format!("source SQLite file not found: {}", src.display()));
    }
    if let Some(parent) = dst.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create backup dir {}: {e}", parent.display()))?;
    }
    let tmp = dst.with_extension("db.tmp");
    if tmp.exists() {
        let _ = std::fs::remove_file(&tmp);
    }

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .filename(src)
                .busy_timeout(Duration::from_secs(5)),
        )
        .await
        .map_err(|e| format!("open source SQLite failed: {e}"))?;

    let tmp_str = tmp
        .to_str()
        .ok_or_else(|| format!("non-UTF8 backup path: {}", tmp.display()))?;
    let vacuum_res = sqlx::query("VACUUM INTO ?1")
        .bind(tmp_str)
        .execute(&pool)
        .await;
    pool.close().await;
    if let Err(err) = vacuum_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("VACUUM INTO failed: {err}"));
    }

    let verify_pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(SqliteConnectOptions::new().filename(&tmp).read_only(true))
        .await
        .map_err(|e| format!("open backup snapshot for verification failed: {e}"))?;
    let integrity: Result<String, _> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&verify_pool)
        .await;
    verify_pool.close().await;
    match integrity {
        Ok(res) if res.eq_ignore_ascii_case("ok") => {}
        Ok(res) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("backup integrity_check failed: {res}"));
        }
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("backup integrity_check query failed: {err}"));
        }
    }

    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    std::fs::rename(&tmp, dst).map_err(|e| {
        format!(
            "finalize backup {} -> {}: {e}",
            tmp.display(),
            dst.display()
        )
    })?;
    Ok(())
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

fn canonical_json<T: serde::Serialize>(val: &T) -> Result<String, String> {
    let v = serde_json::to_value(val).map_err(|e| e.to_string())?;
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

#[async_trait]
impl IntakeDataStore for SqliteIntakeStore {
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
        let id = Uuid::new_v4().to_string();
        let now = Utc::now();
        let now_str = fmt_utc(now);
        let expires_str = fmt_utc(now + chrono::Duration::days(input.retention_days));
        let row = sqlx::query(
            r#"INSERT INTO sessions (
                id, visit_date, session_token_hash, kcstmr, match_mode, identify_method,
                birth_date_hash, id_last4_hash, name_hash, masked_display_name,
                confirmed_identity, consent_version, consent_at, status,
                red_flags_json, created_at, updated_at, expires_at
              ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10,
                ?11, ?12, ?13, 'created',
                '[]', ?13, ?13, ?14
              ) RETURNING *"#,
        )
        .bind(&id)
        .bind(fmt_date(input.visit_date))
        .bind(&input.session_token_hash)
        .bind(&input.kcstmr)
        .bind(input.match_mode.as_str())
        .bind(input.identify_method.as_str())
        .bind(&input.birth_date_hash)
        .bind(&input.id_last4_hash)
        .bind(&input.name_hash)
        .bind(&input.masked_display_name)
        .bind(i64::from(input.confirmed_identity))
        .bind(&input.consent_version)
        .bind(&now_str)
        .bind(&expires_str)
        .fetch_one(&self.pool)
        .await
        .map_err(|e| format!("sqlite create_session failed: {e}"))?;

        map_sqlite_row(&row)
    }

    async fn get_session_by_token_hash(
        &self,
        token_hash: &str,
    ) -> Result<Option<StoredIntakeSession>, String> {
        let now_str = fmt_utc(Utc::now());
        let row = sqlx::query(
            "SELECT * FROM sessions WHERE session_token_hash = ?1 AND expires_at > ?2 LIMIT 1",
        )
        .bind(token_hash)
        .bind(&now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite get_session failed: {e}"))?;

        row.as_ref().map(map_sqlite_row).transpose()
    }

    async fn update_identity(
        &self,
        session_id: Uuid,
        patch: IdentityPatch,
    ) -> Result<Option<StoredIntakeSession>, String> {
        let id_str = session_id.to_string();
        let current = sqlx::query("SELECT * FROM sessions WHERE id = ?1 LIMIT 1")
            .bind(&id_str)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("sqlite fetch session for update failed: {e}"))?;
        let Some(cur_row) = current else {
            return Ok(None);
        };
        let cur = map_sqlite_row(&cur_row)?;

        let new_kcstmr = patch.kcstmr.unwrap_or(cur.kcstmr);
        let new_mode = patch.match_mode.unwrap_or(cur.match_mode);
        let new_id4 = patch.id_last4_hash.unwrap_or(cur.id_last4_hash);
        let new_name = patch.name_hash.unwrap_or(cur.name_hash);
        let new_masked = patch.masked_display_name.unwrap_or(cur.masked_display_name);
        let now_str = fmt_utc(Utc::now());

        let updated = sqlx::query(
            r#"UPDATE sessions
               SET kcstmr = ?2, match_mode = ?3, id_last4_hash = ?4,
                   name_hash = ?5, masked_display_name = ?6,
                   confirmed_identity = ?7, updated_at = ?8
               WHERE id = ?1 RETURNING *"#,
        )
        .bind(&id_str)
        .bind(&new_kcstmr)
        .bind(new_mode.as_str())
        .bind(&new_id4)
        .bind(&new_name)
        .bind(&new_masked)
        .bind(i64::from(patch.confirmed_identity))
        .bind(&now_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite update_identity failed: {e}"))?;

        updated.as_ref().map(map_sqlite_row).transpose()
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
        let now_str = fmt_utc(Utc::now());
        let step1_json = canonical_json(step1)?;
        let rf_json = canonical_json(&red_flags)?;
        let q_json = canonical_json(&step2_questions)?;

        sqlx::query(
            r#"UPDATE sessions
               SET ddx_json = CASE WHEN step1_json IS NOT ?2 THEN NULL ELSE ddx_json END,
                   step1_json = ?2,
                   red_flags_json = ?3,
                   step2_source = ?4,
                   step2_questions_json = ?5,
                   status = ?6,
                   updated_at = ?7
               WHERE id = ?1"#,
        )
        .bind(session_id.to_string())
        .bind(step1_json)
        .bind(rf_json)
        .bind(step2_source.as_str())
        .bind(q_json)
        .bind(status.as_str())
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite save_step1 failed: {e}"))?;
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
        let now_str = fmt_utc(Utc::now());
        let ans_json = canonical_json(&step2_answers)?;
        let rf_json = canonical_json(&red_flags)?;

        sqlx::query(
            r#"UPDATE sessions
               SET step2_answers_json = ?2,
                   step2_source = COALESCE(?3, step2_source),
                   red_flags_json = ?4,
                   status = ?5,
                   updated_at = ?6
               WHERE id = ?1"#,
        )
        .bind(session_id.to_string())
        .bind(ans_json)
        .bind(step2_source.map(IntakeStep2Source::as_str))
        .bind(rf_json)
        .bind(status.as_str())
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite save_step2 failed: {e}"))?;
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
        let now_str = fmt_utc(Utc::now());
        let sum_json = summary.map(canonical_json).transpose()?;
        sqlx::query(
            r#"UPDATE sessions
               SET status = ?2, summary_json = ?3, summary_model = ?4,
                   summary_prompt_ver = ?5, summary_error = ?6, updated_at = ?7
               WHERE id = ?1"#,
        )
        .bind(session_id.to_string())
        .bind(status.as_str())
        .bind(sum_json)
        .bind(model)
        .bind(prompt_ver)
        .bind(error)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite save_summary failed: {e}"))?;
        Ok(())
    }

    async fn write_audit_log(
        &self,
        session_id: Option<Uuid>,
        event_type: &str,
        actor_type: &str,
        meta: Value,
    ) -> Result<(), String> {
        let now_str = fmt_utc(Utc::now());
        let meta_str = serde_json::to_string(&meta).map_err(|e| e.to_string())?;
        sqlx::query(
            r#"INSERT INTO audit_logs (session_id, event_type, actor_type, meta_json, created_at)
               VALUES (?1, ?2, ?3, ?4, ?5)"#,
        )
        .bind(session_id.map(|u| u.to_string()))
        .bind(event_type)
        .bind(actor_type)
        .bind(meta_str)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite write_audit_log failed: {e}"))?;
        Ok(())
    }

    async fn cleanup_expired_sessions(&self) -> Result<u64, String> {
        let now_str = fmt_utc(Utc::now());
        let res = sqlx::query("DELETE FROM sessions WHERE expires_at < ?1")
            .bind(&now_str)
            .execute(&self.pool)
            .await
            .map_err(|e| format!("sqlite retention cleanup failed: {e}"))?;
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
        let now_str = fmt_utc(Utc::now());
        let rows = sqlx::query(
            r#"SELECT *
               FROM sessions
               WHERE visit_date = ?1
                 AND kcstmr IS NULL
                 AND match_mode = 'unmatched_fallback'
                 AND confirmed_identity = 1
                 AND expires_at > ?2
                 AND (id_last4_hash IS NOT NULL OR name_hash IS NOT NULL)
               ORDER BY created_at ASC
               LIMIT 50"#,
        )
        .bind(fmt_date(visit_date))
        .bind(now_str)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("sqlite list_today_unmatched_sessions failed: {e}"))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(map_sqlite_row(row)?);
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
        let now_str = fmt_utc(Utc::now());
        let res = sqlx::query(
            r#"UPDATE sessions
               SET kcstmr = ?2,
                   match_mode = 'claimed',
                   claimed_at = ?4,
                   masked_display_name = COALESCE(NULLIF(masked_display_name, ''), NULLIF(?3, '')),
                   updated_at = ?4
               WHERE id = ?1
                 AND kcstmr IS NULL
                 AND match_mode = 'unmatched_fallback'"#,
        )
        .bind(session_id.to_string())
        .bind(clean_key)
        .bind(masked_display_name)
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite claim_unmatched_session failed: {e}"))?;

        Ok(res.rows_affected() > 0)
    }

    async fn get_patient_mobile(&self, kcstmr: &str) -> Result<Option<String>, String> {
        self.his.get_patient_mobile(kcstmr).await
    }
}

#[async_trait]
impl crate::ai::ddx::DdxJobStore for SqliteIntakeStore {
    async fn claim_ddx(&self) -> Result<Option<crate::ai::ddx::DdxJob>, String> {
        let lease = Uuid::new_v4();
        let now = Utc::now();
        let now_str = fmt_utc(now);
        let stale_str = fmt_utc(now - chrono::Duration::minutes(5));
        let processing_json = json!({
            "status": "processing",
            "lease": lease.to_string(),
            "claimedAt": now_str,
        })
        .to_string();

        let row = sqlx::query(
            r#"UPDATE sessions
               SET ddx_json = ?1,
                   updated_at = ?2
               WHERE id = (
                 SELECT id FROM sessions
                 WHERE status IN ('completed', 'summary_ready', 'summary_failed')
                   AND expires_at > ?2
                   AND step1_json IS NOT NULL
                   AND (
                     ddx_json IS NULL OR (
                       json_extract(ddx_json, '$.status') = 'processing'
                       AND json_extract(ddx_json, '$.claimedAt') < ?3
                     )
                   )
                 ORDER BY created_at ASC
                 LIMIT 1
               )
               RETURNING id, step1_json"#,
        )
        .bind(processing_json)
        .bind(now_str)
        .bind(stale_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("sqlite claim_ddx failed: {e}"))?;

        row.map(|row| {
            let id_str: String = row.try_get("id").map_err(|e| e.to_string())?;
            let step1_str: String = row.try_get("step1_json").map_err(|e| e.to_string())?;
            let step1: Value = serde_json::from_str(&step1_str).map_err(|e| e.to_string())?;
            Ok(crate::ai::ddx::DdxJob {
                id: parse_uuid(&id_str)?,
                lease,
                step1,
            })
        })
        .transpose()
    }

    async fn finish_ddx(&self, job: &crate::ai::ddx::DdxJob, result: Value) -> Result<(), String> {
        let now_str = fmt_utc(Utc::now());
        let result_str = serde_json::to_string(&result).map_err(|e| e.to_string())?;
        let step1_str = serde_json::to_string(&job.step1).map_err(|e| e.to_string())?;
        sqlx::query(
            r#"UPDATE sessions
               SET ddx_json = ?2, updated_at = ?5
               WHERE id = ?1
                 AND step1_json = ?3
                 AND json_extract(ddx_json, '$.lease') = ?4
                 AND expires_at > ?5"#,
        )
        .bind(job.id.to_string())
        .bind(result_str)
        .bind(step1_str)
        .bind(job.lease.to_string())
        .bind(now_str)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("sqlite finish_ddx failed: {e}"))?;
        Ok(())
    }
}
