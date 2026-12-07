use sqlx::SqlitePool;
use tracing::info;

const SQLITE_MIGRATIONS: [(&str, &str); 1] = [(
    "001_init_sqlite.sql",
    include_str!("../../sql/sqlite/001_init_sqlite.sql"),
)];

pub async fn run_sqlite_migrations(pool: &SqlitePool) -> Result<(), String> {
    for (name, sql) in SQLITE_MIGRATIONS {
        sqlx::raw_sql(sql)
            .execute(pool)
            .await
            .map_err(|e| format!("sqlite migration {name} failed: {e}"))?;
    }
    info!(
        "verified {} idempotent SQLite migration(s)",
        SQLITE_MIGRATIONS.len()
    );
    Ok(())
}
