use chrono::TimeZone;
use serde_json::{Value, json};
use std::net::{TcpListener, TcpStream};

use super::api::Api;
use super::*;

fn prefs(enabled: bool) -> Preferences {
    Preferences {
        enabled,
        weekday: 6,
        time: "09:00".into(),
        timezone: "Asia/Almaty".into(),
    }
}

fn matched(chat: &str, version: i64) -> Pairing {
    Pairing(Mutex::new(Some(Pending {
        id: "pair-id".into(),
        token: "123:private_token".into(),
        username: "chron_bot".into(),
        version,
        expires: Instant::now() + Duration::from_secs(30),
        chat: Some((123, chat.into())),
    })))
}

#[test]
fn confirmation_requires_current_private_chat_and_single_use_link() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::new(dir.path().join("chron.sqlite")).unwrap();
    let pairing = matched("Alice · 123", 0);
    assert!(pairing.confirm(&db, "other-link").is_err());
    let mut slot = pairing.lock().unwrap();
    slot.as_mut().unwrap().chat = None;
    drop(slot);
    assert!(pairing.confirm(&db, "pair-id").is_err());
    let pairing = matched("Alice · 123", 0);
    pairing.lock().unwrap().as_mut().unwrap().expires = Instant::now();
    assert!(pairing.confirm(&db, "pair-id").is_err());
    assert!(pairing.lock().unwrap().is_none());

    let first = matched("Alice · 123", 0);
    let stale = matched("Bob · 456", 0);
    first.confirm(&db, "pair-id").unwrap();
    assert!(stale.confirm(&db, "pair-id").is_err());
    assert!(first.confirm(&db, "pair-id").is_err());
    let settings = settings(&db).unwrap();
    assert!(!settings.enabled);
    assert_eq!(settings.chat.as_deref(), Some("Alice · 123"));
}

#[test]
fn credentials_stay_private_and_are_bound_to_this_database() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::new(dir.path().join("chron.sqlite")).unwrap();
    let pairing = matched("Alice · 123", 0);
    pairing.confirm(&db, "pair-id").unwrap();
    let secret: String = db
        .connect()
        .unwrap()
        .query_row("SELECT secret_id FROM telegram_settings", [], |row| {
            row.get(0)
        })
        .unwrap();
    let path = token_path(&db, &secret).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(token_path(&db, "../another/file").is_err());
    assert_eq!(read_token(&db, &secret).unwrap(), "123:private_token");
    save(&db, prefs(true)).unwrap();
    let saved = settings(&db).unwrap();
    assert!(saved.next.is_some());
    let json = serde_json::to_string(&saved).unwrap();
    assert!(!json.contains("private_token"));
    assert!(!json.contains(&secret));
    save(&db, prefs(true)).unwrap();
    let version: i64 = db
        .connect()
        .unwrap()
        .query_row("SELECT version FROM telegram_settings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(version, 2);

    let backup = dir.path().join("backup.sqlite");
    db.backup(&backup).unwrap();
    assert!(
        !fs::read(&backup)
            .unwrap()
            .windows(17)
            .any(|s| s == b"123:private_token")
    );
    let copy = Db::new(backup).unwrap();
    assert!(read_token(&copy, &secret).is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_token(&db, &secret).is_err());
    pairing.disconnect(&db).unwrap();
    assert!(!path.exists());
    assert!(!settings(&db).unwrap().enabled);
    assert!(settings(&db).unwrap().chat.is_none());
}

#[test]
fn schedule_and_credentials_are_validated_before_changes() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::new(dir.path().join("chron.sqlite")).unwrap();
    assert!(save(&db, prefs(true)).is_err());
    assert!(
        save(
            &db,
            Preferences {
                weekday: 0,
                ..prefs(false)
            }
        )
        .is_err()
    );
    assert!(
        save(
            &db,
            Preferences {
                time: "24:00".into(),
                ..prefs(false)
            }
        )
        .is_err()
    );
    assert!(
        save(
            &db,
            Preferences {
                timezone: "invalid".into(),
                ..prefs(false)
            }
        )
        .is_err()
    );
    for token in ["", "invalid:token", "123:a/b", "123:a?b", "123:", ":foo"] {
        assert!(validate_token(token).is_err());
    }
    assert!(validate_token("123:AbC1-2_3").is_ok());
    save(&db, prefs(false)).unwrap();
    let settings = settings(&db).unwrap();
    assert_eq!(settings.timezone.as_deref(), Some("Asia/Almaty"));
}

pub(super) fn mock_api(responses: Vec<String>) -> (Api, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let handle = std::thread::spawn(move || {
        let mut requests = Vec::new();
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_request(&mut stream);
            requests.push(request);
            write!(stream, "{response}").unwrap();
        }
        requests
    });
    (
        Api::with_base(&format!("http://{address}")).unwrap(),
        handle,
    )
}

