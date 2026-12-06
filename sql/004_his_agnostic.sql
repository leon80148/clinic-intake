-- 通用 HIS 病歷號欄位放寬（由 7 碼放寬為 64 字元，完全相容既有 7 碼資料與既有外部醫師端工具）
-- 可重複安全執行（Idempotent）

DO $$
BEGIN
  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'intake' AND table_name = 'sessions' AND column_name = 'kcstmr'
      AND character_maximum_length IS NOT NULL AND character_maximum_length < 64
  ) THEN
    ALTER TABLE intake.sessions ALTER COLUMN kcstmr TYPE VARCHAR(64);
  END IF;

  IF EXISTS (
    SELECT 1 FROM information_schema.columns
    WHERE table_schema = 'intake' AND table_name = 'feedback_requests' AND column_name = 'kcstmr'
      AND character_maximum_length IS NOT NULL AND character_maximum_length < 64
  ) THEN
    ALTER TABLE intake.feedback_requests ALTER COLUMN kcstmr TYPE VARCHAR(64);
  END IF;
END $$;
