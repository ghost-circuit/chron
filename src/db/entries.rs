use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{
    Db, DbError, Entry, EntryInput, TimerInput, now_ms, validate_range, validate_timestamp,
};

impl Db {
    pub fn entries(&self, start: i64, end: i64) -> Result<Vec<Entry>, DbError> {
        validate_range(start, end)?;
        let connection = self.connect()?;
        let now = now_ms();
        let mut statement = connection.prepare(
                "SELECT e.id, e.description, e.project_id, e.task_id, p.name, t.name,
                        e.started_at, e.ended_at, e.planned_start, e.planned_end, e.billable
                 FROM entries e
                 LEFT JOIN projects p ON p.id = e.project_id
                 LEFT JOIN tasks t ON t.id = e.task_id
                 WHERE (
                     (e.started_at IS NOT NULL AND (
                         (e.ended_at IS NOT NULL AND e.started_at < ?2 AND e.ended_at > ?1)
                         OR (e.ended_at IS NULL AND e.workspace_id IS NULL
                             AND e.started_at < ?2 AND ?3 > ?1)
                         OR (e.ended_at IS NULL AND e.workspace_id IS NOT NULL
                             AND e.started_at >= ?1 AND e.started_at < ?2)
                     ))
                     OR (e.planned_start IS NOT NULL AND e.planned_end > ?1 AND e.planned_start < ?2)
                 )
                 ORDER BY COALESCE(e.started_at, e.planned_start) DESC, e.id DESC",
            )?;
        let rows = statement.query_map(params![start, end, now], read_entry)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    pub fn timer(&self) -> Result<Option<Entry>, DbError> {
        read_timer(&self.connect()?)
    }

    pub fn start_timer(&self, input: TimerInput) -> Result<Entry, DbError> {
        validate_description(&input.description)?;
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;

        if transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM entries WHERE workspace_id IS NULL
                 AND source_id IS NULL AND started_at IS NOT NULL AND ended_at IS NULL)",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(DbError::Conflict("a timer is already running".into()));
        }

        validate_references(&transaction, input.project_id, input.task_id)?;
        let started_at = now_ms();
        transaction.execute(
            "INSERT INTO entries (description, project_id, task_id, started_at, billable)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                input.description.trim(),
                input.project_id,
                input.task_id,
                started_at,
                input.billable
            ],
        )?;
        let id = transaction.last_insert_rowid();
        let entry = read_entry_by_id(&transaction, id)?;
        transaction.commit()?;
        Ok(entry)
    }

    pub fn stop_timer(&self, expected_id: i64) -> Result<Entry, DbError> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, started_at) = transaction
            .query_row(
                "SELECT id, started_at FROM entries WHERE workspace_id IS NULL
                     AND source_id IS NULL AND started_at IS NOT NULL AND ended_at IS NULL",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?
            .ok_or(DbError::Conflict("no timer is running".into()))?;
        if id != expected_id {
            return Err(DbError::Conflict(
                "the active timer changed before it could stop".into(),
            ));
        }
        let ended_at = now_ms().max(started_at.saturating_add(1));

        let updated = transaction.execute(
            "UPDATE entries SET ended_at = ?1
                 WHERE id = ?2 AND workspace_id IS NULL AND source_id IS NULL
                   AND started_at = ?3 AND ended_at IS NULL",
            params![ended_at, id, started_at],
        )?;
        if updated != 1 {
            return Err(DbError::Conflict(
                "timer changed before it could stop".into(),
            ));
        }

        let entry = read_entry_by_id(&transaction, id)?;
        transaction.commit()?;
        Ok(entry)
    }

    pub fn set_timer_project(
        &self,
        expected_id: i64,
        project_id: Option<i64>,
    ) -> Result<Entry, DbError> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_references(&transaction, project_id, None)?;
        let updated = transaction.execute(
            "UPDATE entries SET project_id = ?1
                 WHERE id = ?2 AND workspace_id IS NULL AND source_id IS NULL
                   AND started_at IS NOT NULL AND ended_at IS NULL",
            params![project_id, expected_id],
        )?;
        if updated != 1 {
            return Err(DbError::Conflict("no matching timer is running".into()));
        }
        let entry = read_entry_by_id(&transaction, expected_id)?;
        transaction.commit()?;
        Ok(entry)
    }

    pub fn create_entry(&self, input: EntryInput) -> Result<Entry, DbError> {
        validate_entry_input(&input, false)?;
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        validate_references(&transaction, input.project_id, input.task_id)?;
        transaction.execute(
            "INSERT INTO entries (description, project_id, task_id, started_at, ended_at,
                                      planned_start, planned_end, billable)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                input.description.trim(),
                input.project_id,
                input.task_id,
                input.started_at,
                input.ended_at,
                input.planned_start,
                input.planned_end,
                input.billable
            ],
        )?;
        let id = transaction.last_insert_rowid();
        let entry = read_entry_by_id(&transaction, id)?;
        transaction.commit()?;
        Ok(entry)
    }

    pub fn update_entry(
        &self,
        id: i64,
        input: EntryInput,
        expected_timer: Option<&Entry>,
    ) -> Result<Entry, DbError> {
        validate_entry_input(&input, expected_timer.is_some())?;
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(expected) = expected_timer
            && (expected.id != id || read_timer(&transaction)?.as_ref() != Some(expected))
        {
            return Err(DbError::Conflict(
                "The running entry changed. Reopen it to see the latest version.".into(),
            ));
        }
        validate_references(&transaction, input.project_id, input.task_id)?;
        let updated = transaction.execute(
            "UPDATE entries SET description = ?1, project_id = ?2, task_id = ?3,
                     started_at = ?4, ended_at = ?5, planned_start = ?6, planned_end = ?7,
                     billable = ?8 WHERE id = ?9",
            params![
                input.description.trim(),
                input.project_id,
                input.task_id,
                input.started_at,
                input.ended_at,
                input.planned_start,
                input.planned_end,
                input.billable,
                id
            ],
        )?;
        if updated != 1 {
            return Err(DbError::NotFound);
        }
        let entry = read_entry_by_id(&transaction, id)?;
        transaction.commit()?;
        Ok(entry)
    }

    pub fn delete_entry(&self, id: i64) -> Result<(), DbError> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let source_key = transaction
            .query_row(
                "SELECT w.source, w.organization_id, w.source_id, e.source_id
                     FROM entries e JOIN workspaces w ON w.id = e.workspace_id
                     WHERE e.id = ?1 AND e.source_id IS NOT NULL",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()?;

        if let Some((source, organization_id, workspace_source_id, entry_source_id)) = source_key {
            transaction.execute(
                "INSERT OR IGNORE INTO import_tombstones
                     (source, organization_id, workspace_source_id, entry_source_id, deleted_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    source,
                    organization_id,
                    workspace_source_id,
                    entry_source_id,
                    now_ms()
                ],
            )?;
        }

        let deleted = transaction.execute("DELETE FROM entries WHERE id = ?1", [id])?;
        if deleted != 1 {
            return Err(DbError::NotFound);
        }
        transaction.commit()?;
        Ok(())
    }
}

