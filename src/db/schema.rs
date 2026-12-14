use std::{
    fs::{self, DirBuilder, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, backup::Backup};

use super::{
    Db, DbError, DesktopKeyStore, KeyStore, SCHEMA_VERSION, encryption, keyring::DbKey, locks,
};

impl Db {
    pub fn new(path: PathBuf) -> Result<Self, DbError> {
        Self::new_with_store(path, &DesktopKeyStore)
    }

    pub(crate) fn new_with_store(path: PathBuf, store: &impl KeyStore) -> Result<Self, DbError> {
        ensure_private_parent(path.parent().unwrap_or_else(|| Path::new(".")))?;
        create_database_file(&path)?;
        let path = path.canonicalize()?;
        let lock = locks::shared(&path)?;
        let key = encryption::database_salt(&path)?
            .map(|salt| store.load(&salt))
            .transpose()?;
        let db = Self {
            path,
            key,
            _lock: std::sync::Arc::new(lock),
        };

        db.initialize()?;

        Ok(db)
    }

    pub(crate) fn connect(&self) -> Result<Connection, DbError> {
        let connection = open_connection(
            &self.path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
            self.key.as_ref(),
        )?;
        connection.pragma_update(None, "foreign_keys", "ON")?;
        Ok(connection)
    }

    fn initialize(&self) -> Result<(), DbError> {
        let mut connection = self.connect()?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version: i64 =
            transaction.pragma_query_value(None, "user_version", |row| row.get(0))?;

        if version > SCHEMA_VERSION {
            return Err(DbError::Invalid(format!(
                "database schema version {version} is newer than supported version {SCHEMA_VERSION}"
            )));
        }

        if version == 0 {
            transaction.execute_batch(include_str!("migrations/001_initial.sql"))?;
        }
        if version < 2 {
            transaction.execute_batch(include_str!("migrations/002_project_color.sql"))?;
        }
        if version < 3 {
            transaction.execute_batch(include_str!("migrations/003_telegram.sql"))?;
        }
        if version < SCHEMA_VERSION {
            transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        }
        transaction.commit().map_err(DbError::from)
    }

    pub fn backup(&self, destination: &Path) -> Result<(), DbError> {
        let source = self.connect()?;
        backup_to_new_path(&source, destination, self.key.as_ref())
    }

    pub fn restore(source: &Path, destination: &Path) -> Result<(), DbError> {
        Self::restore_with_store(source, destination, &DesktopKeyStore)
    }

    pub(crate) fn restore_with_store(
        source: &Path,
        destination: &Path,
        store: &impl KeyStore,
    ) -> Result<(), DbError> {
        let source = source.canonicalize()?;
        let _source_lock = locks::shared_source(&source)?;
        let key = encryption::database_salt(&source)?
            .map(|salt| store.load(&salt))
            .transpose()?;
        let mut source_connection = open_connection(
            &source,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            key.as_ref(),
        )?;
        let snapshot =
            source_connection.transaction_with_behavior(TransactionBehavior::Deferred)?;
        validate_database(&snapshot)?;
        backup_to_new_path(&snapshot, destination, key.as_ref())?;
        snapshot.commit()?;
        Ok(())
    }
}

pub(super) fn open_connection(
    path: &Path,
    flags: rusqlite::OpenFlags,
    key: Option<&DbKey>,
) -> Result<Connection, DbError> {
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    if let Some(key) = key {
        let cipher_key = key.sqlcipher_key(None);
        connection.key(None::<&str>, cipher_key.as_bytes(), false)?;
        connection.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
        connection.pragma_update(None, "temp_store", "MEMORY")?;
    }
    Ok(connection)
}

pub(super) fn validate_database(connection: &Connection) -> Result<(), DbError> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if !(1..=SCHEMA_VERSION).contains(&version) {
        return Err(DbError::Invalid(format!(
            "database schema version {version} is not supported"
        )));
    }
    let mut expected_tables = vec![
        "entries",
        "import_tombstones",
        "projects",
        "tasks",
        "workspaces",
    ];
    if version >= 3 {
        expected_tables.extend(["telegram_deliveries", "telegram_settings"]);
    }
    for table in expected_tables {
        let exists: Option<i64> = connection
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                [table],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(DbError::Invalid(format!(
                "database is missing the Chron table {table}"
            )));
        }
    }
    if version >= 2 {
        let color_column: Option<i64> = connection
            .query_row(
                "SELECT 1 FROM pragma_table_info('projects') WHERE name = 'color'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if color_column.is_none() {
            return Err(DbError::Invalid(
                "database is missing the Chron project color column".into(),
            ));
        }
    }
    let integrity: String =
        connection.pragma_query_value(None, "integrity_check", |row| row.get(0))?;
    if integrity != "ok" {
        return Err(DbError::Invalid(format!(
            "database integrity check failed: {integrity}"
        )));
    }
    let foreign_key_error: Option<String> = connection
        .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
        .optional()?;
    if let Some(table) = foreign_key_error {
        return Err(DbError::Invalid(format!(
            "database foreign key check failed in table {table}"
        )));
    }
    Ok(())
}

fn backup_to_new_path(
    source: &Connection,
    destination: &Path,
    key: Option<&DbKey>,
) -> Result<(), DbError> {
    ensure_private_parent(destination.parent().unwrap_or_else(|| Path::new(".")))?;
    ensure_destination_available(destination)?;

    let directory = destination.parent().unwrap_or_else(|| Path::new("."));
    let temporary = tempfile::NamedTempFile::new_in(directory)?;
    let mut target = Connection::open(temporary.path())?;
    target.busy_timeout(Duration::from_secs(5))?;
    if let Some(key) = key {
        let salt: String = source.pragma_query_value(None, "cipher_salt", |row| row.get(0))?;
        let cipher_key = key.sqlcipher_key(Some(&salt));
        target.key(None::<&str>, cipher_key.as_bytes(), false)?;
        target.query_row("SELECT count(*) FROM sqlite_master", [], |_| Ok(()))?;
    }
    let backup = Backup::new(source, &mut target)?;
    backup.run_to_completion(100, Duration::from_millis(50), None)?;
    drop(backup);
    drop(target);

    let verify = open_connection(
        temporary.path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        key,
    )?;
    validate_database(&verify)?;
    drop(verify);
    temporary.as_file().sync_all()?;
    ensure_destination_available(destination)?;
    match temporary.persist_noclobber(destination) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => Err(DbError::Conflict(
            format!("destination already exists: {}", destination.display()),
        )),
        Err(error) => Err(DbError::Io(error.error)),
    }
}

fn ensure_destination_available(destination: &Path) -> Result<(), DbError> {
    for candidate in [
        destination.to_path_buf(),
        append_path(destination, "-wal"),
        append_path(destination, "-shm"),
        append_path(destination, "-journal"),
    ] {
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {
                return Err(DbError::Conflict(format!(
                    "destination or SQLite sidecar already exists: {}",
                    candidate.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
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

fn ensure_private_parent(path: &Path) -> Result<(), io::Error> {
    if path.as_os_str().is_empty() || path.exists() {
        if path.as_os_str().is_empty() || path.is_dir() {
            return Ok(());
        }
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            format!("{} is not a directory", path.display()),
        ));
    }

    if let Some(parent) = path.parent() {
        ensure_private_parent(parent)?;
    }

    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        Err(error) => Err(error),
    }
}

fn create_database_file(path: &Path) -> Result<bool, io::Error> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    match options.open(path) {
        Ok(file) => {
            drop(file);
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}
