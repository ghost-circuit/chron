-- name: ClaimDelivery :one
INSERT INTO telegram_deliveries(workweek_start, config_version, status, attempts, updated_at)
SELECT ?1, version, 'sending', 1, ?3 FROM telegram_settings WHERE id=1 AND enabled=1 AND version=?2
ON CONFLICT(workweek_start) DO UPDATE SET status='sending', attempts=attempts+1,
    updated_at=excluded.updated_at, next_attempt_at=NULL, detail=NULL
WHERE status='retry' AND config_version=excluded.config_version AND next_attempt_at<=excluded.updated_at
RETURNING attempts;
