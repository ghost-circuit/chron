use std::{
    fs::{self, File},
    io::Read,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, TransactionBehavior, params};
use tempfile::NamedTempFile;

use super::{
    Db, DbError, DbKey, KeyStore, locks,
    schema::{open_connection, validate_database},
};

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

pub(super) fn database_salt(path: &Path) -> Result<Option<[u8; 16]>, DbError> {
    let mut file = File::open(path)?;
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    let mut header = [0; 16];
    file.read_exact(&mut header)?;
    Ok((&header != SQLITE_HEADER).then_some(header))
}

fn export_database(source: &Connection, destination: &Path, key: &DbKey) -> Result<(), DbError> {
    let cipher_key = key.sqlcipher_key(None);
    source.execute(
        "ATTACH DATABASE CAST(?1 AS TEXT) AS chron_export KEY ?2",
        params![destination.as_os_str().as_bytes(), cipher_key.as_str()],
    )?;
    source.query_row("SELECT sqlcipher_export('chron_export')", [], |_| Ok(()))?;
    let version: i64 = source.pragma_query_value(None, "user_version", |row| row.get(0))?;
    source.pragma_update(Some("chron_export"), "user_version", version)?;
    // Export inserts sequence rows after copying entries, which can duplicate the ID high-water mark.
    source.execute_batch(
        "DELETE FROM chron_export.sqlite_sequence;
         INSERT INTO chron_export.sqlite_sequence SELECT * FROM main.sqlite_sequence;
         DETACH DATABASE chron_export;",
    )?;
    Ok(())
}

impl Db {
    pub(crate) fn encrypt(
        path: &Path,
        store: &impl KeyStore,
        confirm: impl FnOnce(&DbKey, [u8; 16]) -> Result<(), DbError>,
    ) -> Result<bool, DbError> {
        let path = path.canonicalize()?;
        let _lock = locks::exclusive(&path)?;
        if let Some(salt) = database_salt(&path)? {
            let key = store.load(&salt)?;
            let connection = open_connection(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
                Some(&key),
            )?;
            validate_database(&connection)?;
            return Ok(false);
        }

        let key = DbKey::generate()?;
        let mut source =
            Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        source.busy_timeout(Duration::from_secs(5))?;
        validate_database(&source)?;
        // Let SQLite finish and checkpoint any WAL before retaining the exclusive rollback-mode lock.
        let mode: String =
            source.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
        if mode != "delete" {
            return Err(DbError::Conflict(
                "Stop other SQLite users before encrypting this database".into(),
            ));
        }
        source.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        let transaction = source.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        validate_database(&transaction)?;
        transaction.commit()?;
        ensure_no_sidecars(&path)?;

        let directory = path.parent().unwrap_or_else(|| Path::new("."));
        let temporary = NamedTempFile::new_in(directory)?;
        export_database(&source, temporary.path(), &key)?;
        let expected = table_row_counts(&source)?;

        let encrypted = open_connection(
            temporary.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            Some(&key),
        )?;
        validate_database(&encrypted)?;
        if table_row_counts(&encrypted)? != expected {
            return Err(DbError::Invalid(
                "encrypted database export did not preserve all table rows".into(),
            ));
        }
        let version: i64 = encrypted.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if source.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? != version {
            return Err(DbError::Invalid(
                "encrypted database export did not preserve its schema version".into(),
            ));
        }
        drop(encrypted);

        let salt = database_salt(temporary.path())?
            .ok_or_else(|| DbError::Invalid("Staging database is not encrypted".into()))?;
        confirm(&key, salt)?;
        store.store(&salt, &key)?;
        let stored_key = store.load(&salt)?;
        if key.raw_bytes() != stored_key.raw_bytes() {
            return Err(DbError::Invalid(
                "the keyring did not preserve the confirmed database key".into(),
            ));
        }
        let encrypted = open_connection(
            temporary.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            Some(&stored_key),
        )?;
        validate_database(&encrypted)?;
        drop(encrypted);
        ensure_no_sidecars(&path)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&path).map_err(|error| error.error)?;
        File::open(directory)?.sync_all()?;
        drop(source);
        Ok(true)
    }

    pub(crate) fn recover_key(
        path: &Path,
        store: &impl KeyStore,
        key: &DbKey,
    ) -> Result<(), DbError> {
        let path = path.canonicalize()?;
        let _lock = locks::shared(&path)?;
        let salt = database_salt(&path)?
            .ok_or_else(|| DbError::Invalid("the selected database is not encrypted".into()))?;
        let connection =
            open_connection(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, Some(key))?;
        validate_database(&connection)?;
        store.store_recovered(&salt, key)?;
        let stored_key = store.load(&salt)?;
        if key.raw_bytes() != stored_key.raw_bytes() {
            return Err(DbError::Invalid(
                "the keyring did not preserve the recovery key".into(),
            ));
        }
        Ok(())
    }
}

fn ensure_no_sidecars(path: &Path) -> Result<(), DbError> {
    for suffix in ["-wal", "-shm", "-journal"] {
        let sidecar = append_path(path, suffix);
        match fs::symlink_metadata(&sidecar) {
            Ok(_) => {
                return Err(DbError::Conflict(format!(
                    "SQLite sidecar {} remains after closing the database. Stop Chron and retry encryption.",
                    sidecar.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(DbError::Io(error)),
        }
    }
    Ok(())
}

fn append_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn table_row_counts(connection: &Connection) -> Result<Vec<(String, i64)>, DbError> {
    let mut statement = connection.prepare(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )?;
    let tables = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(statement);

    tables
        .into_iter()
        .map(|table| {
            let escaped = table.replace('"', "\"\"");
            let count = connection.query_row(
                &format!("SELECT count(*) FROM main.\"{escaped}\""),
                [],
                |row| row.get(0),
            )?;
            Ok((table, count))
        })
        .collect()
}
