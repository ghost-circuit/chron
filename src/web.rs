use std::net::{SocketAddr, SocketAddrV4};

use axum::{
    Extension, Json, Router,
    extract::{ConnectInfo, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use serde::Deserialize;

use crate::db::{Db, DbError, DesktopKeyStore, Entry, EntryInput, ProjectColor, TimerInput};

mod reports;
mod telegram;

pub(crate) async fn serve(db: Db, address: SocketAddr, instance: String) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(address).await?;
    let address = listener.local_addr()?;
    let host = address.to_string();
    let scheduler = tokio::spawn(crate::telegram::run_scheduler(db.clone()));
    let router = router(db, instance, host.clone()).layer(Extension(address));
    eprintln!("Chron is listening at http://{host}");
    let result = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await;
    scheduler.abort();
    result
}

fn router(db: Db, instance: String, host: String) -> Router {
    let origin = format!("http://{host}");
    Router::new()
        .route(
            "/",
            get(|| async {
                asset(
                    "text/html; charset=utf-8",
                    include_str!("../static/index.html"),
                )
            }),
        )
        .route(
            "/app.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../static/app.js"),
                )
            }),
        )
        .route(
            "/theme.js",
            get(|| async {
                asset(
                    "text/javascript; charset=utf-8",
                    include_str!("../static/theme.js"),
                )
            }),
        )
        .route(
            "/app.css",
            get(|| async { asset("text/css; charset=utf-8", include_str!("../static/app.css")) }),
        )
        .route(
            "/favicon.svg",
            get(|| async { asset("image/svg+xml", include_str!("../packaging/chron.svg")) }),
        )
        .route("/healthz", get(move || async move { instance }))
        .route("/api/database/recovery-key", post(recovery_key))
        .route("/api/projects", get(projects).post(create_project))
        .route("/api/projects/{id}", put(update_project))
        .route("/api/calendar-totals", get(calendar_totals))
        .route("/api/tasks", get(tasks))
        .route("/api/entries", get(entries).post(create_entry))
        .route("/api/entries/{id}", put(update_entry).delete(delete_entry))
        .route("/api/timer", get(timer).post(start_timer))
        .route("/api/timer/{id}/project", put(update_timer_project))
        .route("/api/timer/stop", post(stop_timer))
        .route("/api/report", get(report))
        .route("/reports/results", get(reports::results))
        .merge(telegram::routes())
        .with_state(db)
        .layer(middleware::from_fn(move |request, next| {
            check_browser(request, next, host.clone(), origin.clone())
        }))
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut signal) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = signal.recv() => {} }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}

fn asset(content_type: &'static str, text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, content_type)], text)
}

async fn check_browser(request: Request, next: Next, host: String, origin: String) -> Response {
    let headers = request.headers();
    if headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        != Some(&host)
    {
        return api_error(StatusCode::FORBIDDEN, "Unexpected request host");
    }
    if matches!(
        *request.method(),
        Method::POST | Method::PUT | Method::DELETE
    ) {
        if headers
            .get(header::ORIGIN)
            .is_some_and(|value| value.as_bytes() != origin.as_bytes())
        {
            return api_error(StatusCode::FORBIDDEN, "Unexpected request origin");
        }
        let content_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok());
        if content_type
            .and_then(|value| value.split(';').next())
            .map(str::trim)
            != Some("application/json")
        {
            return api_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Send an application/json request",
            );
        }
    }
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    response
}

fn api_error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(serde_json::json!({"error": message.into()}))).into_response()
}

struct ApiError(Response);

impl From<DbError> for ApiError {
    fn from(error: DbError) -> Self {
        let status = match error {
            DbError::Invalid(_) => StatusCode::BAD_REQUEST,
            DbError::NotFound => StatusCode::NOT_FOUND,
            DbError::Conflict(_) => StatusCode::CONFLICT,
            DbError::Sql(_) | DbError::Io(_) => {
                eprintln!("Database operation failed: {error}");
                return Self(api_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Database operation failed",
                ));
            }
        };
        Self(api_error(status, error.to_string()))
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        self.0
    }
}

impl From<tokio::task::JoinError> for ApiError {
    fn from(error: tokio::task::JoinError) -> Self {
        eprintln!("Database task failed: {error}");
        Self(api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Database task failed",
        ))
    }
}

async fn query<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, DbError> + Send + 'static,
) -> Result<Json<T>, ApiError> {
    Ok(Json(tokio::task::spawn_blocking(work).await??))
}

async fn recovery_key(
    State(db): State<Db>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Extension(server): Extension<SocketAddr>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !headers.contains_key(header::ORIGIN) {
        return Err(ApiError(api_error(
            StatusCode::FORBIDDEN,
            "Open Settings in Chron to view the recovery key.",
        )));
    }
    tokio::task::spawn_blocking(move || {
        if !same_user_connection(peer, server)? {
            return Err(ApiError(api_error(
                StatusCode::FORBIDDEN,
                "Open Chron in a local browser running under the same Linux account.",
            )));
        }
        let key = db.recovery_key(&DesktopKeyStore)?;
        Ok(Json(key.as_str()).into_response())
    })
    .await?
}

