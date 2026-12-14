use chrono::{
    DateTime, Datelike, Duration, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc,
};
use chrono_tz::Tz;
use rusqlite::{OptionalExtension, params};

use crate::db::Db;

use super::{api::Api, api::SendError};

const SENDING_LEASE_MS: i64 = 5 * 60 * 1_000;
const RETRY_BASE_SECONDS: u64 = 30;
const RETRY_MAX_SECONDS: u64 = 60 * 60;

struct Settings {
    weekday: u32,
    time: NaiveTime,
    timezone: Tz,
    chat_id: i64,
    secret_id: String,
    changed_at: i64,
    version: i64,
}

pub(super) fn next(
    db: &Db,
    weekday: u32,
    time: NaiveTime,
    timezone: Tz,
    now: DateTime<Utc>,
) -> Result<String, String> {
    if !(1..=7).contains(&weekday) {
        return Err("Delivery weekday must be between 1 and 7".into());
    }
    let connection = db.connect().map_err(|error| error.to_string())?;
    let mut after = now;
    let (scheduled_at, start, end) = loop {
        let (date, at) = upcoming_occurrence(weekday, time, timezone, after)
            .ok_or_else(|| "Could not calculate the next Telegram delivery".to_owned())?;
        let (start, end) = workweek(date);
        let already_handled = connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM telegram_deliveries WHERE workweek_start=?1)",
                [start.to_string()],
                |row| row.get::<_, bool>(0),
            )
            .map_err(|e| e.to_string())?;
        if !already_handled {
            break (at, start, end);
        }
        after = at;
    };
    Ok(format!(
        "{} {} · {}–{}",
        scheduled_at
            .with_timezone(&timezone)
            .format("%a %d %b %Y, %H:%M"),
        timezone,
        start.format("%-d %b"),
        end.format("%-d %b %Y"),
    ))
}

pub(super) fn tick(
    db: &Db,
    now: DateTime<Utc>,
    api_factory: impl FnOnce() -> Result<Api, String>,
) -> Result<(), String> {
    let Some(settings) = read_settings(db)? else {
        return Ok(());
    };

    let Some(scheduled_date) =
        due_occurrence(settings.weekday, settings.time, settings.timezone, now)
    else {
        return Ok(());
    };
    let Some(scheduled_at) = local_occurrence(scheduled_date, settings.time, settings.timezone)
    else {
        return Ok(());
    };
    if scheduled_at.timestamp_millis() <= settings.changed_at {
        return Ok(());
    }

    let (week_start, week_end) = workweek(scheduled_date);
    let key = week_start.format("%F").to_string();
    if !eligible(db, &key, settings.version, now.timestamp_millis())? {
        return Ok(());
    };

    let (start_ms, end_ms) = report_boundaries(week_start, week_end, settings.timezone)?;
    let report = db
        .report(start_ms, end_ms)
        .map_err(|error| error.to_string())?;
    let Some(attempt) = claim(db, &key, settings.version, now.timestamp_millis())? else {
        return Ok(());
    };
    if report.total_ms == 0 {
        finish(
            db,
            &key,
            settings.version,
            "skipped",
            None,
            Some("No completed tracked time in this workweek"),
        )?;
        return Ok(());
    }

    let token = match super::read_token(db, &settings.secret_id) {
        Ok(token) => token,
        Err(_) => {
            finish(
                db,
                &key,
                settings.version,
                "rejected",
                None,
                Some(
                    "The private Telegram token file is missing or unreadable. Reconnect your bot.",
                ),
            )?;
            return Err("Telegram bot token could not be read".into());
        }
    };
    let api = match api_factory() {
        Ok(api) => api,
        Err(_) => {
            finish(
                db,
                &key,
                settings.version,
                "rejected",
                None,
                Some("Could not initialize the Telegram connection"),
            )?;
            return Err("Could not initialize the Telegram connection".into());
        }
    };
    match api.send_report(&token, settings.chat_id, week_start, week_end, report) {
        Ok(()) => finish(db, &key, settings.version, "sent", None, None),
        Err(SendError::Retry { after_seconds }) => {
            let delay = retry_delay(after_seconds, attempt);
            let retry_at = Utc::now()
                .timestamp_millis()
                .saturating_add(delay.saturating_mul(1_000));
            finish(db, &key, settings.version, "retry", Some(retry_at), None)
        }
        Err(SendError::Rejected(reason)) => {
            let reason = reason.chars().take(240).collect::<String>();
            finish(db, &key, settings.version, "rejected", None, Some(&reason))
        }
        Err(SendError::Unconfirmed) => finish(db, &key, settings.version, "uncertain", None, None),
    }
}

