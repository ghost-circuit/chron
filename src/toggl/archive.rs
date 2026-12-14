use std::{
    collections::HashSet,
    error::Error,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::{fs::OpenOptionsExt, io::AsRawFd},
    path::{Path, PathBuf},
};

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};
use serde_json::Value;

const ARCHIVE_VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Archive {
    pub(super) format_version: u32,
    pub(super) source: String,
    pub(super) organization_id: i64,
    pub(super) workspace_id: i64,
    pub(super) workspace_name: String,
    pub(super) date_from: String,
    pub(super) date_through: String,
    pub(super) clients: Vec<Value>,
    pub(super) tags: Vec<Value>,
    pub(super) projects: Vec<Value>,
    pub(super) tasks: Vec<ArchivedTask>,
    pub(super) entries: Vec<Value>,
    pub(super) project_page: u32,
    pub(super) project_done: bool,
    pub(super) task_active_page: u32,
    pub(super) task_active_done: bool,
    pub(super) task_archived_page: u32,
    pub(super) task_archived_done: bool,
    pub(super) client_page: u32,
    pub(super) clients_done: bool,
    pub(super) tag_page: u32,
    pub(super) tags_done: bool,
    pub(super) completed_months: Vec<String>,
    pub(super) complete: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct ArchivedTask {
    pub(super) source_parent_task_id: Option<i64>,
    pub(super) data: Value,
}

impl Archive {
    pub(super) fn new(organization_id: i64, workspace_id: i64, from: &str, through: &str) -> Self {
        Self {
            format_version: ARCHIVE_VERSION,
            source: "toggl_focus".to_owned(),
            organization_id,
            workspace_id,
            workspace_name: format!("Toggl Focus workspace {workspace_id}"),
            date_from: from.to_owned(),
            date_through: through.to_owned(),
            clients: Vec::new(),
            tags: Vec::new(),
            projects: Vec::new(),
            tasks: Vec::new(),
            entries: Vec::new(),
            project_page: 1,
            project_done: false,
            task_active_page: 1,
            task_active_done: false,
            task_archived_page: 1,
            task_archived_done: false,
            client_page: 1,
            clients_done: false,
            tag_page: 1,
            tags_done: false,
            completed_months: Vec::new(),
            complete: false,
        }
    }

    pub(super) fn assert_matches(
        &self,
        org_id: i64,
        workspace_id: i64,
        from: &str,
        through: &str,
    ) -> Result<(), Box<dyn Error>> {
        if self.format_version != ARCHIVE_VERSION || self.source != "toggl_focus" {
            return Err("The partial archive has an unsupported format or source".into());
        }
        if self.organization_id != org_id
            || self.workspace_id != workspace_id
            || self.date_from != from
            || self.date_through != through
        {
            return Err(
                "The partial archive belongs to a different organization, workspace, or date range"
                    .into(),
            );
        }
        if self.complete {
            return Err("The requested archive is already complete".into());
        }
        Ok(())
    }
}

pub(super) fn rows_from(value: &Value) -> Result<Vec<Value>, Box<dyn Error>> {
    let rows = if let Some(rows) = value.as_array() {
        rows
    } else if let Some(rows) = value.get("data").and_then(Value::as_array) {
        rows
    } else if let Some(rows) = value.get("items").and_then(Value::as_array) {
        rows
    } else {
        return Err("Toggl Focus returned a response without an item array".into());
    };
    Ok(rows.to_vec())
}

pub(super) fn append_unique(
    target: &mut Vec<Value>,
    values: Vec<Value>,
) -> Result<(), Box<dyn Error>> {
    let mut ids = target
        .iter()
        .map(source_id)
        .collect::<Result<HashSet<_>, _>>()?;
    for value in values {
        if ids.insert(source_id(&value)?) {
            target.push(value);
        }
    }
    Ok(())
}

pub(super) fn append_unique_tasks(
    target: &mut Vec<ArchivedTask>,
    values: Vec<ArchivedTask>,
) -> Result<(), Box<dyn Error>> {
    let mut ids = target
        .iter()
        .map(|task| source_id(&task.data))
        .collect::<Result<HashSet<_>, _>>()?;
    for task in values {
        if ids.insert(source_id(&task.data)?) {
            target.push(task);
        }
    }
    Ok(())
}

pub(super) fn flatten_task(
    value: Value,
    inherited_parent: Option<i64>,
    output: &mut Vec<ArchivedTask>,
) -> Result<(), Box<dyn Error>> {
    let task_id = source_id(&value)?;
    let parent_id = integer_field(&value, "parent_task_id")?.or(inherited_parent);
    let subtasks = value
        .get("subtasks")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    output.push(ArchivedTask {
        source_parent_task_id: parent_id,
        data: value,
    });
    for subtask in subtasks {
        flatten_task(subtask, Some(task_id), output)?;
    }
    Ok(())
}

pub(super) fn source_id(value: &Value) -> Result<i64, Box<dyn Error>> {
    value
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| "Toggl Focus record has no positive integer id".into())
}

