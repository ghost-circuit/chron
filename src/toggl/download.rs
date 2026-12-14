use std::{error::Error, fs, path::Path, thread, time::Duration};

use chrono::{Datelike, Days, NaiveDate};
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use serde_json::Value;

use super::archive::{
    Archive, append_unique, append_unique_tasks, flatten_task, lock_archive, parse_date,
    partial_path, rows_from, validate_archive, write_atomic, write_new_atomic,
};

const API_BASE: &str = "https://focus.toggl.com/api";
const PAGE_SIZE: u16 = 100;

pub(crate) fn download(
    archive_path: &Path,
    from: &str,
    through: &str,
    scope: Option<(i64, i64)>,
    api_key: &str,
) -> Result<(), Box<dyn Error>> {
    let (organization_id, workspace_id) =
        scope.ok_or("Set both --organization and --workspace to select a Toggl Focus workspace")?;
    if organization_id <= 0 || workspace_id <= 0 {
        return Err("Organization and workspace IDs must be positive".into());
    }
    let date_from = parse_date(from)?;
    let date_through = parse_date(through)?;
    if date_from > date_through {
        return Err("The start date must be on or before the end date".into());
    }
    let api_key = api_key.trim();
    if api_key.is_empty() {
        return Err("TOGGL_FOCUS_API_KEY is empty".into());
    }

    if let Some(parent) = archive_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    let partial_path = partial_path(archive_path);
    let _lock = lock_archive(&partial_path)?;
    if archive_path.exists() {
        return Err(format!("{} already exists", archive_path.display()).into());
    }
    let mut archive = if partial_path.exists() {
        let contents = fs::read(&partial_path)?;
        let archive: Archive = serde_json::from_slice(&contents)?;
        archive.assert_matches(organization_id, workspace_id, from, through)?;
        archive
    } else {
        Archive::new(organization_id, workspace_id, from, through)
    };

    let client = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(120))
        .redirect(Policy::none())
        .user_agent(concat!("chron/", env!("CARGO_PKG_VERSION")))
        .build()?;
    write_atomic(&partial_path, &archive)?;

    download_clients(&client, api_key, &mut archive, &partial_path)?;
    download_tags(&client, api_key, &mut archive, &partial_path)?;
    download_projects(&client, api_key, &mut archive, &partial_path)?;
    download_tasks(&client, api_key, &mut archive, &partial_path)?;
    download_entry_months(
        &client,
        api_key,
        &mut archive,
        date_from,
        date_through,
        &partial_path,
    )?;

    archive.complete = true;
    validate_archive(&archive)?;
    write_new_atomic(archive_path, &archive)?;
    fs::remove_file(&partial_path)?;
    println!(
        "Saved {} time entries, {} projects, {} tasks, {} clients, and {} tags to {}",
        archive.entries.len(),
        archive.projects.len(),
        archive.tasks.len(),
        archive.clients.len(),
        archive.tags.len(),
        archive_path.display()
    );
    Ok(())
}

fn download_clients(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let url = format!("{API_BASE}/workspaces/{}/clients", archive.workspace_id);
    while !archive.clients_done {
        let rows = fetch_page(client, api_key, &url, archive.client_page, &[])?;
        if rows.is_empty() {
            archive.clients_done = true;
        } else {
            append_unique(&mut archive.clients, rows)?;
            archive.client_page += 1;
        }
        write_atomic(path, archive)?;
    }
    Ok(())
}

fn download_tags(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let url = format!("{API_BASE}/workspaces/{}/tags", archive.workspace_id);
    while !archive.tags_done {
        let rows = fetch_page(
            client,
            api_key,
            &url,
            archive.tag_page,
            &[("include_archived", "true")],
        )?;
        if rows.is_empty() {
            archive.tags_done = true;
        } else {
            append_unique(&mut archive.tags, rows)?;
            archive.tag_page += 1;
        }
        write_atomic(path, archive)?;
    }
    Ok(())
}

fn download_projects(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let url = format!(
        "{API_BASE}/organizations/{}/workspaces/{}/projects",
        archive.organization_id, archive.workspace_id
    );
    let filters = [("archived", ""), ("completed", "")];
    while !archive.project_done {
        let rows = fetch_page(client, api_key, &url, archive.project_page, &filters)?;
        if rows.is_empty() {
            archive.project_done = true;
        } else {
            append_unique(&mut archive.projects, rows)?;
            archive.project_page += 1;
        }
        write_atomic(path, archive)?;
    }
    Ok(())
}

fn download_tasks(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    let url = format!(
        "{API_BASE}/organizations/{}/workspaces/{}/tasks",
        archive.organization_id, archive.workspace_id
    );
    download_task_pages(client, api_key, archive, path, &url, false)?;
    download_task_pages(client, api_key, archive, path, &url, true)
}

