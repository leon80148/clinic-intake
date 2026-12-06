WITH next AS (
  SELECT id FROM intake.sessions
  WHERE status IN ('completed', 'summary_ready', 'summary_failed')
    AND expires_at > NOW() AND step1_json IS NOT NULL
    AND (ddx_json IS NULL OR (
      ddx_json->>'status' = 'processing'
      AND (ddx_json->>'claimedAt')::timestamptz < NOW() - INTERVAL '5 minutes'
    ))
  ORDER BY created_at
  FOR UPDATE SKIP LOCKED LIMIT 1
)
UPDATE intake.sessions s
SET ddx_json = jsonb_build_object('status', 'processing', 'lease', $1::text, 'claimedAt', NOW())
FROM next WHERE s.id = next.id
RETURNING s.id, s.step1_json