fn read_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        description: row.get(1)?,
        project_id: row.get(2)?,
        task_id: row.get(3)?,
        project_name: row.get(4)?,
        task_name: row.get(5)?,
        started_at: row.get(6)?,
        ended_at: row.get(7)?,
        planned_start: row.get(8)?,
        planned_end: row.get(9)?,
        billable: row.get(10)?,
    })
}

fn read_timer(connection: &Connection) -> Result<Option<Entry>, DbError> {
    connection
        .query_row(
            "SELECT e.id, e.description, e.project_id, e.task_id, p.name, t.name,
                    e.started_at, e.ended_at, e.planned_start, e.planned_end, e.billable
             FROM entries e
             LEFT JOIN projects p ON p.id = e.project_id
             LEFT JOIN tasks t ON t.id = e.task_id
             WHERE e.workspace_id IS NULL AND e.source_id IS NULL
               AND e.started_at IS NOT NULL AND e.ended_at IS NULL
             LIMIT 1",
            [],
            read_entry,
        )
        .optional()
        .map_err(DbError::from)
}

fn read_entry_by_id(connection: &Connection, id: i64) -> Result<Entry, DbError> {
    connection
        .query_row(
            "SELECT e.id, e.description, e.project_id, e.task_id, p.name, t.name,
                    e.started_at, e.ended_at, e.planned_start, e.planned_end, e.billable
             FROM entries e
             LEFT JOIN projects p ON p.id = e.project_id
             LEFT JOIN tasks t ON t.id = e.task_id
             WHERE e.id = ?1",
            [id],
            read_entry,
        )
        .map_err(DbError::from)
}

fn validate_description(description: &str) -> Result<(), DbError> {
    if description.trim().len() > 4096 {
        return Err(DbError::Invalid(
            "description must be 4096 bytes or less".into(),
        ));
    }
    Ok(())
}

fn validate_entry_input(input: &EntryInput, editing_timer: bool) -> Result<(), DbError> {
    validate_description(&input.description)?;
    for timestamp in [
        input.started_at,
        input.ended_at,
        input.planned_start,
        input.planned_end,
    ]
    .into_iter()
    .flatten()
    {
        validate_timestamp(timestamp)?;
    }
    if editing_timer && input.ended_at.is_none() {
        let start = input
            .started_at
            .ok_or_else(|| DbError::Invalid("A running entry needs a start time.".into()))?;
        if start > now_ms() {
            return Err(DbError::Invalid(
                "A running entry cannot start in the future.".into(),
            ));
        }
    } else if input.started_at.is_some() != input.ended_at.is_some() {
        return Err(DbError::Invalid(
            "a completed time entry needs both start and end times".into(),
        ));
    }
    if matches!((input.started_at, input.ended_at), (Some(start), Some(end)) if end <= start) {
        return Err(DbError::Invalid("end time must be after start time".into()));
    }
    if input.planned_start.is_some() != input.planned_end.is_some() {
        return Err(DbError::Invalid(
            "a planned entry needs both start and end times".into(),
        ));
    }
    if matches!((input.planned_start, input.planned_end), (Some(start), Some(end)) if end <= start)
    {
        return Err(DbError::Invalid(
            "planned end must be after planned start".into(),
        ));
    }
    if input.started_at.is_none() && input.planned_start.is_none() {
        return Err(DbError::Invalid(
            "an entry needs actual or planned start and end times".into(),
        ));
    }
    Ok(())
}

fn validate_references(
    connection: &Connection,
    project_id: Option<i64>,
    task_id: Option<i64>,
) -> Result<(), DbError> {
    if let Some(project_id) = project_id
        && !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id = ?1)",
            [project_id],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Err(DbError::Invalid("project does not exist".into()));
    }

    if let Some(task_id) = task_id {
        let task_exists: bool = connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1)",
            [task_id],
            |row| row.get(0),
        )?;
        if !task_exists {
            return Err(DbError::Invalid("task does not exist".into()));
        }
    }

    Ok(())
}