pub(super) fn json_response(body: Value) -> String {
    let body = body.to_string();
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn read_request(stream: &mut TcpStream) -> String {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    let header_end = loop {
        let count = stream.read(&mut buffer).unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = String::from_utf8_lossy(&bytes[..header_end]);
    let length = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .and_then(|value| value.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while bytes.len() < header_end + length {
        let count = stream.read(&mut buffer).unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&buffer[..count]);
    }
    String::from_utf8_lossy(&bytes[..header_end + length]).into_owned()
}

#[test]
fn sends_clipped_workweek_totals_once_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chron.sqlite");
    let db = Db::new(path.clone()).unwrap();
    matched("Alice · 123", 0).confirm(&db, "pair-id").unwrap();
    save(&db, prefs(true)).unwrap();
    db.connect()
        .unwrap()
        .execute("UPDATE telegram_settings SET changed_at=0", [])
        .unwrap();
    let project = db.create_project("Research".into(), None).unwrap();
    // In Almaty local midnight is 19:00 UTC on the preceding date.
    let boundary = Utc
        .with_ymd_and_hms(2026, 12, 11, 19, 0, 0)
        .unwrap()
        .timestamp_millis();
    for (before, after, project_id) in [
        (90, Some(10), Some(project.id)), // 90 Friday minutes
        (60, Some(-30), None),            // 30 overlapping, unassigned minutes
        (-5, Some(30), None),             // Saturday
        (15, None, None),                 // still running
    ] {
        db.connect().unwrap().execute(
            "INSERT INTO entries(description, started_at, ended_at, project_id) VALUES('private notes', ?1, ?2, ?3)",
            params![boundary-before*60_000, after.map(|m:i64| boundary+m*60_000), project_id],
        ).unwrap();
    }
    let now = Utc.with_ymd_and_hms(2026, 12, 12, 4, 0, 0).unwrap();
    let (api, server) = mock_api(vec![json_response(json!({
        "ok":true,"result":{"message_id":12,"chat":{"id":123,"type":"private"}}
    }))]);
    schedule::tick(&db, now, || Ok(api)).unwrap();
    assert!(
        schedule::last(&db)
            .unwrap()
            .unwrap()
            .to_lowercase()
            .contains("sent")
    );
    let request = server.join().unwrap().pop().unwrap();
    let (_, body) = request.split_once("\r\n\r\n").unwrap();
    let message: Value = serde_json::from_str(body).unwrap();
    let text = message["text"].as_str().unwrap();
    assert!(text.contains("2026-12-07–2026-12-11"));
    assert!(text.contains("Total tracked: 2h 00m"));
    assert!(text.contains("Research — 1h 30m"));
    assert!(text.contains("No project — 0h 30m"));
    assert!(!text.contains("private notes"));
    let restarted = Db::new(path).unwrap();
    schedule::tick(&restarted, now, || panic!("duplicate send")).unwrap();
}

#[test]
fn retry_deadline_starts_after_telegram_replies() {
    let dir = tempfile::tempdir().unwrap();
    let db = Db::new(dir.path().join("chron.sqlite")).unwrap();
    matched("Alice · 123", 0).confirm(&db, "pair-id").unwrap();
    save(&db, prefs(true)).unwrap();
    db.connect()
        .unwrap()
        .execute("UPDATE telegram_settings SET changed_at=0", [])
        .unwrap();

    // Advance the clock between this historical tick and the actual mock response without sleeping.
    let tick_start = Utc.with_ymd_and_hms(2000, 1, 8, 9, 0, 0).unwrap();
    let friday = (tick_start - chrono::Duration::days(1)).timestamp_millis();
    db.connect()
        .unwrap()
        .execute(
            "INSERT INTO entries(started_at, ended_at) VALUES(?1, ?2)",
            params![friday, friday + 60_000],
        )
        .unwrap();
    let response =
        json_response(json!({"ok":false,"error_code":429,"parameters":{"retry_after":100}}))
            .replacen("200 OK", "429 Too Many Requests", 1);
    let (api, server) = mock_api(vec![response]);
    let earliest = Utc::now().timestamp_millis() + 100_000;
    schedule::tick(&db, tick_start, || Ok(api)).unwrap();
    let latest = Utc::now().timestamp_millis() + 100_000;
    let retry_at: i64 = db
        .connect()
        .unwrap()
        .query_row(
            "SELECT next_attempt_at FROM telegram_deliveries WHERE status='retry'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert!((earliest..=latest).contains(&retry_at));
    assert_eq!(server.join().unwrap().len(), 1);
}
