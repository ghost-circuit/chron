use axum::body::{Body, to_bytes};
use tower::ServiceExt;

use super::*;

fn json_request(method: Method, uri: &str, host: &str, body: &str) -> Request<Body> {
    Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, host)
        .header(header::ORIGIN, format!("http://{host}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_owned()))
        .unwrap()
}

#[test]
fn recovery_requires_the_client_side_of_an_established_same_user_socket() {
    let table = "0: 0100007F:A100 0100007F:B200 01 0:0 00:0 0 1000 0 1";
    let (client, server) = ("0100007F:A100", "0100007F:B200");
    assert!(has_owned_socket(table, client, server, "1000"));
    assert!(!has_owned_socket(table, server, client, "1000"));
    assert!(!has_owned_socket(table, client, server, "1001"));
    assert!(!has_owned_socket(
        &table.replace(" 01 ", " 06 "),
        client,
        server,
        "1000"
    ));
}

#[tokio::test]
async fn recovery_key_requires_a_local_origin_post_and_an_encrypted_database() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = listener.local_addr().unwrap();
    let client = std::net::TcpStream::connect(server).unwrap();
    let (_socket, peer) = listener.accept().unwrap();
    let host = server.to_string();
    let app = router(db, "chron/test".into(), host.clone())
        .layer(Extension(server))
        .layer(Extension(ConnectInfo(peer)));
    let path = "/api/database/recovery-key";
    let request = || json_request(Method::POST, path, &host, "{}");
    for (method, origin, status) in [
        (Method::GET, None, StatusCode::METHOD_NOT_ALLOWED),
        (Method::POST, None, StatusCode::FORBIDDEN),
        (
            Method::POST,
            Some("http://remote.test".into()),
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            Some(format!("http://{host}")),
            StatusCode::CONFLICT,
        ),
    ] {
        let mut req = request();
        *req.method_mut() = method;
        req.headers_mut().remove(header::ORIGIN);
        if let Some(origin) = origin {
            req.headers_mut()
                .insert(header::ORIGIN, origin.parse().unwrap());
        }
        let response = app.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), status);
        if status == StatusCode::CONFLICT {
            assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()["error"],
                "This database is not encrypted."
            );
        }
    }
    drop(client);
    assert_eq!(
        app.oneshot(request()).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn only_local_json_requests_can_create_projects() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let host = "127.0.0.1:54876";
    let app = router(db, "chron/test".into(), host.into());

    for (request_host, origin, content_type, status) in [
        (
            "remote.test",
            "http://remote.test",
            "application/json",
            StatusCode::FORBIDDEN,
        ),
        (
            host,
            "http://remote.test",
            "application/json",
            StatusCode::FORBIDDEN,
        ),
        (
            host,
            "http://127.0.0.1:54876",
            "text/plain",
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            host,
            "http://127.0.0.1:54876",
            "application/json",
            StatusCode::CREATED,
        ),
    ] {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/projects")
            .header(header::HOST, request_host)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, content_type)
            .body(Body::from(r#"{"name":"Local"}"#))
            .unwrap();
        assert_eq!(app.clone().oneshot(request).await.unwrap().status(), status);
    }

    let request = Request::builder()
        .uri("/api/projects")
        .header(header::HOST, host)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let projects: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["name"], "Local");
    assert_eq!(projects[0]["color"], serde_json::Value::Null);
}

