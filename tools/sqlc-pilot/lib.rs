#![cfg(test)]

#[allow(dead_code)]
mod queries;

use queries::{ClaimDelivery, CompletedEntries};
use rusqlite::{Connection, params};

fn database() -> rusqlite::Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(include_str!("../../../src/db/migrations/001_initial.sql"))?;
    db.execute_batch(include_str!(
        "../../../src/db/migrations/002_project_color.sql"
    ))?;
    db.execute_batch(include_str!("../../../src/db/migrations/003_telegram.sql"))?;
    Ok(db)
}

#[test]
fn report_returns_unassigned_and_filtered_completed_entries() -> rusqlite::Result<()> {
    let db = database()?;
    db.execute_batch(
        "INSERT INTO projects(id,name) VALUES(42,'Chron');
         INSERT INTO entries(project_id,started_at,ended_at) VALUES
             (42,101,110), (NULL,120,130), (42,140,NULL), (42,200,210);",
    )?;
    let query = |project| {
        CompletedEntries::builder()
            .ended_at(Some(100))
            .started_at(Some(200))
            .column_3(project)
            .build()
    };
    let mut rows = query(None).query_many(&db)?;
    rows.sort_by_key(|row| row.started_at);
    let observed: Vec<_> = rows
        .iter()
        .map(|row| {
            (
                row.project_id,
                row.name.as_str(),
                row.started_at,
                row.ended_at,
            )
        })
        .collect();
    assert_eq!(
        observed,
        [
            (Some(42), "Chron", Some(101), Some(110)),
            (None, "No project", Some(120), Some(130))
        ]
    );
    let filtered = query(Some(42.0)).query_many(&db)?;
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].project_id, Some(42));
    Ok(())
}

#[test]
fn generated_filter_rounds_a_valid_project_id_to_its_neighbor() -> rusqlite::Result<()> {
    let db = database()?;
    let requested = (1_i64 << 53) + 1;
    for id in [requested - 1, requested] {
        db.execute("INSERT INTO projects(id,name) VALUES(?1,'Focus')", [id])?;
        db.execute(
            "INSERT INTO entries(project_id,started_at,ended_at) VALUES(?1,10,20)",
            [id],
        )?;
    }
    let exact: i64 = db.query_row(CompletedEntries::QUERY, params![0, 100, requested], |r| {
        r.get(0)
    })?;
    assert_eq!(exact, requested);
    let rows = CompletedEntries::builder()
        .ended_at(Some(0))
        .started_at(Some(100))
        .column_3(Some(requested as f64))
        .build()
        .query_many(&db)?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].project_id, Some(requested - 1));
    Ok(())
}

#[test]
fn claim_only_returns_an_attempt_for_an_eligible_delivery() -> rusqlite::Result<()> {
    let db = database()?;
    let claim = |version, now| {
        ClaimDelivery::builder()
            .workweek_start("2026-12-07")
            .version(version)
            .updated_at(now)
            .build()
            .query_opt(&db)
            .map(|row| row.map(|r| r.attempts))
    };
    assert_eq!(claim(0, 100)?, None);
    db.execute(
        "UPDATE telegram_settings SET enabled=1, version=4 WHERE id=1",
        [],
    )?;
    assert_eq!(claim(3, 100)?, None);
    assert_eq!(claim(4, 100)?, Some(1));
    assert_eq!(claim(4, 100)?, None);
    db.execute(
        "UPDATE telegram_deliveries SET status='retry', next_attempt_at=200",
        [],
    )?;
    assert_eq!(claim(4, 199)?, None);
    assert_eq!(claim(4, 200)?, Some(2));
    Ok(())
}
