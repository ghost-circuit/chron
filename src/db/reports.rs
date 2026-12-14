use std::collections::BTreeMap;

use rusqlite::{Connection, Statement, params};

use super::{Db, DbError, Report, ReportProject, validate_range};

pub struct PomodoroReport {
    pub focus_seconds: i64,
    pub completed: i64,
    pub carry_seconds: i64,
    pub days: Vec<PomodoroDay>,
}

pub struct PomodoroDay {
    pub start: i64,
    pub focus_seconds: i64,
    pub completed: i64,
    pub carry_seconds: i64,
}

impl Db {
    pub fn report(&self, start: i64, end: i64) -> Result<Report, DbError> {
        validate_range(start, end)?;
        let connection = self.connect()?;
        let mut statement = completed_entries_statement(&connection)?;
        let mut rows = statement.query(params![start, end, None::<i64>])?;
        let mut projects = BTreeMap::<Option<i64>, ReportProject>::new();
        let mut total_ms = 0_i64;
        while let Some(row) = rows.next()? {
            let project_id = row.get(0)?;
            let project_name = row.get(1)?;
            let entry_start = row.get(2)?;
            let entry_end = row.get(3)?;
            let duration = overlap_duration(entry_start, entry_end, start, end)?;
            let project = projects.entry(project_id).or_insert_with(|| ReportProject {
                project_id,
                project_name,
                duration_ms: 0,
            });
            project.duration_ms = project.duration_ms.checked_add(duration).ok_or_else(|| {
                DbError::Invalid("project duration exceeds the supported range".into())
            })?;
            total_ms = total_ms.checked_add(duration).ok_or_else(|| {
                DbError::Invalid("report total exceeds the supported range".into())
            })?;
        }
        let mut projects = projects.into_values().collect::<Vec<_>>();
        projects.sort_by_key(|project| (project.project_name.to_lowercase(), project.project_id));
        Ok(Report { total_ms, projects })
    }

    pub fn calendar_totals(
        &self,
        boundaries: &[i64],
        project_id: Option<i64>,
    ) -> Result<Vec<i64>, DbError> {
        if !(2..=8).contains(&boundaries.len()) {
            return Err(DbError::Invalid(
                "calendar totals need 2 to 8 boundaries".into(),
            ));
        }
        self.daily_totals(boundaries, project_id)
    }

    pub fn pomodoro_report(
        &self,
        boundaries: &[i64],
        project_id: Option<i64>,
        session_minutes: u16,
        daily_reset: bool,
    ) -> Result<PomodoroReport, DbError> {
        if session_minutes == 0 {
            return Err(DbError::Invalid("Pomodoro length must be positive".into()));
        }
        let session_seconds = i64::from(session_minutes) * 60;
        let totals = self.daily_totals(boundaries, project_id)?;
        let mut report = PomodoroReport {
            focus_seconds: 0,
            completed: 0,
            carry_seconds: 0,
            days: Vec::with_capacity(totals.len()),
        };
        for (&start, milliseconds) in boundaries.iter().zip(totals) {
            let focus_seconds = milliseconds / 1_000;
            let available = focus_seconds + if daily_reset { 0 } else { report.carry_seconds };
            let day = PomodoroDay {
                start,
                focus_seconds,
                completed: available / session_seconds,
                carry_seconds: available % session_seconds,
            };
            report.focus_seconds = report
                .focus_seconds
                .checked_add(focus_seconds)
                .ok_or_else(|| DbError::Invalid("focus time exceeds the supported range".into()))?;
            report.completed += day.completed;
            report.carry_seconds = day.carry_seconds;
            report.days.push(day);
        }
        Ok(report)
    }

    fn daily_totals(
        &self,
        boundaries: &[i64],
        project_id: Option<i64>,
    ) -> Result<Vec<i64>, DbError> {
        let [start, .., end] = boundaries else {
            return Err(DbError::Invalid("daily totals need two boundaries".into()));
        };
        if project_id.is_some_and(|id| id <= 0) {
            return Err(DbError::Invalid("project id must be positive".into()));
        }
        for pair in boundaries.windows(2) {
            validate_range(pair[0], pair[1])?;
        }

        let connection = self.connect()?;
        let mut statement = completed_entries_statement(&connection)?;
        let mut rows = statement.query(params![start, end, project_id])?;
        let mut totals = vec![0_i64; boundaries.len() - 1];
        while let Some(row) = rows.next()? {
            let entry_start = row.get(2)?;
            let entry_end = row.get(3)?;
            let first_day = boundaries
                .partition_point(|&boundary| boundary <= entry_start)
                .saturating_sub(1);
            for (total, pair) in totals[first_day..]
                .iter_mut()
                .zip(boundaries[first_day..].windows(2))
                .take_while(|(_, pair)| pair[0] < entry_end)
            {
                let duration = overlap_duration(entry_start, entry_end, pair[0], pair[1])?;
                *total = total.checked_add(duration).ok_or_else(|| {
                    DbError::Invalid("daily total exceeds the supported range".into())
                })?;
            }
        }
        Ok(totals)
    }
}

fn completed_entries_statement(connection: &Connection) -> Result<Statement<'_>, DbError> {
    Ok(connection.prepare(include_str!("queries/completed_entries.sql"))?)
}

fn overlap_duration(
    entry_start: i64,
    entry_end: i64,
    start: i64,
    end: i64,
) -> Result<i64, DbError> {
    let clipped_start = entry_start.max(start);
    let clipped_end = entry_end.min(end);
    if clipped_end <= clipped_start {
        return Ok(0);
    }
    clipped_end
        .checked_sub(clipped_start)
        .ok_or_else(|| DbError::Invalid("entry duration is out of range".into()))
}
