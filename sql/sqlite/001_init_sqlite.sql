-- 診所 AI 診前問卷系統 — SQLite Schema 初始化 (v1)
-- 可重複安全執行（Idempotent）

CREATE TABLE IF NOT EXISTS sessions (
  id                    TEXT PRIMARY KEY,
  visit_date            TEXT NOT NULL,
  session_token_hash    TEXT NOT NULL UNIQUE,
  kcstmr                TEXT,
  match_mode            TEXT NOT NULL,
  identify_method       TEXT NOT NULL,
  birth_date_hash       TEXT NOT NULL,
  id_last4_hash         TEXT,
  name_hash             TEXT,
  masked_display_name   TEXT,
  confirmed_identity    INTEGER NOT NULL DEFAULT 0,
  consent_version       TEXT NOT NULL,
  consent_at            TEXT NOT NULL,
  status                TEXT NOT NULL DEFAULT 'created',
  step1_json            TEXT,
  step2_source          TEXT,
  step2_questions_json  TEXT,
  step2_answers_json    TEXT,
  red_flags_json        TEXT NOT NULL DEFAULT '[]',
  summary_json          TEXT,
  summary_model         TEXT,
  summary_prompt_ver    TEXT,
  summary_error         TEXT,
  ddx_json              TEXT,
  doctor_viewed_at      TEXT,
  claimed_at            TEXT,
  created_at            TEXT NOT NULL,
  updated_at            TEXT NOT NULL,
  expires_at            TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_intake_sessions_visit_kcstmr
  ON sessions (visit_date, kcstmr)
  WHERE kcstmr IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_intake_sessions_unmatched_claim
  ON sessions (visit_date, birth_date_hash)
  WHERE kcstmr IS NULL;

CREATE INDEX IF NOT EXISTS idx_intake_sessions_visit_updated
  ON sessions (visit_date, updated_at DESC);

CREATE INDEX IF NOT EXISTS idx_intake_sessions_expires
  ON sessions (expires_at);

CREATE TABLE IF NOT EXISTS audit_logs (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id    TEXT,
  event_type    TEXT NOT NULL,
  actor_type    TEXT NOT NULL,
  meta_json     TEXT NOT NULL DEFAULT '{}',
  created_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_intake_audit_created
  ON audit_logs (created_at);

CREATE INDEX IF NOT EXISTS idx_intake_audit_session
  ON audit_logs (session_id)
  WHERE session_id IS NOT NULL;

CREATE TABLE IF NOT EXISTS feedback_requests (
  id                TEXT PRIMARY KEY,
  session_id        TEXT UNIQUE REFERENCES sessions(id) ON DELETE SET NULL,
  visit_date        TEXT NOT NULL,
  kcstmr            TEXT,
  masked_name       TEXT,
  phone             TEXT,
  phone_hash        TEXT,
  kcstmr_hash       TEXT,
  consent_version   TEXT NOT NULL,
  consent_at        TEXT NOT NULL,
  channel_used      TEXT,
  status            TEXT NOT NULL DEFAULT 'waiting_visit',
  visit_ended_at    TEXT,
  send_after        TEXT,
  lease_id          TEXT,
  lease_expires_at  TEXT,
  sent_at           TEXT,
  send_error        TEXT,
  token_hash        TEXT UNIQUE,
  token_expires_at  TEXT,
  rating            INTEGER CHECK (rating IS NULL OR (rating BETWEEN 1 AND 5)),
  comment           TEXT,
  rated_at          TEXT,
  routed_to         TEXT,
  google_clicked_at TEXT,
  email_sent_at     TEXT,
  handle_status     TEXT NOT NULL DEFAULT 'open',
  handle_note       TEXT,
  handled_at        TEXT,
  created_at        TEXT NOT NULL,
  updated_at        TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_feedback_status_send_after
  ON feedback_requests (status, send_after);

CREATE INDEX IF NOT EXISTS idx_feedback_visit_kcstmr
  ON feedback_requests (visit_date, kcstmr)
  WHERE kcstmr IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_feedback_phone_sent
  ON feedback_requests (phone_hash, sent_at DESC)
  WHERE phone_hash IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_feedback_kcstmr_sent
  ON feedback_requests (kcstmr_hash, sent_at DESC)
  WHERE kcstmr_hash IS NOT NULL;

CREATE TABLE IF NOT EXISTS feedback_opt_outs (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  target_hash TEXT NOT NULL UNIQUE,
  created_at  TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS app_settings (
  key        TEXT PRIMARY KEY,
  value_json TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
