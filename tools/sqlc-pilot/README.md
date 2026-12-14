# sqlc pilot for Chron

The pilot compiles generated Rust against Chron's locked rusqlite 0.43.0 and exercises two queries on an in-memory SQLite database. It uses the same SQL files that Chron embeds. Normal application and RPM builds only need those SQL files.

## Reproduce

Run these commands from the repository root with sqlc 1.31.1 on your path and Chron's Cargo dependencies cached. The first generation downloads the checksum-pinned WASM plugin. All generated files go under `target/sqlc-pilot/`. [sqlc release](https://github.com/sqlc-dev/sqlc/releases/tag/v1.31.1) · [Rust plugin release](https://github.com/tunamaguro/sqlc-gen-rust/releases/tag/v0.1.15)

```sh
sqlc generate -f tools/sqlc-pilot/sqlc.yaml
cp Cargo.toml Cargo.lock target/sqlc-pilot/
cp tools/sqlc-pilot/lib.rs target/sqlc-pilot/src/
cargo test --locked --offline --manifest-path target/sqlc-pilot/Cargo.toml --target-dir target --lib
```

## Findings

- **Completed entries.** The generated row represents an unassigned project correctly. The builder names the window's lower bound `ended_at` and its upper bound `started_at`. It types the optional project filter as `Option<f64>`. With two adjacent projects, filtering for ID `9007199254740993` returns the entries for `9007199254740992`. One test reproduces this and verifies that binding the same SQL parameter as an integer selects the requested project.
- **Workaround.** In a separate trial, writing the same predicate as `(e.project_id = ?3 OR ?3 IS NULL)` produced `project_id: Option<i64>`. The generated query then selected the large project ID exactly and still returned unassigned entries when the filter was absent.
- **Scheduler claim.** The generated `query_opt` returns the attempt count for a new claim and a due retry. Disabled settings, a stale configuration version, a duplicate claim, and an early retry all return `None`, as the scheduler requires.

Chron keeps the handwritten rusqlite bindings. They preserve integer project IDs, let the reports aggregate one row at a time, and already handle the claim's optional single result.
