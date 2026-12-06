-- 診所 AI 診前問卷系統 — 前台可調設定檔儲存表 (v3)
-- 可重複安全執行（Idempotent）

CREATE TABLE IF NOT EXISTS intake.app_settings (
  key        VARCHAR(64) PRIMARY KEY,
  value_json JSONB NOT NULL,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- ============================================================================
-- DBA 最小權限授權
-- ============================================================================
-- GRANT SELECT, INSERT, UPDATE, DELETE ON intake.app_settings TO intake_app;
