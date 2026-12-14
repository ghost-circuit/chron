use std::{fs::File, io, path::PathBuf, sync::Arc};

use chrono::{DateTime, Utc};
use rusqlite::types::{FromSql, FromSqlError, FromSqlResult, ToSql, ToSqlOutput, ValueRef};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod encryption;
mod entries;
mod keyring;
mod locks;
mod projects;
mod reports;
mod schema;

pub(crate) use keyring::{DbKey, DesktopKeyStore, KeyStore};

#[cfg(test)]
mod encryption_tests;

#[cfg(test)]
mod tests;

const SCHEMA_VERSION: i64 = 3;

#[derive(Clone)]
pub struct Db {
    path: PathBuf,
    key: Option<keyring::DbKey>,
    _lock: Arc<File>,
}

impl Db {
    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub(crate) fn recovery_key(
        &self,
        store: &impl KeyStore,
    ) -> Result<zeroize::Zeroizing<String>, DbError> {
        let opened_key = self
            .key
            .as_ref()
            .ok_or_else(|| DbError::Conflict("This database is not encrypted.".into()))?;
        let salt = encryption::database_salt(&self.path)?
            .ok_or_else(|| DbError::Conflict("The database file has changed.".into()))?;
        let key = store.load(&salt)?;
        if key.raw_bytes() != opened_key.raw_bytes() {
            return Err(DbError::Conflict(
                "The keyring key does not match the open database.".into(),
            ));
        }
        Ok(key.to_recovery_string())
    }
}

#[derive(Debug, Error)]
pub enum DbError {
    #[error("{0}")]
    Invalid(String),
    #[error("record not found")]
    NotFound,
    #[error("{0}")]
    Conflict(String),
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub description: String,
    pub project_id: Option<i64>,
    pub task_id: Option<i64>,
    pub project_name: Option<String>,
    pub task_name: Option<String>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub planned_start: Option<i64>,
    pub planned_end: Option<i64>,
    pub billable: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TimerInput {
    #[serde(default)]
    pub description: String,
    pub project_id: Option<i64>,
    pub task_id: Option<i64>,
    #[serde(default)]
    pub billable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EntryInput {
    pub description: String,
    pub project_id: Option<i64>,
    pub task_id: Option<i64>,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub planned_start: Option<i64>,
    pub planned_end: Option<i64>,
    #[serde(default)]
    pub billable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Project {
    pub id: i64,
    pub name: String,
    pub archived: bool,
    pub color: Option<ProjectColor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_color: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProjectColor {
    Sage,
    Blue,
    Amber,
    Plum,
}

impl ProjectColor {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sage => "sage",
            Self::Blue => "blue",
            Self::Amber => "amber",
            Self::Plum => "plum",
        }
    }
}

impl FromSql for ProjectColor {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "sage" => Ok(Self::Sage),
            "blue" => Ok(Self::Blue),
            "amber" => Ok(Self::Amber),
            "plum" => Ok(Self::Plum),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

impl ToSql for ProjectColor {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Borrowed(ValueRef::Text(
            self.as_str().as_bytes(),
        )))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub project_id: Option<i64>,
    pub name: String,
    pub archived: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub total_ms: i64,
    pub projects: Vec<ReportProject>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportProject {
    pub project_id: Option<i64>,
    pub project_name: String,
    pub duration_ms: i64,
}

fn validate_range(start: i64, end: i64) -> Result<(), DbError> {
    validate_timestamp(start)?;
    validate_timestamp(end)?;
    if end <= start {
        return Err(DbError::Invalid("range end must be after start".into()));
    }
    Ok(())
}

fn validate_timestamp(timestamp: i64) -> Result<(), DbError> {
    if DateTime::<Utc>::from_timestamp_millis(timestamp).is_none() {
        return Err(DbError::Invalid(
            "timestamp is outside the supported range".into(),
        ));
    }
    Ok(())
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}
