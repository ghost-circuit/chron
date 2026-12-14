use std::{
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use chrono::{NaiveTime, Utc};
use chrono_tz::Tz;
use rusqlite::{TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::db::{Db, DbError};

mod api;
mod schedule;
#[cfg(test)]
mod tests;

#[derive(Serialize)]
pub(crate) struct Settings {
    enabled: bool,
    weekday: u32,
    time: String,
    timezone: Option<String>,
    chat: Option<String>,
    next: Option<String>,
    last: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct Preferences {
    enabled: bool,
    weekday: u32,
    time: String,
    timezone: String,
}

pub(crate) fn settings(db: &Db) -> Result<Settings, DbError> {
    let mut settings = db.connect()?.query_row(
        "SELECT enabled, weekday, time, timezone, chat_name FROM telegram_settings WHERE id = 1",
        [],
        |row| {
            Ok(Settings {
                enabled: row.get(0)?,
                weekday: row.get(1)?,
                time: row.get(2)?,
                timezone: row.get(3)?,
                chat: row.get(4)?,
                next: None,
                last: None,
            })
        },
    )?;
    if settings.enabled {
        let (time, tz) = validate_schedule(
            settings.weekday,
            &settings.time,
            settings.timezone.as_deref().unwrap_or(""),
        )?;
        settings.next = Some(
            schedule::next(db, settings.weekday, time, tz, Utc::now()).map_err(DbError::Invalid)?,
        );
    }
    settings.last = schedule::last(db).map_err(DbError::Invalid)?;
    Ok(settings)
}

fn validate_schedule(weekday: u32, time: &str, timezone: &str) -> Result<(NaiveTime, Tz), DbError> {
    if !(1..=7).contains(&weekday) {
        return Err(DbError::Invalid(
            "Choose a weekday from Monday through Sunday".into(),
        ));
    }
    let time = NaiveTime::parse_from_str(time, "%H:%M")
        .ok()
        .filter(|t| t.format("%H:%M").to_string() == time)
        .ok_or_else(|| DbError::Invalid("Choose a valid 24-hour time (HH:MM)".into()))?;
    let timezone = timezone.parse::<Tz>().map_err(|_| {
        DbError::Invalid("Choose a valid IANA timezone, such as Asia/Almaty".into())
    })?;
    Ok((time, timezone))
}

pub(crate) fn save(db: &Db, prefs: Preferences) -> Result<(), DbError> {
    validate_schedule(prefs.weekday, &prefs.time, &prefs.timezone)?;
    let mut connection = db.connect()?;
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if prefs.enabled {
        let secret: Option<String> = tx.query_row(
            "SELECT secret_id FROM telegram_settings WHERE id = 1",
            [],
            |row| row.get(0),
        )?;
        let secret =
            secret.ok_or_else(|| DbError::Invalid("Connect your private chat first".into()))?;
        read_token(db, &secret).map_err(DbError::Invalid)?;
    }
    tx.execute(
        "UPDATE telegram_settings SET enabled=?1, weekday=?2, time=?3, timezone=?4,
             changed_at=?5, version=version+1 WHERE id=1 AND
             (enabled!=?1 OR weekday!=?2 OR time!=?3 OR timezone IS NOT ?4)",
        params![
            prefs.enabled,
            prefs.weekday,
            prefs.time,
            prefs.timezone,
            Utc::now().timestamp_millis()
        ],
    )?;
    Ok(tx.commit()?)
}

#[derive(Default)]
pub(crate) struct Pairing(Mutex<Option<Pending>>);

struct Pending {
    id: String,
    token: String,
    username: String,
    version: i64,
    expires: Instant,
    chat: Option<(i64, String)>,
}

#[derive(Serialize)]
pub(crate) struct Link {
    url: String,
    pair_id: String,
}

impl Pairing {
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Option<Pending>>, DbError> {
        self.0
            .lock()
            .map_err(|_| DbError::Conflict("Reconnect your bot to start pairing again".into()))
    }

    pub(crate) fn start(&self, db: &Db, token: String) -> Result<Link, DbError> {
        let token = token.trim();
        validate_token(token).map_err(DbError::Invalid)?;
        let (version, chat): (i64, Option<i64>) = db.connect()?.query_row(
            "SELECT version, chat_id FROM telegram_settings WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if chat.is_some() {
            return Err(DbError::Conflict(
                "Disconnect the current bot before pairing another".into(),
            ));
        }
        let username = api::Api::new()
            .and_then(|api| api.bot_username(token))
            .map_err(DbError::Invalid)?;
        let id = random_id()?;
        let url = format!("https://t.me/{username}?start={id}");
        *self.lock()? = Some(Pending {
            id: id.clone(),
            token: token.to_owned(),
            username,
            version,
            expires: Instant::now() + Duration::from_secs(600),
            chat: None,
        });
        Ok(Link { url, pair_id: id })
    }

    pub(crate) fn check(&self, pair_id: &str) -> Result<Option<String>, DbError> {
        let (token, username) = {
            let mut slot = self.lock()?;
            let pending = active(&mut slot, pair_id)?;
            if let Some((_, label)) = &pending.chat {
                return Ok(Some(label.clone()));
            }
            (pending.token.clone(), pending.username.clone())
        };
        let found = api::Api::new()
            .and_then(|api| api.find_chat(&token, pair_id, &username))
            .map_err(DbError::Invalid)?;
        let mut slot = self.lock()?;
        let pending = active(&mut slot, pair_id)?;
        if let Some(chat) = found {
            pending.chat.get_or_insert(chat);
        }
        Ok(pending.chat.as_ref().map(|(_, label)| label.clone()))
    }

    pub(crate) fn confirm(&self, db: &Db, pair_id: &str) -> Result<(), DbError> {
        let mut slot = self.lock()?;
        let pending = active(&mut slot, pair_id)?;
        let (chat_id, chat_name) = pending.chat.as_ref().ok_or_else(|| {
            DbError::Invalid("Open the bot link and check the private chat first".into())
        })?;
        let mut connection = db.connect()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // The credential ID is independent of the nonce exposed in the Telegram link.
        let secret = random_id()?;
        if tx.execute(
            "UPDATE telegram_settings SET chat_id=?1, chat_name=?2, secret_id=?3, enabled=0,
                 version=version+1, changed_at=?4 WHERE id=1 AND version=?5 AND chat_id IS NULL",
            params![
                chat_id,
                chat_name,
                secret,
                Utc::now().timestamp_millis(),
                pending.version
            ],
        )? != 1
        {
            return Err(DbError::Conflict(
                "Settings changed during pairing. Start a new link.".into(),
            ));
        }
        let path = token_path(db, &secret).map_err(DbError::Invalid)?;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("database parent"))?;
        file.write_all(pending.token.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist_noclobber(&path).map_err(|err| err.error)?;
        if let Err(err) = tx.commit() {
            fs::remove_file(path)?;
            return Err(err.into());
        }
        *slot = None;
        Ok(())
    }

    pub(crate) fn disconnect(&self, db: &Db) -> Result<(), DbError> {
        let mut slot = self.lock()?;
        let mut connection = db.connect()?;
        let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let secret: Option<String> = tx.query_row(
            "SELECT secret_id FROM telegram_settings WHERE id=1",
            [],
            |row| row.get(0),
        )?;
        if let Some(secret) = secret {
            let path = token_path(db, &secret).map_err(DbError::Invalid)?;
            match fs::remove_file(path) {
                Ok(()) => (),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => (),
                Err(err) => return Err(err.into()),
            }
        }
        tx.execute(
            "UPDATE telegram_settings SET enabled=0, chat_id=NULL, chat_name=NULL, secret_id=NULL,
                changed_at=?1, version=version+1 WHERE id=1",
            [Utc::now().timestamp_millis()],
        )?;
        tx.commit()?;
        *slot = None;
        Ok(())
    }
}

fn active<'a>(slot: &'a mut Option<Pending>, id: &str) -> Result<&'a mut Pending, DbError> {
    if slot.as_ref().is_some_and(|p| p.expires <= Instant::now()) {
        *slot = None;
    }
    slot.as_mut().filter(|p| p.id == id).ok_or_else(|| {
        DbError::Conflict("The pairing link expired or was replaced. Start a new link.".into())
    })
}

fn validate_token(token: &str) -> Result<(), String> {
    let valid = token.split_once(':').is_some_and(|(bot, key)| {
        !bot.is_empty()
            && bot.bytes().all(|b| b.is_ascii_digit())
            && !key.is_empty()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    if token.len() > 256 || !valid {
        return Err("Enter the bot token from BotFather".into());
    }
    Ok(())
}

fn random_id() -> Result<String, DbError> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn token_path(db: &Db, id: &str) -> Result<PathBuf, String> {
    if id.len() != 32 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid Telegram credential reference. Reconnect your bot.".into());
    }
    let mut path = db.path().as_os_str().to_owned();
    path.push(format!(".telegram-{id}"));
    Ok(path.into())
}

fn read_token(db: &Db, secret: &str) -> Result<String, String> {
    let path = token_path(db, secret)?;
    let invalid = || {
        "The private Telegram token file is missing or unreadable. Reconnect your bot.".to_owned()
    };
    let meta = fs::symlink_metadata(&path).map_err(|_| invalid())?;
    if !meta.is_file() || meta.permissions().mode() & 0o077 != 0 {
        return Err(invalid());
    }
    let mut token = String::new();
    File::open(path)
        .and_then(|f| f.take(257).read_to_string(&mut token))
        .map_err(|_| invalid())?;
    validate_token(&token).map_err(|_| invalid())?;
    Ok(token)
}

pub(crate) async fn run_scheduler(db: Db) {
    loop {
        let db = db.clone();
        let result =
            tokio::task::spawn_blocking(move || schedule::tick(&db, Utc::now(), api::Api::new))
                .await;
        match result {
            Ok(Ok(())) => (),
            Ok(Err(message)) => eprintln!("Telegram scheduler: {message}"),
            Err(_) => eprintln!("Telegram scheduler task interrupted"),
        }
        tokio::time::sleep(Duration::from_secs(30)).await;
    }
}