fn same_user_connection(peer: SocketAddr, server: SocketAddr) -> Result<bool, DbError> {
    let (SocketAddr::V4(peer), SocketAddr::V4(server)) = (peer, server) else {
        return Ok(false);
    };
    if !peer.ip().is_loopback() || !server.ip().is_loopback() {
        return Ok(false);
    }
    // The client half of the established loopback connection carries the browser's UID.
    let uid = unsafe { libc::geteuid() }.to_string();
    let mapped_prefix = format!(
        "0000000000000000{:08X}",
        u32::from_ne_bytes([0, 0, 255, 255])
    );
    for (path, prefix) in [
        ("/proc/net/tcp", ""),
        ("/proc/net/tcp6", mapped_prefix.as_str()),
    ] {
        let table = match std::fs::read_to_string(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        let endpoint = |socket: SocketAddrV4| {
            format!(
                "{prefix}{:08X}:{:04X}",
                u32::from_ne_bytes(socket.ip().octets()),
                socket.port()
            )
        };
        if has_owned_socket(&table, &endpoint(peer), &endpoint(server), &uid) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_owned_socket(table: &str, peer: &str, server: &str, uid: &str) -> bool {
    table.lines().any(|line| {
        let mut fields = line.split_ascii_whitespace().skip(1);
        fields.next() == Some(peer)
            && fields.next() == Some(server)
            && fields.next() == Some("01")
            && fields.nth(3) == Some(uid)
    })
}

#[derive(Deserialize)]
struct Range {
    start: i64,
    end: i64,
}

#[derive(Deserialize)]
struct ProjectFilter {
    project_id: Option<i64>,
}

#[derive(Deserialize)]
struct ProjectName {
    name: String,
    #[serde(default)]
    color: Option<ProjectColor>,
}

#[derive(Deserialize)]
struct ProjectEdit {
    name: String,
    archived: bool,
    #[serde(default, deserialize_with = "deserialize_project_color")]
    color: Option<Option<ProjectColor>>,
}

fn deserialize_project_color<'de, D>(
    deserializer: D,
) -> Result<Option<Option<ProjectColor>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<ProjectColor>::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
struct CalendarFilter {
    boundaries: String,
    project_id: Option<i64>,
}

#[derive(Deserialize)]
struct EntryEdit {
    #[serde(flatten)]
    entry: EntryInput,
    expected_timer: Option<Entry>,
}

#[derive(Deserialize)]
struct TimerStop {
    id: i64,
}

#[derive(Deserialize)]
struct TimerProject {
    #[serde(deserialize_with = "Option::deserialize")]
    project_id: Option<i64>,
}

async fn projects(State(db): State<Db>) -> Result<impl IntoResponse, ApiError> {
    query(move || db.projects()).await
}

async fn create_project(
    State(db): State<Db>,
    Json(input): Json<ProjectName>,
) -> Result<impl IntoResponse, ApiError> {
    Ok((
        StatusCode::CREATED,
        query(move || db.create_project(input.name, input.color)).await?,
    ))
}

async fn update_project(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Json(input): Json<ProjectEdit>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.update_project(id, input.name, input.archived, input.color)).await
}

async fn tasks(
    State(db): State<Db>,
    Query(filter): Query<ProjectFilter>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.tasks(filter.project_id)).await
}

async fn entries(
    State(db): State<Db>,
    Query(range): Query<Range>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.entries(range.start, range.end)).await
}

async fn create_entry(
    State(db): State<Db>,
    Json(input): Json<EntryInput>,
) -> Result<impl IntoResponse, ApiError> {
    Ok((
        StatusCode::CREATED,
        query(move || db.create_entry(input)).await?,
    ))
}

async fn update_entry(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Json(input): Json<EntryEdit>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.update_entry(id, input.entry, input.expected_timer.as_ref())).await
}

async fn delete_entry(State(db): State<Db>, Path(id): Path<i64>) -> Result<StatusCode, ApiError> {
    let Json(()) = query(move || db.delete_entry(id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn timer(State(db): State<Db>) -> Result<impl IntoResponse, ApiError> {
    query(move || db.timer()).await
}

async fn start_timer(
    State(db): State<Db>,
    Json(input): Json<TimerInput>,
) -> Result<impl IntoResponse, ApiError> {
    Ok((
        StatusCode::CREATED,
        query(move || db.start_timer(input)).await?,
    ))
}

async fn stop_timer(
    State(db): State<Db>,
    Json(input): Json<TimerStop>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.stop_timer(input.id)).await
}

async fn update_timer_project(
    State(db): State<Db>,
    Path(id): Path<i64>,
    Json(input): Json<TimerProject>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.set_timer_project(id, input.project_id)).await
}

async fn report(
    State(db): State<Db>,
    Query(range): Query<Range>,
) -> Result<impl IntoResponse, ApiError> {
    query(move || db.report(range.start, range.end)).await
}

async fn calendar_totals(
    State(db): State<Db>,
    Query(filter): Query<CalendarFilter>,
) -> Result<impl IntoResponse, ApiError> {
    let boundaries = parse_boundaries(&filter.boundaries, 8, "calendar")?;
    query(move || db.calendar_totals(&boundaries, filter.project_id)).await
}

fn parse_boundaries(value: &str, max: usize, label: &str) -> Result<Vec<i64>, ApiError> {
    let mut boundaries = Vec::new();
    for item in value.split(',') {
        if boundaries.len() == max {
            return Err(DbError::Invalid(format!(
                "{label} totals accept at most {max} boundaries"
            ))
            .into());
        }
        boundaries.push(item.parse().map_err(|_| {
            DbError::Invalid(format!("{label} boundaries must be integer milliseconds"))
        })?);
    }
    if boundaries.len() < 2 {
        return Err(DbError::Invalid(format!("{label} totals need 2 to {max} boundaries")).into());
    }
    Ok(boundaries)
}

#[cfg(test)]
mod tests;