pub(super) fn last(db: &Db) -> Result<Option<String>, String> {
    let connection = db.connect().map_err(|error| error.to_string())?;
    let delivery = connection
        .query_row(
            "SELECT workweek_start, status, detail, updated_at,
                    config_version = (SELECT version FROM telegram_settings WHERE id=1)
             FROM telegram_deliveries ORDER BY updated_at DESC, workweek_start DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, bool>(4)?,
                ))
            },
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let Some((week_start, status, detail, updated_at, current_config)) = delivery else {
        return Ok(None);
    };
    let start = NaiveDate::parse_from_str(&week_start, "%F")
        .map_err(|error| format!("Invalid saved Telegram delivery date: {error}"))?;
    let end = start + Duration::days(4);
    let result = detail.unwrap_or_else(|| {
        match status.as_str() {
            "sent" => "Sent recap",
            "skipped" => "Skipped empty recap",
            "retry" if !current_config => "Settings changed before retry",
            "retry" => "Waiting to retry",
            "sending"
                if updated_at.saturating_add(SENDING_LEASE_MS) <= Utc::now().timestamp_millis() =>
            {
                "Delivery unconfirmed. Check the chat"
            }
            "sending" => "Sending recap",
            "uncertain" => "Delivery unconfirmed. Check the chat",
            "rejected" => "Telegram rejected the recap",
            _ => "Telegram delivery status unavailable",
        }
        .to_owned()
    });
    Ok(Some(format!(
        "{result} for {}–{}",
        start.format("%-d %b"),
        end.format("%-d %b %Y")
    )))
}

