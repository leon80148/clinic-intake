use std::collections::HashSet;

use async_trait::async_trait;
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use sqlx::{PgPool, Row};

use crate::db::{ConsultDurationStats, RegisteredPatientMatch};
use crate::his::{HisAdapter, HisHealthCheck, HisMode, HisQueueEntry, HisVisitStats};
use crate::privacy::{IntakeVisit, RawPatientHistoryForIntake};
use crate::roc_date::{
    get_taipei_date_parts, naive_date_to_roc, parse_taipei_date_hhmmss, roc_date_days_ago,
    roc_date_to_age,
};
use crate::security::normalize_tw_mobile;
use crate::types::IntakeIdentifyMethod;

/// Read-only adapter for Vision HIS PostgreSQL mirror tables (`co01m`, `co05t`, `co05b`, `co03l`, ...).
pub struct VisionPgHisAdapter {
    pool: PgPool,
}

impl VisionPgHisAdapter {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    async fn has_table(&self, table: &str) -> bool {
        let reg = format!("public.{table}");
        sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
            .bind(reg)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(false)
    }
}

fn map_gender(raw: &str) -> String {
    match raw.trim().to_uppercase().as_str() {
        "1" | "M" | "男" => "男".into(),
        "2" | "F" | "女" => "女".into(),
        _ => "未知".into(),
    }
}

fn map_visit_status(tsts: &str) -> &'static str {
    match tsts.trim().to_uppercase().as_str() {
        "0" | "E" => "waiting",
        "1" => "in_consult",
        "F" | "&" | "I" => "finished",
        _ => "other",
    }
}

fn pad_kcstmr(raw: &str) -> String {
    format!("{:0>7}", raw.trim())
}

#[async_trait]
impl HisAdapter for VisionPgHisAdapter {
    fn mode(&self) -> HisMode {
        HisMode::VisionPg
    }

