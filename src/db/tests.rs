use std::{
    fs,
    os::unix::fs::PermissionsExt,
    sync::{Arc, Barrier},
    thread,
};

use rusqlite::{Connection, TransactionBehavior};
use tempfile::tempdir;

use super::{Db, DbError, EntryInput, ProjectColor, TimerInput, now_ms};

fn database() -> (tempfile::TempDir, Db) {
    let directory = tempdir().unwrap();
    let db = Db::new(directory.path().join("chron.sqlite3")).unwrap();
    (directory, db)
}

fn actual(started_at: i64, ended_at: i64) -> EntryInput {
    EntryInput {
        description: "work".into(),
        project_id: None,
        task_id: None,
        started_at: Some(started_at),
        ended_at: Some(ended_at),
        planned_start: None,
        planned_end: None,
        billable: false,
    }
}

#[test]
fn creates_private_database_and_supports_backup_without_overwrite() {
    let (directory, db) = database();
    let database_file = directory.path().join("chron.sqlite3");
    assert_eq!(
        fs::metadata(database_file).unwrap().permissions().mode() & 0o777,
        0o600
    );

    let backup = directory.path().join("backup.sqlite3");
    db.backup(&backup).unwrap();
    assert!(matches!(db.backup(&backup), Err(DbError::Conflict(_))));

    let restored = directory.path().join("restored.sqlite3");
    Db::restore(&backup, &restored).unwrap();
    assert!(Db::new(restored.clone()).is_ok());
    assert!(matches!(
        Db::restore(&backup, &restored),
        Err(DbError::Conflict(_))
    ));
}

