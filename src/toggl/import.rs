use std::{
    collections::{BTreeMap, HashMap},
    error::Error,
    fs,
    path::Path,
};

use chrono::{DateTime, Utc};
use rusqlite::{TransactionBehavior, params};
use serde_json::{Value, json};

use super::archive::{Archive, integer_field, source_id, validate_archive};

pub(crate) fn import(
    db: &crate::db::Db,
    archive_path: &Path,
    apply: bool,
) -> Result<(), Box<dyn Error>> {
    let bytes = fs::read(archive_path)?;
    let archive: Archive = serde_json::from_slice(&bytes)?;
    validate_archive(&archive)?;
    let mut connection = db.connect()?;
    let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let result = import_archive(&transaction, &archive)?;
    if apply {
        transaction.commit()?;
    } else {
        transaction.rollback()?;
    }
    println!(
        "{} {} workspace {} ({}, organization {})",
        if apply { "Imported" } else { "Preview" },
        archive.source,
        archive.workspace_id,
        archive.workspace_name,
        archive.organization_id
    );
    println!(
        "Workspace: {} new, {} already present.",
        result.new_workspaces, result.duplicate_workspaces
    );
    println!(
        "Projects {}/{} new, {} already present. Tasks {}/{} new, {} already present.",
        result.new_projects,
        archive.projects.len(),
        result.duplicate_projects,
        result.new_tasks,
        archive.tasks.len(),
        result.duplicate_tasks
    );
    println!(
        "Entries {}/{} new, {} already present, {} protected by deletion markers. Unresolved project/task links: {}.",
        result.new_entries,
        archive.entries.len(),
        result.duplicate_entries,
        result.tombstoned_entries,
        result.unresolved_links
    );
    println!(
        "Source totals: actual {} ms, planned {} ms. New local totals: actual {} ms, planned {} ms.",
        result.source_actual_ms,
        result.source_planned_ms,
        result.new_actual_ms,
        result.new_planned_ms
    );
    for (month, project_id, project, bucket) in result.months_and_projects {
        println!(
            "{month} | project {project_id:?} {project}: source {} entries, actual {} ms, planned {} ms; new {} entries, actual {} ms, planned {} ms; duplicates {}, deletion markers {}",
            bucket.source_entries,
            bucket.source_actual_ms,
            bucket.source_planned_ms,
            bucket.new_entries,
            bucket.new_actual_ms,
            bucket.new_planned_ms,
            bucket.duplicate_entries,
            bucket.tombstoned_entries
        );
    }
    Ok(())
}

#[derive(Default, Debug)]
pub(super) struct ImportResult {
    new_workspaces: usize,
    duplicate_workspaces: usize,
    new_projects: usize,
    duplicate_projects: usize,
    new_tasks: usize,
    duplicate_tasks: usize,
    new_entries: usize,
    duplicate_entries: usize,
    tombstoned_entries: usize,
    pub(super) unresolved_links: usize,
    source_actual_ms: i64,
    source_planned_ms: i64,
    new_actual_ms: i64,
    new_planned_ms: i64,
    months_and_projects: Vec<(String, Option<i64>, String, ReconciliationBucket)>,
}

#[derive(Default, Debug)]
struct ReconciliationBucket {
    source_entries: usize,
    source_actual_ms: i64,
    source_planned_ms: i64,
    new_entries: usize,
    new_actual_ms: i64,
    new_planned_ms: i64,
    duplicate_entries: usize,
    tombstoned_entries: usize,
}