    async fn check_connection(&self) -> HisHealthCheck {
        let has_co01m = self.has_table("co01m").await;
        let has_co05t = self.has_table("co05t").await;
        let has_co05b = self.has_table("co05b").await;
        let has_co03l = self.has_table("co03l").await;
        let ok = has_co01m && (has_co05t || has_co05b);
        HisHealthCheck {
            ok,
            mode: self.mode().as_str().to_string(),
            detail: format!(
                "展望 PG 表檢查：co01m={}, co05t={}, co05b={}, co03l={}",
                has_co01m, has_co05t, has_co05b, has_co03l
            ),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn find_today_registered_matches(
        &self,
        _visit_date: NaiveDate,
        today_roc: &str,
        _birth_iso: &str,
        birth_roc: &str,
        method: &IntakeIdentifyMethod,
        normalized_identifier: &str,
        include_completed: bool,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        let has_co01m = self.has_table("co01m").await;
        if !has_co01m {
            return Ok(Vec::new());
        }
        let has_co05b = self.has_table("co05b").await;
        let has_co05o = self.has_table("co05o").await;
        let has_co05t = self.has_table("co05t").await;

        let queue_filter = if include_completed {
            "UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H')"
        } else {
            "UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H', 'F')"
        };

        let mut reg_unions: Vec<String> = Vec::new();
        if has_co05b {
            reg_unions.push(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05b
                WHERE TRIM(tbkdt) = $1
                  AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H')
                "#
                .to_string(),
            );
        }

        if has_co05t {
            reg_unions.push(format!(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05t
                WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) = $1 AND {queue_filter}
                "#
            ));
        }

        if has_co05o {
            reg_unions.push(format!(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05o
                WHERE TRIM(tbkdt) = $1 AND {queue_filter}
                "#
            ));
        }

        if reg_unions.is_empty() {
            return Ok(Vec::new());
        }

        let today_reg_cte = reg_unions.join("\nUNION\n");
        let sql = format!(
            r#"
            WITH today_reg AS (
              {today_reg_cte}
            )
            SELECT
              LPAD(TRIM(m.kcstmr::text), 7, '0') AS kcstmr,
              TRIM(COALESCE(m.mname, '')) AS patient_name,
              TRIM(COALESCE(m.msex, '')) AS gender,
              LPAD(TRIM(COALESCE(m.mbirthdt, '')), 7, '0') AS birth_roc,
              RIGHT(UPPER(TRIM(COALESCE(m.mpersonid, ''))), 4) AS id_last4
            FROM today_reg r
            JOIN co01m m ON LPAD(TRIM(m.kcstmr::text), 7, '0') = r.kcstmr
            WHERE LPAD(TRIM(COALESCE(m.mbirthdt, '')), 7, '0') = $2
              AND (
                ($3 = 'id_last4' AND RIGHT(UPPER(TRIM(COALESCE(m.mpersonid, ''))), 4) = $4)
                OR
                ($3 = 'name' AND REPLACE(TRIM(COALESCE(m.mname, '')), ' ', '') = $4)
              )
            LIMIT 5
            "#
        );

        let rows = sqlx::query(&sql)
            .bind(today_roc)
            .bind(birth_roc)
            .bind(method.as_str())
            .bind(normalized_identifier)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("registration query failed: {e}"))?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let gender_raw: String = r.try_get("gender").unwrap_or_default();
            out.push(RegisteredPatientMatch {
                kcstmr: r.try_get("kcstmr").unwrap_or_default(),
                patient_name: r.try_get("patient_name").unwrap_or_default(),
                gender: map_gender(&gender_raw),
                birth_roc: r.try_get("birth_roc").unwrap_or_default(),
                id_last4: r.try_get("id_last4").unwrap_or_default(),
            });
        }
        Ok(out)
    }

    async fn list_today_registered_patients(
        &self,
        _visit_date: NaiveDate,
        today_roc: &str,
    ) -> Result<Vec<RegisteredPatientMatch>, String> {
        if !self.has_table("co01m").await {
            return Ok(Vec::new());
        }
        let has_co05b = self.has_table("co05b").await;
        let has_co05o = self.has_table("co05o").await;
        let has_co05t = self.has_table("co05t").await;

        let mut reg_unions: Vec<String> = Vec::new();
        if has_co05b {
            reg_unions.push(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05b
                WHERE TRIM(tbkdt) = $1
                  AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H')
                "#
                .to_string(),
            );
        }

        if has_co05t {
            reg_unions.push(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05t
                WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) = $1
                  AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H')
                "#
                .to_string(),
            );
        }

        if has_co05o {
            reg_unions.push(
                r#"
                SELECT DISTINCT LPAD(TRIM(kcstmr::text), 7, '0') AS kcstmr
                FROM co05o
                WHERE TRIM(tbkdt) = $1
                  AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('C', 'X', 'D', 'H')
                "#
                .to_string(),
            );
        }

        if reg_unions.is_empty() {
            return Ok(Vec::new());
        }

        let today_reg_cte = reg_unions.join("\nUNION\n");
        let sql = format!(
            r#"
            WITH today_reg AS (
              {today_reg_cte}
            )
            SELECT
              LPAD(TRIM(m.kcstmr::text), 7, '0') AS kcstmr,
              TRIM(COALESCE(m.mname, '')) AS patient_name,
              TRIM(COALESCE(m.msex, '')) AS gender,
              LPAD(TRIM(COALESCE(m.mbirthdt, '')), 7, '0') AS birth_roc,
              RIGHT(UPPER(TRIM(COALESCE(m.mpersonid, ''))), 4) AS id_last4
            FROM today_reg r
            JOIN co01m m ON LPAD(TRIM(m.kcstmr::text), 7, '0') = r.kcstmr
            "#
        );

        let rows = sqlx::query(&sql)
            .bind(today_roc)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("list_today_registered_patients failed: {e}"))?;

        let mut out = Vec::with_capacity(rows.len());
        for r in rows {
            let gender_raw: String = r.try_get("gender").unwrap_or_default();
            out.push(RegisteredPatientMatch {
                kcstmr: r.try_get("kcstmr").unwrap_or_default(),
                patient_name: r.try_get("patient_name").unwrap_or_default(),
                gender: map_gender(&gender_raw),
                birth_roc: r.try_get("birth_roc").unwrap_or_default(),
                id_last4: r.try_get("id_last4").unwrap_or_default(),
            });
        }
        Ok(out)
    }

    async fn list_today_queue(&self, visit_date: NaiveDate) -> Result<Vec<HisQueueEntry>, String> {
        let date_roc = naive_date_to_roc(visit_date);
        let has_co05t = self.has_table("co05t").await;
        let has_co05b = self.has_table("co05b").await;
        let has_co01m = self.has_table("co01m").await;

        let reg_cte = if has_co05t {
            r#"
            SELECT
              LPAD(TRIM(r.kcstmr::text), 7, '0') AS kcstmr,
              TRIM(COALESCE(r.tartime, '')) AS queue_no,
              TRIM(COALESCE(r.tname, '')) AS reg_name,
              UPPER(TRIM(COALESCE(r.tsts, ''))) AS visit_status_raw,
              TRIM(COALESCE(r.tbktime, '')) AS reg_time,
              NULLIF(NULLIF(TRIM(COALESCE(r.tbegtime, '')), ''), '000000') AS consult_start_time,
              NULLIF(NULLIF(TRIM(COALESCE(r.tendtime, '')), ''), '000000') AS consult_end_time,
              NULLIF(TRIM(COALESCE(r.troom, '')), '') AS room
            FROM co05t r
            WHERE COALESCE(NULLIF(TRIM(r.tdate), ''), TRIM(r.tbkdt)) = $1
              AND UPPER(TRIM(COALESCE(r.tsts, ''))) NOT IN ('H', 'C', 'X', 'D')
            "#
        } else if has_co05b {
            r#"
            SELECT
              LPAD(TRIM(r.kcstmr::text), 7, '0') AS kcstmr,
              TRIM(COALESCE(r.tartime, '')) AS queue_no,
              TRIM(COALESCE(r.bname, '')) AS reg_name,
              UPPER(TRIM(COALESCE(r.tsts, ''))) AS visit_status_raw,
              TRIM(COALESCE(r.tbktime, '')) AS reg_time,
              NULL::text AS consult_start_time,
              NULL::text AS consult_end_time,
              NULLIF(TRIM(COALESCE(r.tidsrm, '')), '') AS room
            FROM co05b r
            WHERE TRIM(r.tbkdt) = $1
              AND UPPER(TRIM(COALESCE(r.tsts, ''))) NOT IN ('H', 'C', 'X', 'D')
            "#
        } else {
            return Ok(Vec::new());
        };

        let sql = if has_co01m {
            format!(
                r#"
                WITH reg AS ({reg_cte})
                SELECT
                  reg.kcstmr,
                  reg.queue_no,
                  COALESCE(NULLIF(TRIM(COALESCE(m.mname, '')), ''), reg.reg_name) AS full_name,
                  reg.visit_status_raw,
                  reg.reg_time,
                  reg.consult_start_time,
                  reg.consult_end_time,
                  reg.room
                FROM reg
                LEFT JOIN co01m m ON LPAD(TRIM(m.kcstmr::text), 7, '0') = reg.kcstmr
                ORDER BY reg.queue_no ASC, reg.reg_time ASC, reg.kcstmr ASC
                "#
            )
        } else {
            format!(
                r#"
                WITH reg AS ({reg_cte})
                SELECT
                  reg.kcstmr,
                  reg.queue_no,
                  reg.reg_name AS full_name,
                  reg.visit_status_raw,
                  reg.reg_time,
                  reg.consult_start_time,
                  reg.consult_end_time,
                  reg.room
                FROM reg
                ORDER BY reg.queue_no ASC, reg.reg_time ASC, reg.kcstmr ASC
                "#
            )
        };

        let rows = sqlx::query(&sql)
            .bind(&date_roc)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("list_today_queue failed: {e}"))?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let visit_status_raw: String = row.try_get("visit_status_raw").unwrap_or_default();
            out.push(HisQueueEntry {
                patient_key: row.try_get("kcstmr").unwrap_or_default(),
                queue_no: row.try_get("queue_no").unwrap_or_default(),
                full_name: row.try_get("full_name").unwrap_or_default(),
                visit_status: map_visit_status(&visit_status_raw).to_string(),
                visit_status_raw,
                reg_time: row.try_get("reg_time").unwrap_or_default(),
                consult_start_time: row.try_get("consult_start_time").unwrap_or(None),
                consult_end_time: row.try_get("consult_end_time").unwrap_or(None),
                room: row.try_get("room").unwrap_or(None),
            });
        }
        Ok(out)
    }

    async fn get_patient_name(&self, patient_key: &str) -> Result<Option<String>, String> {
        if !self.has_table("co01m").await {
            return Ok(None);
        }
        let padded = pad_kcstmr(patient_key);
        let row = sqlx::query(
            "SELECT TRIM(COALESCE(mname, '')) AS patient_name FROM co01m WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1 LIMIT 1",
        )
        .bind(&padded)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("patient name lookup failed: {e}"))?;

        Ok(row
            .and_then(|r| r.try_get::<String, _>("patient_name").ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()))
    }

    async fn get_patient_mobile(&self, patient_key: &str) -> Result<Option<String>, String> {
        if !self.has_table("co01m").await {
            return Ok(None);
        }
        let padded = pad_kcstmr(patient_key);
        let row = sqlx::query(
            r#"SELECT TRIM(COALESCE(mtelh, '')) AS mtelh,
                      TRIM(COALESCE(mtelo, '')) AS mtelo
               FROM co01m
               WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1
               LIMIT 1"#,
        )
        .bind(&padded)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("get_patient_mobile failed: {e}"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let mtelh: String = row.try_get("mtelh").unwrap_or_default();
        let mtelo: String = row.try_get("mtelo").unwrap_or_default();
        Ok(normalize_tw_mobile(&mtelh).or_else(|| normalize_tw_mobile(&mtelo)))
    }

    async fn get_patient_history(
        &self,
        patient_key: &str,
    ) -> Result<Option<RawPatientHistoryForIntake>, String> {
        if !self.has_table("co01m").await {
            return Ok(None);
        }
        let padded = pad_kcstmr(patient_key);
        let now = Utc::now();
        let tw = get_taipei_date_parts(now);
        let one_year_ago_roc = format!("{:03}{:02}{:02}", tw.year - 1 - 1911, tw.month, tw.day);

        let basic = sqlx::query(
            "SELECT TRIM(COALESCE(msex, '')) AS gender, TRIM(COALESCE(mbirthdt, '')) AS birth_roc FROM co01m WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1 LIMIT 1",
        )
        .bind(&padded)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("history basic query failed: {e}"))?;

        let Some(basic_row) = basic else {
            return Ok(None);
        };

        let gender_raw: String = basic_row.try_get("gender").unwrap_or_default();
        let birth_roc: String = basic_row.try_get("birth_roc").unwrap_or_default();

        let visit_stats = sqlx::query(
            r#"SELECT COUNT(*)::int AS cnt, MAX(TRIM("date")) AS last_date
               FROM co03l
               WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1 AND TRIM("date") >= $2"#,
        )
        .bind(&padded)
        .bind(&one_year_ago_roc)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("visit stats query failed: {e}"))?;

        let visit_count: i32 = visit_stats
            .as_ref()
            .and_then(|r| r.try_get("cnt").ok())
            .unwrap_or(0);
        let last_date: Option<String> = visit_stats
            .as_ref()
            .and_then(|r| r.try_get("last_date").ok());

        let dx_rows = sqlx::query(
            r#"SELECT DISTINCT TRIM(COALESCE(labdt, '')) AS dx_name
               FROM co03l
               WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1 AND TRIM(COALESCE(labdt, '')) <> ''
               ORDER BY dx_name LIMIT 10"#,
        )
        .bind(&padded)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let med_rows = sqlx::query(
            r#"SELECT DISTINCT COALESCE(NULLIF(TRIM(d.ddesc2), ''), NULLIF(TRIM(d.ddesc), ''), TRIM(m.dno)) AS drug_name
               FROM co02m m
               LEFT JOIN co09d d ON TRIM(m.dno) = TRIM(d.kdrug) OR TRIM(m.dno) = TRIM(d.dno)
               WHERE LPAD(TRIM(m.kcstmr::text), 7, '0') = $1
                 AND TRIM(m.idate) >= $2
                 AND CASE WHEN TRIM(COALESCE(m.ptday::text, '')) ~ '^\d+$'
                          THEN TRIM(m.ptday::text)::int ELSE 0 END >= 7
               LIMIT 15"#,
        )
        .bind(&padded)
        .bind(&one_year_ago_roc)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let lab_rows = sqlx::query(
            r#"SELECT DISTINCT TRIM(COALESCE(hdscp, hitem, '')) AS lab_name
               FROM co18h
               WHERE LPAD(TRIM(kcstmr::text), 7, '0') = $1
                 AND TRIM(hdate) >= $2
                 AND UPPER(TRIM(COALESCE(hresult, ''))) IN ('H', 'L', 'A', 'HIGH', 'LOW', '+', '*')
               LIMIT 10"#,
        )
        .bind(&padded)
        .bind(&one_year_ago_roc)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        Ok(Some(RawPatientHistoryForIntake {
            recent_visits: Vec::new(),
            age_years: roc_date_to_age(&birth_roc, now),
            gender: map_gender(&gender_raw),
            visit_count_last_12_months: visit_count,
            last_visit_days_ago: last_date.as_deref().and_then(|d| roc_date_days_ago(d, now)),
            recent_diagnoses: dx_rows
                .into_iter()
                .filter_map(|r| r.try_get::<String, _>("dx_name").ok())
                .filter(|s| !s.is_empty())
                .collect(),
            active_medications: med_rows
                .into_iter()
                .filter_map(|r| r.try_get::<String, _>("drug_name").ok())
                .filter(|s| !s.is_empty())
                .collect(),
            abnormal_lab_hints: lab_rows
                .into_iter()
                .filter_map(|r| r.try_get::<String, _>("lab_name").ok())
                .filter(|s| !s.is_empty())
                .collect(),
        }))
    }

    async fn get_recent_visits(
        &self,
        patient_key: &str,
        before: NaiveDate,
    ) -> Result<Vec<IntakeVisit>, String> {
        if !self.has_table("co03l").await {
            return Ok(Vec::new());
        }
        let cutoff = format!(
            "{:03}{:02}{:02}",
            before.year() - 1911,
            before.month(),
            before.day()
        );
        let rows = sqlx::query_as::<_, (Vec<String>, Vec<String>)>(include_str!(
            "../db/recent_intake_visits.sql"
        ))
        .bind(patient_key.trim())
        .bind(cutoff)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("recent visits query failed: {e}"))?;
        Ok(rows
            .into_iter()
            .map(|(diagnoses, medications)| IntakeVisit {
                diagnoses,
                medications,
            })
            .collect())
    }

    async fn find_visit_ended_at(
        &self,
        visit_date: NaiveDate,
        patient_key: &str,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let padded = pad_kcstmr(patient_key);
        let date_roc = naive_date_to_roc(visit_date);
        let has_co05t = self.has_table("co05t").await;
        let has_co03l = self.has_table("co03l").await;

        let mut end_hhmmss: Option<String> = None;
        if has_co05t {
            end_hhmmss = sqlx::query_scalar(
                r#"SELECT TRIM(tendtime)
                   FROM co05t
                   WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) = $1
                     AND LPAD(TRIM(kcstmr::text), 7, '0') = $2
                     AND UPPER(TRIM(COALESCE(tsts, ''))) IN ('F', '&', 'I')
                     AND TRIM(COALESCE(tendtime, '')) ~ '^[0-9]{6}$'
                     AND TRIM(tendtime) <> '000000'
                   ORDER BY tendtime DESC
                   LIMIT 1"#,
            )
            .bind(&date_roc)
            .bind(&padded)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or(None);
        }

        if end_hhmmss.is_none() && has_co03l {
            end_hhmmss = sqlx::query_scalar(
                r#"SELECT TRIM(ltime)
                   FROM co03l
                   WHERE TRIM("date") = $1
                     AND LPAD(TRIM(kcstmr::text), 7, '0') = $2
                     AND TRIM(COALESCE(ltime, '')) ~ '^[0-9]{6}$'
                     AND TRIM(ltime) <> '000000'
                   ORDER BY ltime DESC
                   LIMIT 1"#,
            )
            .bind(&date_roc)
            .bind(&padded)
            .fetch_optional(&self.pool)
            .await
            .unwrap_or(None);
        }

        Ok(end_hhmmss.and_then(|hhmmss| parse_taipei_date_hhmmss(visit_date, &hhmmss)))
    }

    async fn get_visit_stats(
        &self,
        from_date: NaiveDate,
        to_date: NaiveDate,
        intake_keys: &HashSet<(NaiveDate, String)>,
    ) -> Result<Option<HisVisitStats>, String> {
        let from_roc = naive_date_to_roc(from_date);
        let to_roc = naive_date_to_roc(to_date);
        let has_co05t = self.has_table("co05t").await;
        let has_co03l = self.has_table("co03l").await;

        if !has_co05t && !has_co03l {
            return Ok(None);
        }

        let total_visits: i64 = match (has_co03l, has_co05t) {
            (true, true) => sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM (
                     SELECT TRIM("date") AS d, LPAD(TRIM(kcstmr::text), 7, '0') AS k
                     FROM co03l WHERE TRIM("date") BETWEEN $1 AND $2
                     UNION
                     SELECT COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) AS d, LPAD(TRIM(kcstmr::text), 7, '0') AS k
                     FROM co05t
                     WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) BETWEEN $1 AND $2
                       AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('H', 'C', 'X', 'D')
                   ) u"#,
            )
            .bind(&from_roc)
            .bind(&to_roc)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0),
            (true, false) => sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT (TRIM("date"), LPAD(TRIM(kcstmr::text), 7, '0')))::bigint
                   FROM co03l WHERE TRIM("date") BETWEEN $1 AND $2"#,
            )
            .bind(&from_roc)
            .bind(&to_roc)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0),
            (false, true) => sqlx::query_scalar(
                r#"SELECT COUNT(DISTINCT (COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)), LPAD(TRIM(kcstmr::text), 7, '0')))::bigint
                   FROM co05t
                   WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) BETWEEN $1 AND $2
                     AND UPPER(TRIM(COALESCE(tsts, ''))) NOT IN ('H', 'C', 'X', 'D')"#,
            )
            .bind(&from_roc)
            .bind(&to_roc)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0),
            (false, false) => 0,
        };

        let waiting_median_minutes: Option<f64> = if has_co05t {
            sqlx::query_scalar(
                r#"SELECT (percentile_cont(0.5) WITHIN GROUP (ORDER BY wait_min))::double precision
                   FROM (
                     SELECT EXTRACT(EPOCH FROM (
                       to_timestamp(TRIM(tbegtime), 'HH24MISS') -
                       to_timestamp(REPLACE(TRIM(tbktime), ':', ''), 'HH24MI')
                     )) / 60.0 AS wait_min
                     FROM co05t
                     WHERE COALESCE(NULLIF(TRIM(tdate), ''), TRIM(tbkdt)) BETWEEN $1 AND $2
                       AND UPPER(TRIM(COALESCE(tsts, ''))) IN ('F', '&')
                       AND TRIM(COALESCE(tbegtime, '')) ~ '^[0-9]{6}$'
                       AND TRIM(tbegtime) <> '000000'
                       AND REPLACE(TRIM(COALESCE(tbktime, '')), ':', '') ~ '^[0-9]{4}$'
                   ) w
                   WHERE wait_min >= 0.0 AND wait_min <= 240.0"#,
            )
            .bind(&from_roc)
            .bind(&to_roc)
            .fetch_one(&self.pool)
            .await
            .unwrap_or(None)
        } else {
            None
        };

        let mut with_intake_consult = ConsultDurationStats::default();
        let mut without_intake_consult = ConsultDurationStats::default();

        if has_co03l {
            let mut key_dates: Vec<String> = Vec::with_capacity(intake_keys.len());
            let mut key_kcstmrs: Vec<String> = Vec::with_capacity(intake_keys.len());
            for (d, k) in intake_keys {
                key_dates.push(naive_date_to_roc(*d));
                key_kcstmrs.push(pad_kcstmr(k));
            }

            let dur_rows = sqlx::query(
                r#"WITH intake_keys AS (
                     SELECT DISTINCT date_roc, kcstmr
                     FROM UNNEST($1::text[], $2::text[]) AS t(date_roc, kcstmr)
                   ),
                   visits AS (
                     SELECT
                       TRIM(l."date") AS date_roc,
                       LPAD(TRIM(l.kcstmr::text), 7, '0') AS kcstmr,
                       EXTRACT(EPOCH FROM (
                         to_timestamp(TRIM(l.ltime), 'HH24MISS') -
                         to_timestamp(TRIM(l."time"), 'HH24MISS')
                       )) / 60.0 AS consult_min
                     FROM co03l l
                     WHERE TRIM(l."date") BETWEEN $3 AND $4
                       AND TRIM(COALESCE(l."time", '')) ~ '^[0-9]{6}$'
                       AND TRIM(COALESCE(l.ltime, '')) ~ '^[0-9]{6}$'
                       AND TRIM(l.ltime) <> '000000'
                   ),
                   filtered AS (
                     SELECT v.consult_min, (ik.kcstmr IS NOT NULL) AS has_intake
                     FROM visits v
                     LEFT JOIN intake_keys ik ON ik.date_roc = v.date_roc AND ik.kcstmr = v.kcstmr
                     WHERE v.consult_min >= 0.0 AND v.consult_min <= 60.0
                   )
                   SELECT
                     has_intake,
                     COUNT(*)::bigint AS cnt,
                     (percentile_cont(0.5) WITHIN GROUP (ORDER BY consult_min))::double precision AS p50,
                     (percentile_cont(0.75) WITHIN GROUP (ORDER BY consult_min))::double precision AS p75,
                     AVG(consult_min)::double precision AS avg_min
                   FROM filtered
                   GROUP BY has_intake"#,
            )
            .bind(&key_dates)
            .bind(&key_kcstmrs)
            .bind(&from_roc)
            .bind(&to_roc)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default();

            for r in dur_rows {
                let has_intake: bool = r.try_get("has_intake").unwrap_or(false);
                let stats = ConsultDurationStats {
                    count: r.try_get("cnt").unwrap_or(0),
                    median_minutes: r.try_get("p50").unwrap_or(None),
                    p75_minutes: r.try_get("p75").unwrap_or(None),
                    avg_minutes: r.try_get("avg_min").unwrap_or(None),
                };
                if has_intake {
                    with_intake_consult = stats;
                } else {
                    without_intake_consult = stats;
                }
            }
        }

        Ok(Some(HisVisitStats {
            total_visits,
            waiting_median_minutes,
            with_intake_consult,
            without_intake_consult,
        }))
    }
}