#[tokio::test]
async fn running_timer_project_endpoint_updates_only_the_current_timer() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let new_project = db.create_project("New".into(), None).unwrap();
    let timer = db.start_timer(Default::default()).unwrap();
    let host = "127.0.0.1:54884";
    let app = router(db.clone(), "chron/test".into(), host.into());
    let path = format!("/api/timer/{}/project", timer.id);

    let put_project = |body: &str| {
        app.clone()
            .oneshot(json_request(Method::PUT, &path, host, body))
    };
    let response = put_project(&format!(r#"{{"project_id":{}}}"#, new_project.id))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let updated: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(updated["project_id"], new_project.id);
    assert_eq!(updated["started_at"], timer.started_at.unwrap());
    for (body, status) in [
        ("{}", StatusCode::UNPROCESSABLE_ENTITY),
        (r#"{"project_id":-1}"#, StatusCode::BAD_REQUEST),
        (r#"{"project_id":null}"#, StatusCode::OK),
    ] {
        assert_eq!(put_project(body).await.unwrap().status(), status);
    }
    assert_eq!(db.timer().unwrap().unwrap().project_id, None);

    db.stop_timer(timer.id).unwrap();
    let response = put_project(r#"{"project_id":null}"#).await.unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
}

#[tokio::test]
async fn entry_edits_can_keep_only_the_expected_timer_running() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let timer = db.start_timer(Default::default()).unwrap();
    let host = "127.0.0.1:54884";
    let app = router(db.clone(), "chron/test".into(), host.into());
    let path = format!("/api/entries/{}", timer.id);
    let mut edit = serde_json::json!({
        "description": "  In progress  ",
        "started_at": timer.started_at,
        "ended_at": null,
        "billable": true,
    });
    let put = |body: &serde_json::Value| {
        app.clone()
            .oneshot(json_request(Method::PUT, &path, host, &body.to_string()))
    };
    assert_eq!(put(&edit).await.unwrap().status(), StatusCode::BAD_REQUEST);
    edit["expected_timer"] = serde_json::json!(timer);
    let create = json_request(Method::POST, "/api/entries", host, &edit.to_string());
    assert_eq!(
        app.clone().oneshot(create).await.unwrap().status(),
        StatusCode::BAD_REQUEST
    );
    for (field, value) in [
        ("started_at", serde_json::Value::Null),
        ("started_at", (timer.started_at.unwrap() + 3_600_000).into()),
        ("planned_start", 100.into()),
        ("project_id", (-1).into()),
        ("task_id", (-1).into()),
    ] {
        let mut invalid = edit.clone();
        invalid[field] = value;
        assert_eq!(
            put(&invalid).await.unwrap().status(),
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(db.timer().unwrap(), Some(timer.clone()));

    let response = put(&edit).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let updated: Entry = serde_json::from_slice(&body).unwrap();
    assert_eq!(updated.id, timer.id);
    assert_eq!(updated.description, "In progress");
    assert!(updated.billable);
    assert_eq!(updated.started_at, timer.started_at);
    assert_eq!(updated.ended_at, None);

    edit["description"] = "Stale edit".into();
    assert_eq!(put(&edit).await.unwrap().status(), StatusCode::CONFLICT);
    assert_eq!(db.timer().unwrap(), Some(updated));
}

#[tokio::test]
async fn project_colors_can_be_set_preserved_reset_and_invalid_values_are_rejected() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let host = "127.0.0.1:54877";
    let app = router(db, "chron/test".into(), host.into());

    let response = app
        .clone()
        .oneshot(json_request(
            Method::POST,
            "/api/projects",
            host,
            r#"{"name":"Colored","color":"blue"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let project: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = project["id"].as_i64().unwrap();
    assert_eq!(project["color"], "blue");

    let response = app
        .clone()
        .oneshot(json_request(
            Method::PUT,
            &format!("/api/projects/{id}"),
            host,
            r#"{"name":"Renamed","archived":false}"#,
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let project: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(project["color"], "blue");

    let response = app
        .clone()
        .oneshot(json_request(
            Method::PUT,
            &format!("/api/projects/{id}"),
            host,
            r#"{"name":"Renamed","archived":false,"color":null}"#,
        ))
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let project: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(project["color"], serde_json::Value::Null);

    let response = app
        .oneshot(json_request(
            Method::PUT,
            &format!("/api/projects/{id}"),
            host,
            r#"{"name":"Renamed","archived":false,"color":"coral"}"#,
        ))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn project_responses_expose_only_valid_imported_colors() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let connection = db.connect().unwrap();
    for (name, source_data) in [
        ("Blue", r##"{"color":"#0b83d9"}"##),
        ("Red", r##"{"color":"#D9362F"}"##),
        ("Invalid", r##"{"color":"#D9362F; color: blue"}"##),
        ("Unknown", "not JSON"),
    ] {
        connection
            .execute(
                "INSERT INTO projects(name, source_data) VALUES (?1, ?2)",
                [name, source_data],
            )
            .unwrap();
    }

    let host = "127.0.0.1:54883";
    let app = router(db, "chron/test".into(), host.into());
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let projects: Vec<serde_json::Value> = serde_json::from_slice(&body).unwrap();
    assert_eq!(projects[0]["source_color"], "#0b83d9");
    assert_eq!(projects[2]["source_color"], "#D9362F");
    assert!(projects[1].get("source_color").is_none());
    assert!(projects[3].get("source_color").is_none());

    let path = format!("/api/projects/{}", projects[0]["id"]);
    for (body, color) in [
        (
            r#"{"name":"Blue","archived":false,"color":"plum"}"#,
            serde_json::json!("plum"),
        ),
        (
            r#"{"name":"Blue","archived":false,"color":null}"#,
            serde_json::Value::Null,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(json_request(Method::PUT, &path, host, body))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let project: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(project["color"], color);
        assert_eq!(project["source_color"], "#0b83d9");
    }
}

#[tokio::test]
async fn calendar_totals_endpoint_returns_daily_project_filtered_totals() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let project = db
        .create_project("Project".into(), Some(ProjectColor::Plum))
        .unwrap();
    let day = 86_400_000_i64;
    db.create_entry(EntryInput {
        description: "cross midnight".into(),
        project_id: Some(project.id),
        task_id: None,
        started_at: Some(day - 1_000),
        ended_at: Some(day + 2_000),
        planned_start: None,
        planned_end: None,
        billable: false,
    })
    .unwrap();
    let host = "127.0.0.1:54878";
    let app = router(db, "chron/test".into(), host.into());
    let response = app
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/calendar-totals?boundaries=0,{day},{}&project_id={}",
                    day * 2,
                    project.id
                ))
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let totals: Vec<i64> = serde_json::from_slice(&body).unwrap();
    assert_eq!(totals, [1_000, 2_000]);
}

#[tokio::test]
async fn html_report_is_escaped_clipped_sorted_and_keeps_json_api() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let long = db.create_project("R&D <alpha>".into(), None).unwrap();
    let first_tie = db.create_project("Zebra".into(), None).unwrap();
    let second_tie = db.create_project("Amber".into(), None).unwrap();
    let add_entry = |project_id, started_at, ended_at| EntryInput {
        description: String::new(),
        project_id: Some(project_id),
        task_id: None,
        started_at: Some(started_at),
        ended_at: Some(ended_at),
        planned_start: None,
        planned_end: None,
        billable: false,
    };
    db.create_entry(add_entry(long.id, 0, 181_000)).unwrap();
    db.create_entry(add_entry(first_tie.id, 0, 61_000)).unwrap();
    db.create_entry(add_entry(second_tie.id, 61_000, 121_000))
        .unwrap();

    let host = "127.0.0.1:54879";
    let app = router(db, "chron/test".into(), host.into());
    let request = |uri: &str| {
        Request::builder()
            .uri(uri)
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    };

    let response = app
        .clone()
        .oneshot(request("/reports/results?start=1000&end=301000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/html; charset=utf-8"
    );
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains("id=\"report-total\">00:05</strong>"));
    assert!(html.contains("id=\"report-range\" data-start=\"1000\" data-end=\"301000\""));
    assert!(html.contains("R&#38;D &#60;alpha&#62;</td><td>00:03</td><td>60%</td>"));
    assert!(!html.contains("R&D <alpha>"));
    let amber = html.find("Amber</td>").unwrap();
    let zebra = html.find("Zebra</td>").unwrap();
    assert!(amber < zebra);
    assert!(html.contains("Amber</td><td>00:01</td><td>20%</td>"));

    let response = app
        .clone()
        .oneshot(request("/api/report?start=1000&end=301000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let report: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["total_ms"], 300_000);
    assert_eq!(report["projects"][1]["project_name"], "R&D <alpha>");

    for path in ["/report.html", "/pomodoros.html"] {
        let response = app.clone().oneshot(request(path)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn html_report_handles_empty_and_invalid_ranges() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let host = "127.0.0.1:54880";
    let app = router(db, "chron/test".into(), host.into());
    let request = |uri: &str| {
        Request::builder()
            .uri(uri)
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    };

    let response = app
        .clone()
        .oneshot(request("/reports/results?start=1000&end=301000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains("id=\"report-total\">00:00</strong>"));
    assert!(html.contains("No tracked time in this date range."));

    let response = app
        .oneshot(request("/reports/results?start=301000&end=1000"))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn pomodoros_split_at_local_boundaries_and_only_count_completed_focus_time() {
    let directory = tempfile::tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    let focus = db.create_project("Focus".into(), None).unwrap();
    let midnight = 23 * 3_600_000_i64;
    let end = midnight + 24 * 3_600_000;
    for (project_id, started_at, ended_at) in [
        (Some(focus.id), midnight - 1_199_999, midnight + 300_001),
        (Some(focus.id), midnight + 301_000, midnight + 302_000),
        (None, midnight + 400_000, midnight + 2_200_000),
    ] {
        db.create_entry(EntryInput {
            description: String::new(),
            project_id,
            task_id: None,
            started_at: Some(started_at),
            ended_at: Some(ended_at),
            planned_start: None,
            planned_end: None,
            billable: false,
        })
        .unwrap();
    }
    db.connect()
        .unwrap()
        .execute(
            "INSERT INTO entries (project_id, started_at, planned_start, planned_end)
             VALUES (?1, 1000, NULL, NULL), (?1, NULL, 2000, 3600000)",
            [focus.id],
        )
        .unwrap();

    let host = "127.0.0.1:54882";
    let app = router(db, "chron/test".into(), host.into());
    let request = |boundaries: &str, options: &str| {
        Request::builder()
            .uri(format!(
                "/reports/results?start=0&end={end}&boundaries={boundaries}{options}"
            ))
            .header(header::HOST, host)
            .body(Body::empty())
            .unwrap()
    };
    let boundaries = format!("0,{midnight},{end}");
    let project = format!("&project_id={}", focus.id);
    for (options, completed, first_day, last_day, final_carry) in [
        (
            project.clone(),
            1,
            "00:19:59</td><td>0</td><td>00:19:59",
            "00:05:01</td><td>1</td><td>00:00:00",
            "00:00:00",
        ),
        (
            format!("{project}&session_minutes=10&daily_reset=true"),
            1,
            "00:19:59</td><td>1</td><td>00:09:59",
            "00:05:01</td><td>0</td><td>00:05:01",
            "00:05:01",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(request(&boundaries, &options))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(html.contains(&format!("id=\"pomodoro-count\">{completed}</strong>")));
        assert!(html.contains(first_day));
        assert!(html.contains(last_day));
        assert!(html.contains(&format!(
            "Total</th><td>00:25:00</td><td>{completed}</td><td>{final_carry}</td>"
        )));
    }

    for (boundaries, options) in [
        (format!("0,{end},{end}"), project.clone()),
        (format!("1,{end}"), project.clone()),
        (boundaries.clone(), "&session_minutes=0".into()),
        (boundaries, "&project_id=0".into()),
    ] {
        let response = app
            .clone()
            .oneshot(request(&boundaries, &options))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}

#[tokio::test]
async fn html_report_falls_back_for_legacy_empty_project_names() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let db = Db::new(path.clone()).unwrap();
    let project = db.create_project("Legacy".into(), None).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute("UPDATE projects SET name = '' WHERE id = ?1", [project.id])
        .unwrap();
    db.create_entry(EntryInput {
        description: String::new(),
        project_id: Some(project.id),
        task_id: None,
        started_at: Some(1_000),
        ended_at: Some(61_000),
        planned_start: None,
        planned_end: None,
        billable: false,
    })
    .unwrap();

    let host = "127.0.0.1:54881";
    let app = router(db, "chron/test".into(), host.into());
    let response = app
        .oneshot(
            Request::builder()
                .uri("/reports/results?start=0&end=86400000")
                .header(header::HOST, host)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let html = String::from_utf8(body.to_vec()).unwrap();
    assert!(html.contains("<td>No project</td><td>00:01</td><td>100%</td>"));
}

#[tokio::test]
async fn telegram_settings_validate_origin_and_schedule_before_enabling() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::new(dir.path().join("chron.sqlite")).unwrap();
    let host = "127.0.0.1:54876";
    let app = router(db, "chron/test".into(), host.into());
    let body = r#"{"enabled":true,"weekday":6,"time":"09:00","timezone":"Asia/Almaty"}"#;
    let mut cross_origin = json_request(Method::PUT, "/api/telegram", host, body);
    cross_origin.headers_mut().insert(
        header::ORIGIN,
        HeaderValue::from_static("https://remote.test"),
    );
    assert_eq!(
        app.clone().oneshot(cross_origin).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    for (method, endpoint, body, expected) in [
        (Method::PUT, "/api/telegram", body, StatusCode::BAD_REQUEST),
        (
            Method::PUT,
            "/api/telegram",
            r#"{"enabled":false,"weekday":2,"time":"18:00","timezone":"UTC"}"#,
            StatusCode::OK,
        ),
        (
            Method::POST,
            "/api/telegram/pair",
            r#"{"token":"not-a-token"}"#,
            StatusCode::BAD_REQUEST,
        ),
        (
            Method::POST,
            "/api/telegram/pair/confirm",
            r#"{"pair_id":"unknown"}"#,
            StatusCode::CONFLICT,
        ),
    ] {
        let response = app
            .clone()
            .oneshot(json_request(method, endpoint, host, body))
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
    let response = app
        .oneshot(json_request(Method::GET, "/api/telegram", host, ""))
        .await
        .unwrap();
    let view: serde_json::Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 4096).await.unwrap()).unwrap();
    assert_eq!(view["time"], "18:00");
    assert_eq!(view["enabled"], false);
    assert_eq!(view["chat"], serde_json::Value::Null);
}
