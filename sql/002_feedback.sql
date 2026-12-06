-- 診所 AI 診前問卷系統 — 看診後回饋管理 Schema (v2)
-- 可重複安全執行（Idempotent）

CREATE TABLE IF NOT EXISTS intake.feedback_requests (
  id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  session_id        UUID UNIQUE REFERENCES intake.sessions(id) ON DELETE SET NULL,
  visit_date        DATE NOT NULL,
  kcstmr            VARCHAR(7),
  masked_name       VARCHAR(32),
  phone             VARCHAR(16),          -- 結案／過期 14 天後由背景作業自動清為 NULL
  phone_hash        TEXT,                 -- HMAC-SHA256，供 30 天頻率限制與退訂檢查
  kcstmr_hash       TEXT,                 -- 供純 LINE 用戶 30 天頻率限制與退訂檢查
  consent_version   VARCHAR(32) NOT NULL,
  consent_at        TIMESTAMPTZ NOT NULL,
  channel_used      VARCHAR(16),          -- line | sms | none
  status            VARCHAR(24) NOT NULL DEFAULT 'waiting_visit',
                    -- waiting_visit | scheduled | sending | sent | rated | expired | failed | opted_out | skipped_cooldown
  visit_ended_at    TIMESTAMPTZ,
  send_after        TIMESTAMPTZ,
  lease_id          UUID,
  lease_expires_at  TIMESTAMPTZ,
  sent_at           TIMESTAMPTZ,
  send_error        TEXT,
  token_hash        TEXT UNIQUE,
  token_expires_at  TIMESTAMPTZ,
  rating            SMALLINT CHECK (rating BETWEEN 1 AND 5),
  comment           TEXT,
  rated_at          TIMESTAMPTZ,
  routed_to         VARCHAR(16),          -- google_cta | internal_with_link
  google_clicked_at TIMESTAMPTZ,
  email_sent_at     TIMESTAMPTZ,
  handle_status     VARCHAR(16) NOT NULL DEFAULT 'open', -- open | in_progress | resolved
  handle_note       TEXT,
  handled_at        TIMESTAMPTZ,
  created_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
  updated_at        TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_feedback_status_send_after
  ON intake.feedback_requests (status, send_after);

CREATE INDEX IF NOT EXISTS idx_feedback_visit_kcstmr
  ON intake.feedback_requests (visit_date, kcstmr)
  WHERE kcstmr IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_feedback_phone_sent
  ON intake.feedback_requests (phone_hash, sent_at DESC)
  WHERE phone_hash IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_feedback_kcstmr_sent
  ON intake.feedback_requests (kcstmr_hash, sent_at DESC)
  WHERE kcstmr_hash IS NOT NULL;

CREATE TABLE IF NOT EXISTS intake.feedback_opt_outs (
  id          BIGSERIAL PRIMARY KEY,
  target_hash TEXT NOT NULL UNIQUE,       -- phone_hash 或 kcstmr_hash
  created_at  TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- ============================================================================
-- DBA 最小權限授權（請由 DBA 執行或確認既有權限已涵蓋）
-- ============================================================================
-- GRANT SELECT, INSERT, UPDATE, DELETE ON intake.feedback_requests TO intake_app;
-- GRANT SELECT, INSERT, UPDATE, DELETE ON intake.feedback_opt_outs TO intake_app;
-- GRANT USAGE, SELECT ON SEQUENCE intake.feedback_opt_outs_id_seq TO intake_app;
--
-- -- 若醫師工作站需查詢回饋：
-- GRANT SELECT ON intake.feedback_requests TO clinic_user;
