use std::cmp::Reverse;

use askama::Template;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::Html,
};
use serde::Deserialize;

use crate::db::{Db, DbError, Report};

use super::{ApiError, api_error, parse_boundaries, query};

#[derive(Deserialize)]
pub(super) struct ReportQuery {
    start: i64,
    end: i64,
    boundaries: Option<String>,
    project_id: Option<i64>,
    session_minutes: Option<u16>,
    #[serde(default)]
    daily_reset: bool,
}

#[derive(Template)]
#[template(path = "report.html")]
struct ReportTemplate {
    total: String,
    start: i64,
    end: i64,
    rows: Vec<ReportRow>,
}

struct ReportRow {
    project_name: String,
    duration: String,
    share: i64,
}

#[derive(Template)]
#[template(path = "pomodoros.html")]
struct PomodoroTemplate {
    start: i64,
    end: i64,
    session_minutes: u16,
    daily_reset: bool,
    focus_time: String,
    completed: i64,
    carry: String,
    days: Vec<PomodoroRow>,
}

struct PomodoroRow {
    start: i64,
    focus_time: String,
    completed: i64,
    carry: String,
}

pub(super) async fn results(
    State(db): State<Db>,
    Query(filter): Query<ReportQuery>,
) -> Result<Html<String>, ApiError> {
    let ReportQuery {
        start,
        end,
        boundaries,
        project_id,
        session_minutes,
        daily_reset,
    } = filter;
    let html = if let Some(boundaries) = boundaries {
        let boundaries = parse_boundaries(&boundaries, 367, "Pomodoro")?;
        if boundaries.first() != Some(&start) || boundaries.last() != Some(&end) {
            return Err(
                DbError::Invalid("Pomodoro boundaries must match the date range".into()).into(),
            );
        }
        let session_minutes = session_minutes.unwrap_or(25);
        let axum::Json(report) = query(move || {
            db.pomodoro_report(&boundaries, project_id, session_minutes, daily_reset)
        })
        .await?;
        PomodoroTemplate {
            start,
            end,
            session_minutes,
            daily_reset,
            focus_time: format_focus_time(report.focus_seconds),
            completed: report.completed,
            carry: format_focus_time(report.carry_seconds),
            days: report
                .days
                .into_iter()
                .map(|day| PomodoroRow {
                    start: day.start,
                    focus_time: format_focus_time(day.focus_seconds),
                    completed: day.completed,
                    carry: format_focus_time(day.carry_seconds),
                })
                .collect(),
        }
        .render()
    } else {
        let axum::Json(report) = query(move || db.report(start, end)).await?;
        ReportTemplate::new(report, start, end).render()
    };
    html.map(Html).map_err(|error| {
        eprintln!("Report template render failed: {error}");
        ApiError(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Report unavailable",
        ))
    })
}

impl ReportTemplate {
    fn new(report: Report, start: i64, end: i64) -> Self {
        let total = format_duration(report.total_ms);
        let total_ms = i128::from(report.total_ms);
        let mut projects = report.projects;
        projects.sort_by_key(|project| Reverse(project.duration_ms));
        let rows = projects
            .into_iter()
            .map(|project| ReportRow {
                project_name: if project.project_name.is_empty() {
                    "No project".into()
                } else {
                    project.project_name
                },
                duration: format_duration(project.duration_ms),
                share: if total_ms == 0 {
                    0
                } else {
                    ((i128::from(project.duration_ms) * 100 + total_ms / 2) / total_ms) as i64
                },
            })
            .collect();
        Self {
            total,
            start,
            end,
            rows,
        }
    }
}

fn format_duration(milliseconds: i64) -> String {
    let minutes = milliseconds / 60_000;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

fn format_focus_time(seconds: i64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
}
