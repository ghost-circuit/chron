# Working on Chron

Chron is a local-first Rust time tracker for Linux. The GNOME launcher opens its browser UI on IPv4 loopback. The calendar, timer, projects, and reports work offline. Network access belongs to explicit Toggl Focus downloads, enabled Telegram recaps, and developer tooling.

## Source layout

- `src/cli.rs` handles commands, the database path, and desktop launch. `src/db/` owns SQLite migrations, entries, timers, projects, reporting, and backups.
- `src/toggl/` owns Focus downloads, archive validation, and transactional imports.
- `src/telegram/` owns the optional Telegram bot API transport and weekly recap scheduler. Keep Telegram access opt-in and credentials outside the SQLite database.
- `src/web.rs` and `src/web/` serve the loopback UI and JSON routes. Browser assets and Askama report templates in `static/` ship with the binary. Keep browser controls accessible by label or role for `tests/browser.mjs`.
- `packaging/` contains the desktop metadata, RPM spec, and build script. Update the source allowlist in `packaging/build-rpm.sh` when adding files needed to build or test the RPM.

## Data and reporting

- Store tracked and planned timestamps separately as UTC milliseconds. Use the browser timezone for Calendar and Reports date boundaries. Clip completed tracked intervals to those boundaries and preserve overlaps as distinct entries. Pomodoros use completed focus time in whole seconds and carry the remainder forward within the selected range by default. When changing date handling, check timestamp precision, leap seconds, and local days with clock changes.
- Preserve existing data across SQLite migrations, including active timers, imported links, and timestamp precision. Use organization, workspace, and source IDs for repeat imports. Preserve import previews, backups, and deletion markers.
- Use disposable databases for development, browser checks, and import previews. Keep personal SQLite files, exports, and API keys outside the checkout. Verify a backup before applying changes to an installed database.

## Verify and hand off

- Inspect the working tree, index, and recent commits before editing or resuming a task. Preserve existing work and use the current diff and check results to track progress.
- Run `make check`. Run `make test-browser` for UI changes and `make rpm` for packaging changes. The release audit uses `make audit`. See [README.md](README.md) for setup and command options.
- Report actual check coverage and any remaining gaps. Review the final change set before committing and follow the local review gate when it is active. Push only with explicit authorization.
