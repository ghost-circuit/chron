use std::{collections::HashMap, fs, os::unix::fs::PermissionsExt, path::Path, sync::Mutex};

use rusqlite::Connection;
use tempfile::tempdir;

use super::{
    Db, DbError, EntryInput, TimerInput,
    keyring::{DbKey, KeyStore},
};

#[derive(Default)]
struct MemoryKeyStore {
    keys: Mutex<HashMap<[u8; 16], String>>,
    fail_store: bool,
}

impl MemoryKeyStore {
    fn remove(&self, salt: &[u8; 16]) {
        self.keys.lock().unwrap().remove(salt);
    }

    fn insert_wrong_key(&self, salt: [u8; 16]) {
        self.store(&salt, &DbKey::generate().unwrap()).unwrap();
    }

    fn len(&self) -> usize {
        self.keys.lock().unwrap().len()
    }
}

impl KeyStore for MemoryKeyStore {
    fn load(&self, salt: &[u8; 16]) -> Result<DbKey, DbError> {
        let keys = self.keys.lock().unwrap();
        let recovery = keys
            .get(salt)
            .ok_or_else(|| DbError::Invalid("key not found".into()))?;
        DbKey::from_recovery_string(recovery)
    }

    fn store(&self, salt: &[u8; 16], key: &DbKey) -> Result<(), DbError> {
        if self.fail_store {
            return Err(DbError::Invalid("keyring is unavailable".into()));
        }
        self.keys
            .lock()
            .unwrap()
            .insert(*salt, key.to_recovery_string().to_string());
        Ok(())
    }
}

fn create_populated_plaintext(path: &Path, store: &MemoryKeyStore) -> (i64, i64) {
    let db = Db::new_with_store(path.to_path_buf(), store).unwrap();
    let project = db.create_project("Imported project".into(), None).unwrap();
    let entry = db
        .create_entry(EntryInput {
            description: "Historical work".into(),
            project_id: Some(project.id),
            task_id: None,
            started_at: Some(1_700_000_000_123),
            ended_at: Some(1_700_000_360_456),
            planned_start: None,
            planned_end: None,
            billable: true,
        })
        .unwrap();
    db.start_timer(TimerInput {
        description: "Active timer".into(),
        ..TimerInput::default()
    })
    .unwrap();
    let connection = db.connect().unwrap();
    connection
        .execute(
            "INSERT INTO workspaces (source, organization_id, source_id, name)
             VALUES ('focus', 23, 41, 'Focus workspace')",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO entries (workspace_id, source_id, description, started_at, ended_at)
             VALUES (1, 99, 'Imported source row', 100, 200)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "INSERT INTO entries (id, description, started_at, ended_at)
             VALUES (900, 'Deleted high-water mark', 400, 500)",
            [],
        )
        .unwrap();
    connection
        .execute("DELETE FROM entries WHERE id = 900", [])
        .unwrap();
    connection
        .execute(
            "INSERT INTO import_tombstones
             (source, organization_id, workspace_source_id, entry_source_id, deleted_at)
             VALUES ('focus', 23, 41, 100, 300)",
            [],
        )
        .unwrap();
    connection
        .execute(
            "UPDATE telegram_settings
             SET enabled = 1, weekday = 2, time = '12:34', timezone = 'Asia/Almaty',
                 chat_id = 345, chat_name = 'Private chat', secret_id = 'secret-ref',
                 changed_at = 456, version = 7
             WHERE id = 1",
            [],
        )
        .unwrap();
    drop(connection);
    drop(db);
    (project.id, entry.id)
}

