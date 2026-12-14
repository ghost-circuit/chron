use rusqlite::{OptionalExtension, Row, params};

use super::{Db, DbError, Project, ProjectColor, Task};

impl Db {
    pub fn projects(&self) -> Result<Vec<Project>, DbError> {
        let connection = self.connect()?;
        let mut statement = connection.prepare(
            "SELECT id, name, archived, color, source_data
             FROM projects ORDER BY archived, lower(name), id",
        )?;
        let rows = statement.query_map([], read_project)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }

    pub fn create_project(
        &self,
        name: String,
        color: Option<ProjectColor>,
    ) -> Result<Project, DbError> {
        let name = validate_name(name, "project")?;
        let connection = self.connect()?;
        connection
            .query_row(
                "INSERT INTO projects (name, color) VALUES (?1, ?2)
                     RETURNING id, name, archived, color, source_data",
                params![name, color],
                read_project,
            )
            .map_err(DbError::from)
    }

    pub fn update_project(
        &self,
        id: i64,
        name: String,
        archived: bool,
        color: Option<Option<ProjectColor>>,
    ) -> Result<Project, DbError> {
        let name = validate_name(name, "project")?;
        let connection = self.connect()?;
        connection
            .query_row(
                "UPDATE projects SET name = ?1, archived = ?2,
                         color = CASE WHEN ?3 THEN ?4 ELSE color END
                     WHERE id = ?5
                     RETURNING id, name, archived, color, source_data",
                params![name, archived, color.is_some(), color.flatten(), id],
                read_project,
            )
            .optional()?
            .ok_or(DbError::NotFound)
    }

    pub fn tasks(&self, project_id: Option<i64>) -> Result<Vec<Task>, DbError> {
        let connection = self.connect()?;
        let mut statement = connection.prepare(
            "SELECT id, project_id, name, archived FROM tasks
                 WHERE (?1 IS NULL OR project_id = ?1)
                 ORDER BY archived, lower(name), id",
        )?;
        let rows = statement.query_map([project_id], |row| {
            Ok(Task {
                id: row.get(0)?,
                project_id: row.get(1)?,
                name: row.get(2)?,
                archived: row.get(3)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
    }
}

fn read_project(row: &Row<'_>) -> rusqlite::Result<Project> {
    let source_data: String = row.get(4)?;
    let source_color = serde_json::from_str::<serde_json::Value>(&source_data)
        .ok()
        .and_then(|source| {
            let color = source.get("color")?.as_str()?;
            let hex = color.strip_prefix('#')?;
            (hex.len() == 6 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then(|| color.to_owned())
        });
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        archived: row.get(2)?,
        color: row.get(3)?,
        source_color,
    })
}

fn validate_name(name: String, kind: &str) -> Result<String, DbError> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.len() > 200 {
        return Err(DbError::Invalid(format!(
            "{kind} name must contain 1 to 200 bytes"
        )));
    }
    Ok(name)
}
