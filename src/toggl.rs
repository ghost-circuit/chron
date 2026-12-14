mod archive;
mod download;
mod import;

pub(crate) use download::download;
pub(crate) use import::import;

#[cfg(test)]
mod tests {
    use super::{
        archive::{Archive, ArchivedTask, flatten_task, parse_date, rows_from, validate_archive},
        import::{import as run_import, import_archive, seconds_field, timestamp_field},
    };
    use rusqlite::TransactionBehavior;
    use serde_json::json;
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    #[test]
    fn pages_accept_all_documented_response_shapes() {
        assert_eq!(rows_from(&json!([{"id": 1}])).unwrap().len(), 1);
        assert_eq!(rows_from(&json!({"data": [{"id": 2}]})).unwrap().len(), 1);
        assert_eq!(rows_from(&json!({"items": [{"id": 3}]})).unwrap().len(), 1);
        assert!(rows_from(&json!({"error": "bad response"})).is_err());
    }

    #[test]
    fn nested_tasks_are_flattened_without_losing_parent_ids() {
        let input = json!({
            "id": 1,
            "name": "Parent",
            "subtasks": [{"id": 2, "name": "Child", "subtasks": [{"id": 3, "name": "Nested"}]}]
        });
        let mut output = Vec::new();
        flatten_task(input, None, &mut output).unwrap();
        assert_eq!(output.len(), 3);
        assert_eq!(output[0].source_parent_task_id, None);
        assert_eq!(output[1].source_parent_task_id, Some(1));
        assert_eq!(output[2].source_parent_task_id, Some(2));
    }

    #[test]
    fn timestamp_and_duration_conversion_preserve_milliseconds() {
        assert_eq!(
            timestamp_field(&json!({"start": "2026-12-09T01:02:03.250Z"}), "start").unwrap(),
            Some(1_796_778_123_250)
        );
        assert_eq!(
            seconds_field(&json!({"duration": 90}), "duration").unwrap(),
            Some(90_000)
        );
        assert!(seconds_field(&json!({"duration": -1}), "duration").is_err());
    }

    #[test]
    fn date_validation_rejects_reversed_ranges() {
        assert!(parse_date("2026-02-30").is_err());
        assert!(parse_date("2026-12-09").unwrap() > parse_date("2026-12-08").unwrap());
    }

    fn complete_archive() -> Archive {
        let mut archive = Archive::new(10, 20, "2026-12-09", "2026-12-10");
        archive.workspace_name = "Local QA workspace".into();
        archive.clients_done = true;
        archive.tags_done = true;
        archive.project_done = true;
        archive.task_active_done = true;
        archive.task_archived_done = true;
        archive.completed_months = vec!["2026-12-09..2026-12-10".into()];
        archive.complete = true;
        archive.projects = vec![json!({"id": 200, "name": "Project X"})];
        archive.tasks = vec![ArchivedTask {
            source_parent_task_id: None,
            data: json!({"id": 300, "name": "Task Y", "project_id": 200}),
        }];
        archive.entries = vec![json!({
            "id": 400,
            "description": "Imported entry",
            "project_id": 200,
            "task_id": 300,
            "start": "2026-12-09T01:02:03.250Z",
            "duration": 90,
            "planned_start": "2026-12-09T02:00:00Z",
            "planned_duration": 120,
            "billable": true,
            "tag_ids": [5]
        })];
        archive
    }

    fn write_archive(directory: &Path, archive: &Archive) -> PathBuf {
        let path = directory.join("focus-archive.json");
        fs::write(&path, serde_json::to_vec(archive).unwrap()).unwrap();
        path
    }

    fn table_count(db: &crate::db::Db, table: &str) -> i64 {
        let connection = db.connect().unwrap();
        connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    }

    #[test]
    fn preview_rolls_back_all_imported_rows() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::Db::new(directory.path().join("preview.sqlite3")).unwrap();
        let archive_path = write_archive(directory.path(), &complete_archive());

        run_import(&db, &archive_path, false).unwrap();

        assert_eq!(table_count(&db, "workspaces"), 0);
        assert_eq!(table_count(&db, "projects"), 0);
        assert_eq!(table_count(&db, "tasks"), 0);
        assert_eq!(table_count(&db, "entries"), 0);
    }

    #[test]
    fn invalid_time_entry_rolls_back_the_whole_import() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::Db::new(directory.path().join("invalid.sqlite3")).unwrap();
        let mut archive = complete_archive();
        archive.entries.push(json!({"id": 401, "duration": 90}));
        let archive_path = write_archive(directory.path(), &archive);

        assert!(run_import(&db, &archive_path, true).is_err());
        for table in ["workspaces", "projects", "tasks", "entries"] {
            assert_eq!(table_count(&db, table), 0);
        }
    }

    #[test]
    fn repeated_import_is_idempotent_and_preserves_local_edits() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::Db::new(directory.path().join("repeat.sqlite3")).unwrap();
        let archive_path = write_archive(directory.path(), &complete_archive());

        run_import(&db, &archive_path, true).unwrap();
        let connection = db.connect().unwrap();
        connection
            .execute(
                "UPDATE entries SET description = 'Local edit' WHERE source_id = 400",
                [],
            )
            .unwrap();
        drop(connection);

        run_import(&db, &archive_path, true).unwrap();

        assert_eq!(table_count(&db, "workspaces"), 1);
        assert_eq!(table_count(&db, "projects"), 1);
        assert_eq!(table_count(&db, "tasks"), 1);
        assert_eq!(table_count(&db, "entries"), 1);
        let connection = db.connect().unwrap();
        let description: String = connection
            .query_row(
                "SELECT description FROM entries WHERE source_id = 400",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(description, "Local edit");
    }

    #[test]
    fn tombstoned_entries_are_not_resurrected_by_reimport() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::Db::new(directory.path().join("tombstone.sqlite3")).unwrap();
        let archive_path = write_archive(directory.path(), &complete_archive());

        run_import(&db, &archive_path, true).unwrap();
        db.delete_entry(1).unwrap();
        run_import(&db, &archive_path, true).unwrap();

        assert_eq!(table_count(&db, "entries"), 0);
        assert_eq!(table_count(&db, "import_tombstones"), 1);
    }

    #[test]
    fn archive_requires_complete_metadata_and_every_month_checkpoint() {
        let mut archive = complete_archive();
        assert!(validate_archive(&archive).is_ok());

        archive.clients_done = false;
        assert!(validate_archive(&archive).is_err());
        archive.clients_done = true;
        archive.completed_months.clear();
        assert!(validate_archive(&archive).is_err());
    }

    #[test]
    fn unresolved_explicit_project_does_not_fall_back_to_task_project() {
        let directory = tempfile::tempdir().unwrap();
        let db = crate::db::Db::new(directory.path().join("links.sqlite3")).unwrap();
        let mut archive = complete_archive();
        archive.entries[0]["project_id"] = json!(999);
        validate_archive(&archive).unwrap();
        let mut connection = db.connect().unwrap();
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();

        let result = import_archive(&transaction, &archive).unwrap();
        transaction.commit().unwrap();

        assert_eq!(result.unresolved_links, 1);
        let connection = db.connect().unwrap();
        let project_id: Option<i64> = connection
            .query_row(
                "SELECT project_id FROM entries WHERE source_id = 400",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(project_id, None);
    }
}
