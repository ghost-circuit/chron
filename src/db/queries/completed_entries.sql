-- name: CompletedEntries :many
SELECT e.project_id, COALESCE(p.name, 'No project'), e.started_at, e.ended_at
FROM entries e LEFT JOIN projects p ON p.id = e.project_id
WHERE e.started_at IS NOT NULL AND e.ended_at IS NOT NULL
  AND e.started_at < ?2 AND e.ended_at > ?1
  AND (?3 IS NULL OR e.project_id = ?3);