#[test]
fn restores_and_migrates_v1_database_without_losing_existing_data() {
    let directory = tempdir().unwrap();
    let source = directory.path().join("v1.sqlite3");
    let mut connection = Connection::open(&source).unwrap();
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .unwrap();
    transaction
        .execute_batch(include_str!("migrations/001_initial.sql"))
        .unwrap();
    transaction
        .execute(
            "INSERT INTO workspaces (source, organization_id, source_id, name)
         VALUES ('focus', 1, 10, 'Imported workspace')",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "INSERT INTO projects (workspace_id, source_id, name, archived, source_data)
         VALUES (1, 11, 'Imported project', 1, '{\"kept\":true}')",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "INSERT INTO tasks (workspace_id, source_id, project_id, name)
         VALUES (1, 12, 1, 'Imported task')",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "INSERT INTO entries (workspace_id, source_id, project_id, task_id, description,
                             started_at, ended_at, source_data)
         VALUES (1, 13, 1, 1, 'Imported entry', 100, 200, '{\"entry\":true}')",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "INSERT INTO entries (description, started_at) VALUES ('Active timer', 300)",
            [],
        )
        .unwrap();
    transaction
        .execute(
            "INSERT INTO import_tombstones
         (source, organization_id, workspace_source_id, entry_source_id, deleted_at)
         VALUES ('focus', 1, 10, 14, 400)",
            [],
        )
        .unwrap();
    transaction.pragma_update(None, "user_version", 1).unwrap();
    transaction.commit().unwrap();
    drop(connection);

    let restored = directory.path().join("restored.sqlite3");
    Db::restore(&source, &restored).unwrap();
    let db = Db::new(restored).unwrap();
    let connection = db.connect().unwrap();
    assert_eq!(
        connection
            .pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
            .unwrap(),
        super::SCHEMA_VERSION
    );
    let project = db
        .projects()
        .unwrap()
        .into_iter()
        .find(|project| project.name == "Imported project")
        .unwrap();
    assert!(project.archived);
    assert_eq!(project.color, None);
    assert_eq!(
        connection
            .query_row("SELECT name FROM tasks WHERE id = 1", [], |row| row
                .get::<_, String>(0))
            .unwrap(),
        "Imported task"
    );
    assert_eq!(
        connection
            .query_row("SELECT source_data FROM entries WHERE id = 1", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
        "{\"entry\":true}"
    );
    assert_eq!(db.timer().unwrap().unwrap().description, "Active timer");
    assert_eq!(
        connection
            .query_row("SELECT COUNT(*) FROM import_tombstones", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn timer_is_atomic_and_report_clips_to_the_requested_range() {
    let (_directory, db) = database();
    let project = db.create_project("Project A".into(), None).unwrap();
    let entry = db
        .create_entry(EntryInput {
            project_id: Some(project.id),
            ..actual(100, 1_000)
        })
        .unwrap();
    assert_eq!(db.report(400, 800).unwrap().total_ms, 400);

    let running = db
        .start_timer(TimerInput {
            description: "timer".into(),
            project_id: Some(project.id),
            ..TimerInput::default()
        })
        .unwrap();
    assert!(
        db.entries(running.started_at.unwrap() - 1, now_ms() + 10_000)
            .unwrap()
            .iter()
            .any(|entry| entry.id == running.id)
    );
    assert!(matches!(
        db.start_timer(TimerInput::default()),
        Err(DbError::Conflict(_))
    ));
    let stopped = db.stop_timer(running.id).unwrap();
    assert!(stopped.ended_at.unwrap() > stopped.started_at.unwrap());
    assert_eq!(db.timer().unwrap(), None);
    assert_eq!(
        db.report(0, 8_000_000_000_000_000).unwrap().total_ms,
        entry.ended_at.unwrap() - entry.started_at.unwrap() + stopped.ended_at.unwrap()
            - stopped.started_at.unwrap()
    );
}

#[test]
fn running_timer_project_can_change_without_resetting_its_time_or_task() {
    let (_directory, db) = database();
    let task_project = db.create_project("Task project".into(), None).unwrap();
    let new_project = db.create_project("Entry project".into(), None).unwrap();
    db.connect()
        .unwrap()
        .execute(
            "INSERT INTO tasks (project_id, name) VALUES (?1, 'Task')",
            [task_project.id],
        )
        .unwrap();
    let timer = db
        .start_timer(TimerInput {
            project_id: Some(task_project.id),
            task_id: Some(1),
            ..TimerInput::default()
        })
        .unwrap();

    let updated = db
        .set_timer_project(timer.id, Some(new_project.id))
        .unwrap();
    assert_eq!(updated.project_id, Some(new_project.id));
    assert_eq!(updated.task_id, Some(1));
    assert_eq!(updated.started_at, timer.started_at);
    assert_eq!(updated.ended_at, None);
    assert!(matches!(
        db.set_timer_project(timer.id, Some(i64::MAX)),
        Err(DbError::Invalid(_))
    ));
    assert_eq!(db.timer().unwrap(), Some(updated));

    db.stop_timer(timer.id).unwrap();
    assert!(matches!(
        db.set_timer_project(timer.id, None),
        Err(DbError::Conflict(_))
    ));
    let replacement = db.start_timer(TimerInput::default()).unwrap();
    assert!(matches!(
        db.set_timer_project(timer.id, None),
        Err(DbError::Conflict(_))
    ));
    assert_eq!(db.timer().unwrap(), Some(replacement));
}

#[test]
fn changing_running_timer_project_races_safely_with_stopping() {
    let (_directory, db) = database();
    let project = db.create_project("Project".into(), None).unwrap();
    let timer = db.start_timer(TimerInput::default()).unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let change_db = db.clone();
    let change_barrier = Arc::clone(&barrier);
    let change = thread::spawn(move || {
        change_barrier.wait();
        change_db.set_timer_project(timer.id, Some(project.id))
    });
    barrier.wait();
    let stopped = db.stop_timer(timer.id).unwrap();
    match change.join().unwrap() {
        Ok(_) => assert_eq!(stopped.project_id, Some(project.id)),
        Err(DbError::Conflict(_)) => assert_eq!(stopped.project_id, None),
        Err(error) => panic!("unexpected project update error: {error}"),
    }
    assert!(stopped.ended_at.unwrap() > stopped.started_at.unwrap());
    assert_eq!(db.timer().unwrap(), None);
}

#[test]
fn editing_a_running_timer_preserves_tracking_until_an_explicit_end() {
    let (_directory, db) = database();
    let project = db.create_project("Project".into(), None).unwrap();
    db.connect()
        .unwrap()
        .execute(
            "INSERT INTO tasks (project_id, name) VALUES (?1, 'Task')",
            [project.id],
        )
        .unwrap();
    let timer = db.start_timer(TimerInput::default()).unwrap();
    let mut edit = EntryInput {
        description: "Work".into(),
        project_id: Some(project.id),
        task_id: Some(1),
        started_at: Some(1_123),
        ended_at: None,
        planned_start: Some(500),
        planned_end: Some(1_500),
        billable: true,
    };
    let updated = db
        .update_entry(timer.id, edit.clone(), Some(&timer))
        .unwrap();
    assert_eq!(db.timer().unwrap(), Some(updated.clone()));
    assert_eq!(updated.started_at, edit.started_at);
    assert_eq!(updated.task_name.as_deref(), Some("Task"));
    assert_eq!(updated.planned_start, edit.planned_start);
    assert_eq!(updated.planned_end, edit.planned_end);
    assert_eq!(db.report(0, 3_000).unwrap().total_ms, 0);

    edit.ended_at = Some(2_123);
    db.update_entry(timer.id, edit.clone(), Some(&updated))
        .unwrap();
    assert_eq!(db.timer().unwrap(), None);
    assert_eq!(db.report(0, 3_000).unwrap().total_ms, 1_000);

    let replacement = db.start_timer(TimerInput::default()).unwrap();
    edit.ended_at = None;
    for stale in [&updated, &replacement] {
        assert!(matches!(
            db.update_entry(timer.id, edit.clone(), Some(stale)),
            Err(DbError::Conflict(_))
        ));
    }
    assert_eq!(db.timer().unwrap(), Some(replacement));
    assert_eq!(db.report(0, 3_000).unwrap().total_ms, 1_000);
}

#[test]
fn editing_a_running_timer_races_safely_with_stopping() {
    let (_directory, db) = database();
    let timer = db.start_timer(TimerInput::default()).unwrap();
    let id = timer.id;
    let barrier = Arc::new(Barrier::new(2));
    let change_db = db.clone();
    let change_barrier = Arc::clone(&barrier);
    let change = thread::spawn(move || {
        let edit = EntryInput {
            ended_at: None,
            ..actual(123, 456)
        };
        change_barrier.wait();
        change_db.update_entry(id, edit, Some(&timer))
    });
    barrier.wait();
    let stopped = db.stop_timer(id).unwrap();
    match change.join().unwrap() {
        Ok(updated) => assert_eq!(stopped.started_at, updated.started_at),
        Err(DbError::Conflict(_)) => assert_eq!(stopped.description, ""),
        Err(error) => panic!("unexpected timer edit error: {error}"),
    }
    assert_eq!(db.timer().unwrap(), None);
    assert_eq!(db.entries(0, now_ms() + 1000).unwrap(), [stopped]);
}

#[test]
fn planned_and_imported_open_records_are_preserved_but_not_counted() {
    let (_directory, db) = database();
    let planned = db
        .create_entry(EntryInput {
            description: "plan".into(),
            project_id: None,
            task_id: None,
            started_at: None,
            ended_at: None,
            planned_start: Some(500),
            planned_end: Some(900),
            billable: false,
        })
        .unwrap();
    let connection = db.connect().unwrap();
    connection.execute("INSERT INTO workspaces (source, organization_id, source_id, name) VALUES ('focus', 1, 2, 'workspace')", []).unwrap();
    connection.execute("INSERT INTO entries (workspace_id, source_id, description, started_at) VALUES (1, 3, 'imported open', 550)", []).unwrap();
    drop(connection);

    let listed = db.entries(400, 1_000).unwrap();
    assert!(listed.iter().any(|entry| entry.id == planned.id));
    let imported = listed
        .iter()
        .find(|e| e.description == "imported open")
        .unwrap();
    assert!(matches!(
        db.set_timer_project(imported.id, None),
        Err(DbError::Conflict(_))
    ));
    for entry in [&planned, imported] {
        let edit = EntryInput {
            ended_at: None,
            ..actual(500, 900)
        };
        assert!(matches!(
            db.update_entry(entry.id, edit, Some(entry)),
            Err(DbError::Conflict(_))
        ));
    }
    assert_eq!(db.timer().unwrap(), None);
    assert_eq!(db.report(400, 1_000).unwrap().total_ms, 0);
}

#[test]
fn deleting_imported_entry_leaves_tombstone_for_reimport() {
    let (_directory, db) = database();
    let connection = db.connect().unwrap();
    connection.execute("INSERT INTO workspaces (source, organization_id, source_id, name) VALUES ('focus', 1, 20, 'workspace')", []).unwrap();
    connection.execute("INSERT INTO entries (workspace_id, source_id, description, started_at, ended_at) VALUES (1, 30, 'imported', 10, 20)", []).unwrap();
    drop(connection);
    db.delete_entry(1).unwrap();
    let connection = db.connect().unwrap();
    let count: i64 = connection.query_row("SELECT COUNT(*) FROM import_tombstones WHERE source = 'focus' AND organization_id = 1 AND workspace_source_id = 20 AND entry_source_id = 30", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn concurrent_timer_starts_allow_only_one() {
    let (_directory, db) = database();
    let barrier = Arc::new(Barrier::new(3));
    let handles = (0..2)
        .map(|_| {
            let db = db.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                db.start_timer(TimerInput::default())
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    let results = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert!(db.timer().unwrap().is_some());
}

#[test]
fn simultaneous_first_open_initializes_one_database() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("shared.sqlite3");
    let barrier = Arc::new(Barrier::new(3));
    let handles = (0..2)
        .map(|_| {
            let path = path.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                Db::new(path)
            })
        })
        .collect::<Vec<_>>();
    barrier.wait();
    for handle in handles {
        assert!(handle.join().unwrap().is_ok());
    }
    let db = Db::new(path).unwrap();
    assert_eq!(db.projects().unwrap().len(), 0);
}

#[test]
fn imported_project_override_is_preserved_when_editing() {
    let (_directory, db) = database();
    let task_project = db.create_project("Task project".into(), None).unwrap();
    let entry_project = db.create_project("Entry project".into(), None).unwrap();
    let connection = db.connect().unwrap();
    connection
        .execute(
            "INSERT INTO tasks (project_id, name) VALUES (?1, 'Task')",
            [task_project.id],
        )
        .unwrap();
    drop(connection);

    let mut input = actual(100, 200);
    input.project_id = Some(entry_project.id);
    input.task_id = Some(1);
    let entry = db.create_entry(input.clone()).unwrap();
    input.description = "edited".into();
    let updated = db.update_entry(entry.id, input, None).unwrap();
    assert_eq!(updated.project_id, Some(entry_project.id));
    assert_eq!(updated.task_id, Some(1));
}

#[test]
fn stale_stop_does_not_stop_a_newer_timer() {
    let (_directory, db) = database();
    let first = db.start_timer(TimerInput::default()).unwrap();
    db.stop_timer(first.id).unwrap();
    let second = db.start_timer(TimerInput::default()).unwrap();

    assert!(matches!(db.stop_timer(first.id), Err(DbError::Conflict(_))));
    assert_eq!(db.timer().unwrap().unwrap().id, second.id);

    db.delete_entry(second.id).unwrap();
    let third = db.start_timer(TimerInput::default()).unwrap();
    assert!(matches!(
        db.stop_timer(second.id),
        Err(DbError::Conflict(_))
    ));
    assert_eq!(db.timer().unwrap().unwrap().id, third.id);
}

#[test]
fn report_rejects_duration_total_overflow() {
    let (_directory, db) = database();
    let connection = db.connect().unwrap();
    let transaction = connection.unchecked_transaction().unwrap();
    for _ in 0..1200 {
        transaction
            .execute(
                "INSERT INTO entries (description, started_at, ended_at) VALUES ('x', 0, 8000000000000000)",
                [],
            )
            .unwrap();
    }
    transaction.commit().unwrap();
    drop(connection);
    assert!(matches!(
        db.report(0, 8_000_000_000_000_000),
        Err(DbError::Invalid(message)) if message.contains("exceeds the supported range")
    ));
}

#[test]
fn calendar_totals_split_cross_midnight_entries_and_filter_projects_like_reports() {
    let (_directory, db) = database();
    let first = db
        .create_project("First".into(), Some(ProjectColor::Sage))
        .unwrap();
    let second = db.create_project("Second".into(), None).unwrap();
    let day = 86_400_000_i64;
    db.create_entry(EntryInput {
        project_id: Some(first.id),
        ..actual(day - 1_000, day + 2_000)
    })
    .unwrap();
    db.create_entry(EntryInput {
        project_id: Some(second.id),
        ..actual(day + 1_000, day + 3_000)
    })
    .unwrap();

    let boundaries = [0, day, day * 2];
    let totals = db.calendar_totals(&boundaries, Some(first.id)).unwrap();
    assert_eq!(totals, [1_000, 2_000]);
    assert_eq!(
        totals[0],
        db.report(boundaries[0], boundaries[1]).unwrap().projects[0].duration_ms
    );
    assert_eq!(
        totals[1],
        db.report(boundaries[1], boundaries[2]).unwrap().projects[0].duration_ms
    );
    assert_eq!(
        db.calendar_totals(&boundaries, None).unwrap(),
        [1_000, 4_000]
    );
    assert_eq!(db.projects().unwrap()[0].color, Some(ProjectColor::Sage));
    assert!(matches!(
        db.calendar_totals(&boundaries, Some(0)),
        Err(DbError::Invalid(_))
    ));
}

#[test]
fn invalid_ranges_and_empty_entries_are_rejected() {
    let (_directory, db) = database();
    assert!(matches!(db.entries(5, 5), Err(DbError::Invalid(_))));
    assert!(matches!(db.report(10, 0), Err(DbError::Invalid(_))));
    assert!(matches!(
        db.create_entry(actual(20, 20)),
        Err(DbError::Invalid(_))
    ));
}