pub(super) fn import_archive(
    transaction: &rusqlite::Transaction<'_>,
    archive: &Archive,
) -> Result<ImportResult, Box<dyn Error>> {
    let mut result = ImportResult::default();
    let mut buckets = BTreeMap::<(String, Option<i64>, String), ReconciliationBucket>::new();
    let workspace_source_data = serde_json::to_string(&json!({
        "source": "toggl_focus",
        "organization_id": archive.organization_id,
        "workspace_id": archive.workspace_id,
        "date_from": archive.date_from,
        "date_through": archive.date_through,
        "clients": archive.clients,
        "tags": archive.tags,
    }))?;

    transaction.execute(
        "INSERT OR IGNORE INTO workspaces(source, organization_id, source_id, name, source_data)
         VALUES ('toggl_focus', ?1, ?2, ?3, ?4)",
        params![
            archive.organization_id,
            archive.workspace_id,
            archive.workspace_name,
            workspace_source_data
        ],
    )?;
    if transaction.changes() == 0 {
        result.duplicate_workspaces += 1;
    } else {
        result.new_workspaces += 1;
    }
    let workspace_id: i64 = transaction.query_row(
        "SELECT id FROM workspaces WHERE source = 'toggl_focus' AND organization_id = ?1 AND source_id = ?2",
        params![archive.organization_id, archive.workspace_id],
        |row| row.get(0),
    )?;

    let mut project_ids = HashMap::new();
    let mut project_names = HashMap::new();
    for project in &archive.projects {
        let source_id = source_id(project)?;
        let name = string_field(project, "name")?.unwrap_or_else(|| format!("Project {source_id}"));
        transaction.execute(
            "INSERT OR IGNORE INTO projects(workspace_id, source_id, name, archived, source_data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                workspace_id,
                source_id,
                name,
                is_archived(project),
                serde_json::to_string(project)?
            ],
        )?;
        if transaction.changes() == 0 {
            result.duplicate_projects += 1;
        } else {
            result.new_projects += 1;
        }
        let local_id: i64 = transaction.query_row(
            "SELECT id FROM projects WHERE workspace_id = ?1 AND source_id = ?2",
            params![workspace_id, source_id],
            |row| row.get(0),
        )?;
        project_ids.insert(source_id, local_id);
        project_names.insert(source_id, name);
    }

    let mut task_ids = HashMap::new();
    let mut task_project_ids = HashMap::new();
    for task in &archive.tasks {
        let source_id = source_id(&task.data)?;
        let source_project_id = integer_field(&task.data, "project_id")?
            .or(nested_integer_field(&task.data, "project")?);
        let project_id = source_project_id.and_then(|id| project_ids.get(&id).copied());
        result.unresolved_links += usize::from(source_project_id.is_some() && project_id.is_none());
        let name = string_field(&task.data, "name")?.unwrap_or_else(|| format!("Task {source_id}"));
        transaction.execute(
            "INSERT OR IGNORE INTO tasks(workspace_id, source_id, project_id, source_parent_task_id, name, archived, source_data)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                workspace_id,
                source_id,
                project_id,
                task.source_parent_task_id,
                name,
                is_archived(&task.data),
                serde_json::to_string(&task.data)?
            ],
        )?;
        if transaction.changes() == 0 {
            result.duplicate_tasks += 1;
        } else {
            result.new_tasks += 1;
        }
        let local_id: i64 = transaction.query_row(
            "SELECT id FROM tasks WHERE workspace_id = ?1 AND source_id = ?2",
            params![workspace_id, source_id],
            |row| row.get(0),
        )?;
        task_ids.insert(source_id, local_id);
        task_project_ids.insert(source_id, source_project_id);
    }

    for entry in &archive.entries {
        let source_entry_id = source_id(entry)?;
        let source_task_id =
            integer_field(entry, "task_id")?.or(nested_integer_field(entry, "task")?);
        let explicit_project_id =
            integer_field(entry, "project_id")?.or(nested_integer_field(entry, "project")?);
        let source_project_id = explicit_project_id
            .or_else(|| source_task_id.and_then(|id| task_project_ids.get(&id).copied().flatten()));
        let project_id = source_project_id.and_then(|id| project_ids.get(&id).copied());
        let task_id = source_task_id.and_then(|id| task_ids.get(&id).copied());
        result.unresolved_links += usize::from(source_project_id.is_some() && project_id.is_none());
        result.unresolved_links += usize::from(source_task_id.is_some() && task_id.is_none());

        let description = string_field(entry, "description")?.unwrap_or_default();
        let started_at = timestamp_field(entry, "start")?;
        let duration_ms = seconds_field(entry, "duration")?;
        if started_at.is_none() && duration_ms.is_some() {
            return Err(
                format!("Time entry {source_entry_id} has a duration without a start").into(),
            );
        }
        let ended_at = match (started_at, duration_ms) {
            (Some(start), Some(duration)) => Some(
                start
                    .checked_add(duration)
                    .ok_or("Tracked time entry end overflows")?,
            ),
            _ => None,
        };
        let planned_start =
            timestamp_field(entry, "planned_start")?.or(timestamp_field(entry, "planned_at")?);
        let planned_duration_ms = seconds_field(entry, "planned_duration")?;
        if planned_start.is_none() && planned_duration_ms.is_some() {
            return Err(format!(
                "Time entry {source_entry_id} has a planned duration without a planned start"
            )
            .into());
        }
        let planned_end = match (planned_start, planned_duration_ms) {
            (Some(start), Some(duration)) => Some(
                start
                    .checked_add(duration)
                    .ok_or("Planned time entry end overflows")?,
            ),
            _ => None,
        };
        let billable = entry
            .get("billable")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let month = started_at
            .or(planned_start)
            .and_then(DateTime::<Utc>::from_timestamp_millis)
            .map(|timestamp| timestamp.format("%Y-%m").to_string())
            .unwrap_or_else(|| "unknown month".to_owned());
        let project_name = source_project_id
            .and_then(|id| project_names.get(&id).cloned())
            .unwrap_or_else(|| "No project".to_owned());
        let bucket = buckets
            .entry((month, source_project_id, project_name))
            .or_default();
        bucket.source_entries += 1;
        add_duration(&mut bucket.source_actual_ms, duration_ms)?;
        add_duration(&mut bucket.source_planned_ms, planned_duration_ms)?;
        add_duration(&mut result.source_actual_ms, duration_ms)?;
        add_duration(&mut result.source_planned_ms, planned_duration_ms)?;

        let tombstoned: bool = transaction.query_row(
            "SELECT EXISTS(SELECT 1 FROM import_tombstones
             WHERE source = 'toggl_focus' AND organization_id = ?1
               AND workspace_source_id = ?2 AND entry_source_id = ?3)",
            params![
                archive.organization_id,
                archive.workspace_id,
                source_entry_id
            ],
            |row| row.get(0),
        )?;
        if tombstoned {
            result.tombstoned_entries += 1;
            bucket.tombstoned_entries += 1;
            continue;
        }
        transaction.execute(
            "INSERT OR IGNORE INTO entries(
                workspace_id, source_id, project_id, task_id, description,
                started_at, ended_at, planned_start, planned_end, billable, archived, source_data
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                workspace_id,
                source_entry_id,
                project_id,
                task_id,
                description,
                started_at,
                ended_at,
                planned_start,
                planned_end,
                billable,
                is_archived(entry),
                serde_json::to_string(entry)?
            ],
        )?;
        if transaction.changes() == 0 {
            result.duplicate_entries += 1;
            bucket.duplicate_entries += 1;
        } else {
            result.new_entries += 1;
            add_duration(&mut result.new_actual_ms, duration_ms)?;
            add_duration(&mut result.new_planned_ms, planned_duration_ms)?;
            bucket.new_entries += 1;
            add_duration(&mut bucket.new_actual_ms, duration_ms)?;
            add_duration(&mut bucket.new_planned_ms, planned_duration_ms)?;
        }
    }
    result.months_and_projects = buckets
        .into_iter()
        .map(|((month, project_id, project), bucket)| (month, project_id, project, bucket))
        .collect();
    Ok(result)
}

