use sqlx::PgPool;
use tracing::info;

const MIGRATIONS: [(&str, &str); 4] = [
    (
        "001_init_intake_schema.sql",
        include_str!("../../sql/001_init_intake_schema.sql"),
    ),
    (
        "002_feedback.sql",
        include_str!("../../sql/002_feedback.sql"),
    ),
    (
        "003_app_settings.sql",
        include_str!("../../sql/003_app_settings.sql"),
    ),
    (
        "004_his_agnostic.sql",
        include_str!("../../sql/004_his_agnostic.sql"),
    ),
];

async fn is_schema_up_to_date(pool: &PgPool) -> bool {
    let tables_ok: bool = sqlx::query_scalar(
        "SELECT to_regclass('intake.sessions') IS NOT NULL \
         AND to_regclass('intake.audit_logs') IS NOT NULL \
         AND to_regclass('intake.feedback_requests') IS NOT NULL \
         AND to_regclass('intake.feedback_opt_outs') IS NOT NULL \
         AND to_regclass('intake.app_settings') IS NOT NULL",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false);

    if !tables_ok {
        return false;
    }

    let kcstmr_len: Option<i32> = sqlx::query_scalar(
        "SELECT character_maximum_length FROM information_schema.columns \
         WHERE table_schema = 'intake' AND table_name = 'sessions' AND column_name = 'kcstmr'",
    )
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    matches!(kcstmr_len, Some(len) if len >= 64)
}

pub async fn run_migrations(pool: &PgPool) -> Result<(), String> {
    if is_schema_up_to_date(pool).await {
        info!("intake database schema is already up to date");
        return Ok(());
    }

    for (name, sql) in MIGRATIONS {
        sqlx::raw_sql(sql)
            .execute(pool)
            .await
            .map_err(|e| format!("migration {name} failed: {e}"))?;
    }
    info!("applied {} idempotent SQL migration(s)", MIGRATIONS.len());
    Ok(())
}
