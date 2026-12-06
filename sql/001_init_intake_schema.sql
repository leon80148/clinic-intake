-- 診所 AI 診前問卷系統 — PostgreSQL Schema 初始化 (v1)
-- 可重複安全執行（Idempotent）

DO $$
BEGIN
  CREATE EXTENSION IF NOT EXISTS pgcrypto;
EXCEPTION WHEN insufficient_privilege THEN
  NULL;
END $$;

DO $$
BEGIN
  IF NOT EXISTS (SELECT 1 FROM information_schema.schemata WHERE schema_name = 'intake') THEN
    CREATE SCHEMA intake;
  END IF;
END $$;

CREATE TABLE IF NOT EXISTS intake.sessions (
  id                    UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  visit_date            DATE NOT NULL,
  session_token_hash    TEXT NOT NULL UNIQUE,
  kcstmr                VARCHAR(7),
  match_mode            VARCHAR(24) NOT NULL,
  identify_method       VARCHAR(16) NOT NULL,
  birth_date_hash       TEXT NOT NULL,
  id_last4_hash         TEXT,
  name_hash             TEXT,
  masked_display_name   VARCHAR(32),
  confirmed_identity    BOOLEAN NOT NULL DEFAULT FALSE,
  consent_version       VARCHAR(32) NOT NULL,
  consent_at            TIMESTAMPTZ NOT NULL,
  status                VARCHAR(24) NOT NULL DEFAULT 'created',
  step1_json            JSONB,
  step2_source          VARCHAR(24),
  step2_questions_json  JSONB,
  step2_answers_json    JSONB,
  red_flags_json        JSONB NOT NULL DEFAULT '[]'::jsonb,
  summary_json          JSONB,
  summary_model         VARCHAR(64),
  summary_prompt_ver    VARCHAR(32),
  summary_error         TEXT,
  ddx_json              JSONB,
  doctor_viewed_at      TIMESTAMPTZ,
  claimed_at            TIMESTAMPTZ,
  created_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  updated_at            TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  expires_at            TIMESTAMPTZ NOT NULL DEFAULT (NOW() + INTERVAL '30 days')
);

CREATE INDEX IF NOT EXISTS idx_intake_sessions_visit_kcstmr
  ON intake.sessions (visit_date, kcstmr)
  WHERE kcstmr IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_intake_sessions_unmatched_claim
  ON intake.sessions (visit_date, birth_date_hash)
  WHERE kcstmr IS NULL;

CREATE INDEX IF NOT EXISTS idx_intake_sessions_visit_updated
  ON intake.sessions (visit_date, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_intake_sessions_expires
  ON intake.sessions (expires_at);

CREATE TABLE IF NOT EXISTS intake.audit_logs (
  id            BIGSERIAL PRIMARY KEY,
  session_id    UUID,
  event_type    VARCHAR(48) NOT NULL,
  actor_type    VARCHAR(16) NOT NULL,
  meta_json     JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_at    TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_intake_audit_created
  ON intake.audit_logs (created_at);

CREATE INDEX IF NOT EXISTS idx_intake_audit_session
  ON intake.audit_logs (session_id)
  WHERE session_id IS NOT NULL;

-- ============================================================================
-- 最小權限角色設定範本（請由 DBA 替換密碼後手動執行）
-- ============================================================================
-- CREATE ROLE intake_app LOGIN PASSWORD '<STRONG_PASSWORD>';
-- GRANT USAGE ON SCHEMA intake TO intake_app;
-- GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA intake TO intake_app;
-- GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA intake TO intake_app;
--
-- -- 唯讀展望 HIS 同步表（嚴禁給予寫入權限）
-- GRANT SELECT ON public.co01m, public.co05o, public.co05b,
--   public.co02h, public.co02m, public.co02f, public.co03l,
--   public.co09d, public.co18h TO intake_app;
--
-- -- 醫師端既有帳號（clinic_user）讀取與認領權限
-- GRANT USAGE ON SCHEMA intake TO clinic_user;
-- GRANT SELECT, UPDATE ON intake.sessions TO clinic_user;
-- GRANT SELECT, INSERT ON intake.audit_logs TO clinic_user;
-- GRANT USAGE, SELECT ON SEQUENCE intake.audit_logs_id_seq TO clinic_user;