pub(super) fn integer_field(value: &Value, key: &str) -> Result<Option<i64>, Box<dyn Error>> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| format!("Toggl Focus field {key} is not a positive integer").into()),
    }
}

pub(super) fn parse_date(value: &str) -> Result<NaiveDate, Box<dyn Error>> {
    Ok(NaiveDate::parse_from_str(value, "%Y-%m-%d")?)
}

pub(super) fn partial_path(path: &Path) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(".partial");
    PathBuf::from(value)
}

pub(super) fn write_atomic(path: &Path, archive: &Archive) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, archive)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}

pub(super) fn write_new_atomic(path: &Path, archive: &Archive) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, archive)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(path)?;
    Ok(())
}

pub(super) fn lock_archive(partial_path: &Path) -> Result<File, Box<dyn Error>> {
    let mut lock_path = partial_path.as_os_str().to_os_string();
    lock_path.push(".lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(PathBuf::from(lock_path))?;
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    if unsafe { flock(lock.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0 {
        return Err("Another download is using this archive path".into());
    }
    Ok(lock)
}

pub(super) fn validate_archive(archive: &Archive) -> Result<(), Box<dyn Error>> {
    if archive.format_version != ARCHIVE_VERSION
        || archive.source != "toggl_focus"
        || !archive.complete
    {
        return Err("The Toggl Focus archive is incomplete or has an unsupported format".into());
    }
    if archive.organization_id <= 0 || archive.workspace_id <= 0 {
        return Err("The archive has invalid organization or workspace IDs".into());
    }
    if archive.workspace_name.trim().is_empty()
        || !archive.clients_done
        || !archive.tags_done
        || !archive.project_done
        || !archive.task_active_done
        || !archive.task_archived_done
    {
        return Err("The archive is missing workspace or related resource metadata".into());
    }
    let from = parse_date(&archive.date_from)?;
    let through = parse_date(&archive.date_through)?;
    if from > through {
        return Err("The archive contains an invalid date range".into());
    }
    if archive.completed_months != expected_month_keys(from, through)? {
        return Err("The archive is missing or has invalid monthly time-entry checkpoints".into());
    }
    validate_metadata_rows(archive.clients.iter(), "client")?;
    validate_metadata_rows(archive.tags.iter(), "tag")?;
    validate_metadata_rows(archive.projects.iter(), "project")?;
    validate_metadata_rows(archive.tasks.iter().map(|task| &task.data), "task")?;
    validate_metadata_rows(archive.entries.iter(), "time entry")?;
    Ok(())
}

fn validate_metadata_rows<'a>(
    rows: impl Iterator<Item = &'a Value>,
    kind: &str,
) -> Result<(), Box<dyn Error>> {
    let mut ids = HashSet::new();
    for row in rows {
        let id =
            source_id(row).map_err(|_| format!("The archive contains a {kind} without an ID"))?;
        if !ids.insert(id) {
            return Err(format!("The archive contains duplicate {kind} ID {id}").into());
        }
    }
    Ok(())
}

fn expected_month_keys(
    mut cursor: NaiveDate,
    through: NaiveDate,
) -> Result<Vec<String>, Box<dyn Error>> {
    let mut months = Vec::new();
    while cursor <= through {
        let next_month = if cursor.month() == 12 {
            NaiveDate::from_ymd_opt(cursor.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(cursor.year(), cursor.month() + 1, 1)
        }
        .ok_or("Date range exceeds the supported calendar")?;
        let chunk_through = next_month
            .pred_opt()
            .ok_or("Invalid month boundary")?
            .min(through);
        months.push(format!("{cursor}..{chunk_through}"));
        cursor = chunk_through
            .checked_add_days(Days::new(1))
            .ok_or("Date range exceeds the supported calendar")?;
    }
    Ok(months)
}