fn download_task_pages(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    path: &Path,
    url: &str,
    archived: bool,
) -> Result<(), Box<dyn Error>> {
    loop {
        let (page, done) = if archived {
            (archive.task_archived_page, archive.task_archived_done)
        } else {
            (archive.task_active_page, archive.task_active_done)
        };
        if done {
            return Ok(());
        }
        let rows = fetch_page(
            client,
            api_key,
            url,
            page,
            &[
                ("archived", if archived { "true" } else { "false" }),
                ("include_project_completed", "true"),
                ("include_drafts", "true"),
                ("disable_aggregations", "true"),
            ],
        )?;
        if rows.is_empty() {
            if archived {
                archive.task_archived_done = true;
            } else {
                archive.task_active_done = true;
            }
        } else {
            let mut flattened = Vec::new();
            for row in rows {
                flatten_task(row, None, &mut flattened)?;
            }
            append_unique_tasks(&mut archive.tasks, flattened)?;
            if archived {
                archive.task_archived_page += 1;
            } else {
                archive.task_active_page += 1;
            }
        }
        write_atomic(path, archive)?;
    }
}

fn download_entry_months(
    client: &Client,
    api_key: &str,
    archive: &mut Archive,
    mut cursor: NaiveDate,
    through: NaiveDate,
    path: &Path,
) -> Result<(), Box<dyn Error>> {
    while cursor <= through {
        let next_month = if cursor.month() == 12 {
            NaiveDate::from_ymd_opt(cursor.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(cursor.year(), cursor.month() + 1, 1)
        }
        .ok_or("Date range exceeds the supported calendar")?;
        let last_day = next_month.pred_opt().ok_or("Invalid month boundary")?;
        let chunk_through = last_day.min(through);
        let key = format!("{cursor}..{chunk_through}");
        if archive.completed_months.contains(&key) {
            cursor = chunk_through
                .checked_add_days(Days::new(1))
                .ok_or("Date range exceeds the supported calendar")?;
            continue;
        }

        let next_day = chunk_through
            .checked_add_days(Days::new(1))
            .ok_or("Date range exceeds the supported calendar")?;
        let date_from = format!("{cursor}T00:00:00Z");
        let date_to = format!("{next_day}T00:00:00Z");
        let url = format!(
            "{API_BASE}/organizations/{}/workspaces/{}/time-entries/stream",
            archive.organization_id, archive.workspace_id
        );
        let value = request_json(
            client,
            api_key,
            &url,
            &[
                ("date_from", date_from.as_str()),
                ("date_to", date_to.as_str()),
                ("include_taskless", "true"),
                ("expand_calendar_event", "true"),
            ],
        )?;
        let rows = rows_from(&value)?;
        append_unique(&mut archive.entries, rows)?;
        archive.completed_months.push(key);
        write_atomic(path, archive)?;
        cursor = next_day;
    }
    Ok(())
}

fn fetch_page(
    client: &Client,
    api_key: &str,
    url: &str,
    page: u32,
    extra: &[(&str, &str)],
) -> Result<Vec<Value>, Box<dyn Error>> {
    let page_string = page.to_string();
    let per_page = PAGE_SIZE.to_string();
    let mut query = vec![
        ("page", page_string.as_str()),
        ("per_page", per_page.as_str()),
    ];
    query.extend_from_slice(extra);
    let response = request_json(client, api_key, url, &query)?;
    rows_from(&response)
}

fn request_json(
    client: &Client,
    api_key: &str,
    url: &str,
    query: &[(&str, &str)],
) -> Result<Value, Box<dyn Error>> {
    for attempt in 0..5 {
        let response = client.get(url).bearer_auth(api_key).query(query).send();
        let response = match response {
            Ok(response) => response,
            Err(error)
                if attempt < 4 && error.is_timeout() || attempt < 4 && error.is_connect() =>
            {
                thread::sleep(Duration::from_secs(1 << attempt));
                continue;
            }
            Err(error) => return Err(format!("Toggl Focus request failed: {error}").into()),
        };
        let status = response.status();
        if status.is_success() {
            return response
                .json::<Value>()
                .map_err(|error| format!("Toggl Focus returned invalid JSON: {error}").into());
        }
        if (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error()) && attempt < 4 {
            let delay = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|seconds| *seconds <= 60)
                .unwrap_or(1 << attempt);
            thread::sleep(Duration::from_secs(delay));
            continue;
        }
        let hint = if status == StatusCode::PAYMENT_REQUIRED {
            " API quota reached. The partial archive is saved. Retry after the quota resets."
        } else if status == StatusCode::UNAUTHORIZED {
            " Check the Toggl Focus API key."
        } else {
            ""
        };
        return Err(format!("Toggl Focus returned HTTP {status}.{hint}").into());
    }
    Err("Toggl Focus request retries were exhausted".into())
}