#[test]
fn encrypts_plaintext_atomically_and_preserves_chron_records() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let store = MemoryKeyStore::default();
    let (project_id, entry_id) = create_populated_plaintext(&path, &store);

    let mut confirmed_salt = None;
    assert!(
        Db::encrypt(&path, &store, |key, salt| {
            confirmed_salt = Some(salt);
            let decoded = DbKey::from_recovery_string(&key.to_recovery_string()).unwrap();
            assert_eq!(key.to_recovery_string(), decoded.to_recovery_string());
            Ok(())
        })
        .unwrap()
    );

    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let connection =
        Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert!(
        connection
            .query_row("SELECT name FROM projects", [], |row| row
                .get::<_, String>(0))
            .is_err()
    );
    drop(connection);

    let db = Db::new_with_store(path.clone(), &store).unwrap();
    let project = db
        .projects()
        .unwrap()
        .into_iter()
        .find(|project| project.id == project_id)
        .unwrap();
    assert_eq!(project.name, "Imported project");
    let entry = db
        .entries(1_700_000_000_000, 1_700_000_400_000)
        .unwrap()
        .into_iter()
        .find(|entry| entry.id == entry_id)
        .unwrap();
    assert_eq!(entry.description, "Historical work");
    assert_eq!(entry.started_at, Some(1_700_000_000_123));
    assert_eq!(entry.ended_at, Some(1_700_000_360_456));
    assert_eq!(db.timer().unwrap().unwrap().description, "Active timer");
    let connection = db.connect().unwrap();
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM import_tombstones", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        connection
            .query_row(
                "SELECT timezone FROM telegram_settings WHERE id = 1",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "Asia/Almaty"
    );
    assert!(confirmed_salt.is_some());
    let next = db
        .create_entry(EntryInput {
            description: "After conversion".into(),
            project_id: None,
            task_id: None,
            started_at: Some(700),
            ended_at: Some(800),
            planned_start: None,
            planned_end: None,
            billable: false,
        })
        .unwrap();
    assert!(next.id > 900, "AUTOINCREMENT history was not preserved");
}

#[test]
fn encryption_is_idempotent_and_a_missing_or_wrong_key_fails_closed() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    let mut salt = None;
    assert!(
        Db::encrypt(&path, &store, |_, value| {
            salt = Some(value);
            Ok(())
        })
        .unwrap()
    );

    assert!(!Db::encrypt(&path, &store, |_, _| panic!("already encrypted")).unwrap());

    let salt = salt.unwrap();
    let missing = MemoryKeyStore::default();
    assert!(Db::new_with_store(path.clone(), &missing).is_err());
    let wrong = MemoryKeyStore::default();
    wrong.insert_wrong_key(salt);
    assert!(Db::new_with_store(path.clone(), &wrong).is_err());

    let correct = Db::new_with_store(path, &store).unwrap();
    assert!(
        correct.recovery_key(&store).unwrap().as_str()
            == store.load(&salt).unwrap().to_recovery_string().as_str()
    );
    assert!(correct.recovery_key(&missing).is_err());
    assert!(correct.recovery_key(&wrong).is_err());
    assert_eq!(
        correct.timer().unwrap().unwrap().description,
        "Active timer"
    );
}

#[test]
fn cancellation_and_keyring_failure_leave_the_plaintext_database_usable() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    let original = fs::read(&path).unwrap();

    let result = Db::encrypt(&path, &store, |_, _| {
        Err(DbError::Invalid(
            "user declined recovery-key confirmation".into(),
        ))
    });
    assert!(matches!(result, Err(DbError::Invalid(ref error)) if error.contains("declined")));
    assert!(fs::read(&path).unwrap() == original);
    let db = Db::new_with_store(path.clone(), &store).unwrap();
    assert_eq!(db.timer().unwrap().unwrap().description, "Active timer");

    drop(db);
    let original = fs::read(&path).unwrap();
    let failing_store = MemoryKeyStore {
        fail_store: true,
        ..MemoryKeyStore::default()
    };
    let result = Db::encrypt(&path, &failing_store, |_, _| Ok(()));
    assert!(
        matches!(result, Err(DbError::Invalid(ref error)) if error == "keyring is unavailable")
    );
    assert!(fs::read(&path).unwrap() == original);
    assert!(Db::new_with_store(path, &store).is_ok());
}

#[test]
fn recovery_key_opens_a_renamed_database_from_a_fresh_keyring() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let renamed = directory.path().join("renamed.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    let mut recovery = None;
    let mut salt = None;
    Db::encrypt(&path, &store, |key, value| {
        recovery = Some(key.to_recovery_string().to_string());
        salt = Some(value);
        Ok(())
    })
    .unwrap();
    let recovery = recovery.unwrap();
    let key = DbKey::from_recovery_string(&recovery).unwrap();
    store.remove(&salt.unwrap());
    fs::rename(&path, &renamed).unwrap();
    assert!(Db::new_with_store(renamed.clone(), &store).is_err());

    let fresh_store = MemoryKeyStore::default();
    let wrong = DbKey::generate().unwrap();
    let encrypted = fs::read(&renamed).unwrap();
    assert!(Db::recover_key(&renamed, &fresh_store, &wrong).is_err());
    assert_eq!(fresh_store.len(), 0);
    assert!(fs::read(&renamed).unwrap() == encrypted);

    Db::recover_key(&renamed, &fresh_store, &key).unwrap();
    assert_eq!(
        Db::new_with_store(renamed, &fresh_store)
            .unwrap()
            .timer()
            .unwrap()
            .unwrap()
            .description,
        "Active timer"
    );
    assert!(DbKey::from_recovery_string("not-a-recovery-key").is_err());
}