fn read_settings(db: &Db) -> Result<Option<Settings>, String> {
    let connection = db.connect().map_err(|error| error.to_string())?;
    let row = connection
        .query_row(
            "SELECT weekday, time, timezone, chat_id, secret_id, changed_at, version
         FROM telegram_settings WHERE id=1 AND enabled=1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((weekday, time, timezone, chat_id, secret_id, changed_at, version)) = row else {
        return Ok(None);
    };
    let (time, timezone) =
        super::validate_schedule(weekday, &time, &timezone).map_err(|e| e.to_string())?;
    Ok(Some(Settings {
        weekday,
        time,
        timezone,
        chat_id,
        secret_id,
        changed_at,
        version,
    }))
}

// Skip report calculation on idle ticks. The atomic claim rechecks these conditions before delivery.
fn eligible(db: &Db, key: &str, version: i64, now: i64) -> Result<bool, String> {
    db.connect()
        .map_err(|e| e.to_string())?
        .query_row(
            "SELECT status='retry' AND config_version=?2 AND next_attempt_at<=?3
         FROM telegram_deliveries WHERE workweek_start=?1",
            params![key, version, now],
            |row| row.get(0),
        )
        .optional()
        .map(|value| value.unwrap_or(true))
        .map_err(|e| e.to_string())
}

fn claim(db: &Db, key: &str, version: i64, now: i64) -> Result<Option<i64>, String> {
    db.connect()
        .map_err(|e| e.to_string())?
        .query_row(
            include_str!("claim.sql"),
            params![key, version, now],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())
}

fn finish(
    db: &Db,
    key: &str,
    version: i64,
    status: &str,
    retry_at: Option<i64>,
    detail: Option<&str>,
) -> Result<(), String> {
    let connection = db.connect().map_err(|error| error.to_string())?;
    connection
        .execute(
            "UPDATE telegram_deliveries SET status = ?3, next_attempt_at = ?4,
             updated_at = ?5, detail = ?6 WHERE workweek_start = ?1 AND config_version = ?2
             AND status = 'sending'",
            params![
                key,
                version,
                status,
                retry_at,
                Utc::now().timestamp_millis(),
                detail
            ],
        )
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn retry_delay(after_seconds: u64, attempts: i64) -> i64 {
    let exponential = RETRY_BASE_SECONDS
        .saturating_mul(
            1_u64
                .checked_shl(attempts.saturating_sub(1).min(16) as u32)
                .unwrap_or(u64::MAX),
        )
        .min(RETRY_MAX_SECONDS);
    i64::try_from(after_seconds)
        .unwrap_or(i64::MAX / 1_000)
        .max(exponential as i64)
}

fn due_occurrence(
    weekday: u32,
    time: NaiveTime,
    timezone: Tz,
    now: DateTime<Utc>,
) -> Option<NaiveDate> {
    let today = now.with_timezone(&timezone).date_naive();
    (0..=7).find_map(|days_ago| {
        let date = today.checked_sub_signed(Duration::days(days_ago))?;
        if date.weekday().number_from_monday() != weekday {
            return None;
        }
        let occurrence = local_occurrence(date, time, timezone)?;
        (occurrence <= now).then_some(date)
    })
}

fn upcoming_occurrence(
    weekday: u32,
    time: NaiveTime,
    timezone: Tz,
    now: DateTime<Utc>,
) -> Option<(NaiveDate, DateTime<Utc>)> {
    let today = now.with_timezone(&timezone).date_naive();
    (0..=7).find_map(|days_ahead| {
        let date = today.checked_add_signed(Duration::days(days_ahead))?;
        if date.weekday().number_from_monday() != weekday {
            return None;
        }
        let occurrence = local_occurrence(date, time, timezone)?;
        (occurrence > now).then_some((date, occurrence))
    })
}

fn local_occurrence(date: NaiveDate, time: NaiveTime, timezone: Tz) -> Option<DateTime<Utc>> {
    resolve_local(date.and_time(time), timezone).map(|value| value.with_timezone(&Utc))
}

fn resolve_local(mut local: NaiveDateTime, timezone: Tz) -> Option<DateTime<Tz>> {
    for _ in 0..=26 * 60 {
        match timezone.from_local_datetime(&local) {
            LocalResult::Single(value) => return Some(value),
            LocalResult::Ambiguous(first, second) => {
                return Some(if first <= second { first } else { second });
            }
            LocalResult::None => local = local.checked_add_signed(Duration::minutes(1))?,
        }
    }
    None
}

fn workweek(scheduled_date: NaiveDate) -> (NaiveDate, NaiveDate) {
    let monday = scheduled_date
        .checked_sub_signed(Duration::days(i64::from(
            scheduled_date.weekday().num_days_from_monday(),
        )))
        .expect("weekday subtraction is within range");
    let monday = if scheduled_date.weekday().number_from_monday() <= 5 {
        monday
            .checked_sub_signed(Duration::days(7))
            .expect("previous workweek is within range")
    } else {
        monday
    };
    (monday, monday + Duration::days(4))
}

fn report_boundaries(start: NaiveDate, end: NaiveDate, timezone: Tz) -> Result<(i64, i64), String> {
    let start = resolve_local(start.and_time(NaiveTime::MIN), timezone)
        .ok_or_else(|| "Could not resolve the start of the reporting week".to_owned())?;
    let end_date = end
        .checked_add_signed(Duration::days(1))
        .ok_or_else(|| "Reporting date is out of range".to_owned())?;
    let end = resolve_local(end_date.and_time(NaiveTime::MIN), timezone)
        .ok_or_else(|| "Could not resolve the end of the reporting week".to_owned())?;
    Ok((start.timestamp_millis(), end.timestamp_millis()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use chrono_tz::{Europe::London, Tz};

    #[test]
    fn next_weekly_schedule_uses_local_time_and_completed_weekdays() {
        let (_dir, db) = enabled_database();
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 5, 0, 0).unwrap();
        assert_eq!(
            next(
                &db,
                6,
                NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
                "Asia/Almaty".parse().unwrap(),
                now
            )
            .unwrap(),
            "Sat 19 Dec 2026, 09:00 Asia/Almaty · 14 Dec–18 Dec 2026"
        );
    }

    #[test]
    fn workweek_uses_the_most_recent_completed_monday_to_friday() {
        let saturday = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let friday = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        assert_eq!(
            workweek(saturday),
            (
                NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 11).unwrap()
            )
        );
        assert_eq!(
            workweek(friday),
            (
                NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 4).unwrap()
            )
        );
    }

    #[test]
    fn nonexistent_local_send_time_moves_to_first_valid_minute() {
        let date = NaiveDate::from_ymd_opt(2026, 3, 29).unwrap();
        let time = NaiveTime::from_hms_opt(1, 30, 0).unwrap();
        let actual = local_occurrence(date, time, London).unwrap();
        assert_eq!(actual, Utc.with_ymd_and_hms(2026, 3, 29, 1, 0, 0).unwrap());
    }

    #[test]
    fn report_boundaries_follow_timezone_day_length() {
        let start = NaiveDate::from_ymd_opt(2026, 3, 23).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 3, 27).unwrap();
        let (start, end) = report_boundaries(start, end, London).unwrap();
        assert_eq!(end - start, 5 * 24 * 60 * 60 * 1_000);

        let start = NaiveDate::from_ymd_opt(2026, 3, 30).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 4, 3).unwrap();
        let (start, end) = report_boundaries(start, end, London).unwrap();
        assert_eq!(end - start, 5 * 24 * 60 * 60 * 1_000);
    }

    #[test]
    fn retries_respect_server_delay_and_are_bounded() {
        assert_eq!(retry_delay(120, 1), 120);
        assert_eq!(retry_delay(7_200, 1), 7_200);
        assert_eq!(retry_delay(0, 3), 120);
        assert_eq!(retry_delay(u64::MAX, 1), i64::MAX / 1_000);
    }

    #[test]
    fn missed_weeks_catch_up_to_only_the_latest_due_workweek() {
        let now = Utc.with_ymd_and_hms(2026, 12, 19, 5, 0, 0).unwrap();
        let due = due_occurrence(
            6,
            NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
            "Asia/Almaty".parse::<Tz>().unwrap(),
            now,
        )
        .unwrap();
        assert_eq!(due, NaiveDate::from_ymd_opt(2026, 12, 19).unwrap());
        assert_eq!(
            workweek(due).0,
            NaiveDate::from_ymd_opt(2026, 12, 14).unwrap()
        );
    }

    fn enabled_database() -> (tempfile::TempDir, Db) {
        let directory = tempfile::tempdir().unwrap();
        let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
        db.connect()
            .unwrap()
            .execute(
                "UPDATE telegram_settings SET enabled=1, weekday=6, time='09:00',
                 timezone='Asia/Almaty', chat_id=42, secret_id='test', changed_at=0, version=1
                 WHERE id=1",
                [],
            )
            .unwrap();
        (directory, db)
    }

    #[test]
    fn empty_due_workweek_is_skipped_once_without_constructing_client() {
        let (_directory, db) = enabled_database();
        let now = Utc.with_ymd_and_hms(2026, 12, 12, 5, 0, 0).unwrap();
        tick(&db, now, || {
            unreachable!("an empty report must not create a Telegram client")
        })
        .unwrap();
        tick(&db, now, || {
            unreachable!("an empty report must not create a Telegram client")
        })
        .unwrap();

        let connection = db.connect().unwrap();
        let (status, detail, deliveries): (String, String, i64) = connection
            .query_row(
                "SELECT status, detail, (SELECT count(*) FROM telegram_deliveries)
                 FROM telegram_deliveries WHERE workweek_start='2026-12-07'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(status, "skipped");
        assert_eq!(detail, "No completed tracked time in this workweek");
        assert_eq!(deliveries, 1);
    }

    #[test]
    fn concurrent_ticks_only_claim_a_week_once() {
        let (_directory, db) = enabled_database();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let handles = (0..2)
            .map(|_| {
                let db = db.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    claim(&db, "2026-12-07", 1, 1_797_060_000_000).unwrap()
                })
            })
            .collect::<Vec<_>>();
        let claims = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .filter(Option::is_some)
            .count();
        assert_eq!(claims, 1);
    }

    #[test]
    fn stale_send_becomes_terminal_uncertain_and_never_reclaims() {
        let (_directory, db) = enabled_database();
        let old = 1_000_i64;
        let now = old + SENDING_LEASE_MS + 1;
        db.connect()
            .unwrap()
            .execute(
                "INSERT INTO telegram_deliveries
                 (workweek_start, config_version, status, attempts, updated_at)
                 VALUES ('2026-12-07', 1, 'sending', 1, ?1)",
                [old],
            )
            .unwrap();

        assert!(!eligible(&db, "2026-12-07", 1, now).unwrap());
        assert!(last(&db).unwrap().unwrap().contains("unconfirmed"));
        assert_eq!(claim(&db, "2026-12-07", 1, now).unwrap(), None);
    }

    #[test]
    fn retry_after_is_not_shortened_and_changed_settings_cancel_retry() {
        let (_directory, db) = enabled_database();
        let now = 1_797_060_000_000_i64;
        db.connect()
            .unwrap()
            .execute(
                "INSERT INTO telegram_deliveries
                 (workweek_start, config_version, status, attempts, next_attempt_at, updated_at)
                 VALUES ('2026-12-07', 1, 'retry', 1, ?1, ?2)",
                params![now + 7_200_000, now],
            )
            .unwrap();
        assert!(!eligible(&db, "2026-12-07", 1, now).unwrap());
        assert_eq!(
            claim(&db, "2026-12-07", 1, now + 7_200_000).unwrap(),
            Some(2)
        );

        db.connect()
            .unwrap()
            .execute(
                "UPDATE telegram_deliveries SET status='retry', config_version=1,
                 next_attempt_at=?1 WHERE workweek_start='2026-12-07'",
                [now],
            )
            .unwrap();
        db.connect()
            .unwrap()
            .execute("UPDATE telegram_settings SET version=2 WHERE id=1", [])
            .unwrap();
        assert!(!eligible(&db, "2026-12-07", 2, now).unwrap());
        assert_eq!(claim(&db, "2026-12-07", 1, now).unwrap(), None);
        assert!(last(&db).unwrap().unwrap().contains("Settings changed"));
    }
}