fn add_duration(total: &mut i64, duration: Option<i64>) -> Result<(), Box<dyn Error>> {
    *total = total
        .checked_add(duration.unwrap_or(0))
        .ok_or("Elapsed-time total exceeds the supported range")?;
    Ok(())
}

fn string_field(value: &Value, key: &str) -> Result<Option<String>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.clone())),
        Some(_) => Err(format!("Toggl Focus field {key} is not text").into()),
    }
}

fn nested_integer_field(value: &Value, object: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match value.get(object) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => integer_field(value, "id"),
    }
}

fn is_archived(value: &Value) -> bool {
    value
        .get("archived")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value
            .get("archived_at")
            .is_some_and(|timestamp| !timestamp.is_null())
}

pub(super) fn timestamp_field(value: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(
            chrono::DateTime::parse_from_rfc3339(value)?.timestamp_millis(),
        )),
        Some(_) => Err(format!("Toggl Focus field {key} is not an RFC 3339 timestamp").into()),
    }
}

pub(super) fn seconds_field(value: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let seconds = value
                .as_i64()
                .ok_or_else(|| format!("Toggl Focus field {key} is not an integer"))?;
            if seconds < 0 {
                return Err(format!("Toggl Focus field {key} is negative").into());
            }
            seconds
                .checked_mul(1000)
                .map(Some)
                .ok_or_else(|| format!("Toggl Focus field {key} is too large").into())
        }
    }
}