#[test]
fn encrypted_backup_and_restore_keep_the_database_encrypted_and_readable() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let backup = directory.path().join("backup.sqlite3");
    let restored = directory.path().join("restored.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    Db::encrypt(&path, &store, |_, _| Ok(())).unwrap();
    let db = Db::new_with_store(path, &store).unwrap();
    db.backup(&backup).unwrap();

    let plaintext =
        Connection::open_with_flags(&backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert!(
        plaintext
            .query_row("SELECT name FROM projects", [], |row| row
                .get::<_, String>(0))
            .is_err()
    );
    drop(plaintext);

    Db::restore_with_store(&backup, &restored, &store).unwrap();
    let db = Db::new_with_store(restored, &store).unwrap();
    assert_eq!(db.timer().unwrap().unwrap().description, "Active timer");
    let connection = db.connect().unwrap();
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, super::SCHEMA_VERSION);
    assert!(
        connection
            .query_row("SELECT name FROM projects WHERE id = 1", [], |row| row
                .get::<_, String>(
                0
            ))
            .is_ok()
    );
}

#[test]
fn an_open_database_prevents_conversion_until_its_shared_lock_is_released() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    let open = Db::new_with_store(path.clone(), &store).unwrap();
    let original = fs::read(&path).unwrap();

    let result = Db::encrypt(&path, &store, |_, _| {
        panic!("conversion reached confirmation while the database was open")
    });
    assert!(matches!(result, Err(DbError::Conflict(_))));
    assert!(fs::read(&path).unwrap() == original);
    drop(open);

    assert!(Db::encrypt(&path, &store, |_, _| Ok(())).unwrap());
    assert!(Db::new_with_store(path, &store).is_ok());
}

#[test]
fn concurrent_opens_share_the_encrypted_database_key() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("chron.sqlite3");
    let store = MemoryKeyStore::default();
    create_populated_plaintext(&path, &store);
    Db::encrypt(&path, &store, |_, _| Ok(())).unwrap();

    std::thread::scope(|scope| {
        let first = scope.spawn(|| Db::new_with_store(path.clone(), &store));
        let second = scope.spawn(|| Db::new_with_store(path.clone(), &store));
        let first = first.join().unwrap().unwrap();
        let second = second.join().unwrap().unwrap();
        assert_eq!(first.timer().unwrap(), second.timer().unwrap());
    });
}

#[test]
fn converts_v1_database_in_a_non_utf8_directory_before_schema_upgrade() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let root = tempdir().unwrap();
    let parent = root.path().join(OsStr::from_bytes(b"old-\xff"));
    fs::create_dir(&parent).unwrap();
    let path = parent.join("timer.sqlite3");
    let legacy = Connection::open(&path).unwrap();
    legacy
        .execute_batch(include_str!("migrations/001_initial.sql"))
        .unwrap();
    legacy.pragma_update(None, "user_version", 1).unwrap();
    legacy
        .execute(
            "INSERT INTO entries (description, started_at) VALUES ('Legacy timer', 123)",
            [],
        )
        .unwrap();
    drop(legacy);

    let store = MemoryKeyStore::default();
    Db::encrypt(&path, &store, |_, _| Ok(())).unwrap();
    let db = Db::new_with_store(path, &store).unwrap();
    assert_eq!(db.timer().unwrap().unwrap().started_at, Some(123));
    let version: i64 = db
        .connect()
        .unwrap()
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, super::SCHEMA_VERSION);
}

#[test]
fn rejects_an_unrelated_wal_database_without_changing_its_journal_mode() {
    let root = tempdir().unwrap();
    let path = root.path().join("other.sqlite3");
    let other = Connection::open(&path).unwrap();
    other
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=1; CREATE TABLE other(id)")
        .unwrap();
    drop(other);

    assert!(
        Db::encrypt(&path, &MemoryKeyStore::default(), |_, _| panic!(
            "unrelated database"
        ))
        .is_err()
    );
    let other = Connection::open(&path).unwrap();
    let mode: String = other
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .unwrap();
    assert_eq!(mode, "wal");
}
