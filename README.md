# Chron

Chron is a personal time tracker for Linux. Start a timer, plan your week and see where your time went. Your entries stay in a local SQLite database, and daily tracking works offline without an account.

![Chron’s weekly calendar with a running timer, project percentages and planned weekend activities](docs/images/chron-calendar.png)

- Track time by project, edit past entries and drag across the calendar to plan work.
- Compare daily totals, project shares and completed Pomodoros.
- Back up your database and optionally encrypt it with SQLCipher.
- Import a Toggl Focus archive or opt in to a weekly Telegram recap.

## Install on Fedora 45

For x86_64, download the binary RPM and `SHA256SUMS` from the same [GitHub release](https://github.com/ghost-circuit/chron/releases). The RPMs are unsigned. The checksum lets you check that the download matches the release. Run these commands in the download directory for version 0.1.0.

```bash
package=chron-0.1.0-8.fc45.x86_64.rpm
sha256sum "$package" | grep -Fxf SHA256SUMS && sudo dnf install "./$package"
```

Open **Chron** from the GNOME app grid or run `/usr/bin/chron open`. The launcher opens your browser at `http://127.0.0.1:54876`. Pick a project or leave it unassigned and click **Start timer**.

### Try it from source

If there is no release yet, build from a Git checkout. On Fedora 45, install the build dependencies and start a development instance.

```bash
sudo dnf install git make cargo rust gcc openssl-devel
git clone https://github.com/ghost-circuit/chron.git
cd chron
make run
```

Visit [127.0.0.1:54877](http://127.0.0.1:54877). Press Ctrl+C in the terminal to stop. **The trial database is disposable.** It lives in `target/chron-dev.sqlite3`, separate from the installed app, and `cargo clean` removes it. Set `DEV_DB` or `DEV_PORT` to choose a different database or loopback port.

For a desktop installation from source, run these commands in the checkout.

```bash
sudo dnf install gzip python3 redhat-rpm-config rpm-build systemd-rpm-macros tar
make rpm
sudo dnf install ./target/rpm-dist/chron-0.1.0-8.fc45.x86_64.rpm
```

Chron requires Rust 1.89 or newer. The default build bundles SQLCipher. Building with `--no-default-features` requires the system SQLCipher development package.

### Desktop startup

With the default port and database, the launcher starts or reuses a systemd user service. Stop any standalone server using that port before starting the service. Explicitly serving Chron or opening it with a different database or port starts a standalone server.

To start Chron in the background at each graphical login without opening a browser, run this once after installing the RPM.

```bash
systemctl --user enable --now chron.service
```

Chron stops at logout. Encrypted databases need an unlocked desktop keyring. If the keyring was locked at login, unlock it and run `systemctl --user start chron.service`. To turn off automatic startup, run `systemctl --user disable chron.service`.

An RPM upgrade or reinstall restarts the service if it is running. Active timers keep their start time in SQLite. Refresh open browser tabs to load updated browser assets.

## Calendar and Pomodoros

Start the timer to track work now. While it runs, click **Edit** in the timer bar or open the live calendar entry. Change the description, project, task, billable status, start time or planned times. Leave the tracked **End** blank and choose **Save entry** to keep the timer running. Entering an end time finishes the entry.

You can also choose a project or **No project** directly in the timer bar to reassign the whole entry, including time already tracked.

Click an empty calendar slot to enter completed time or plan a future block. On desktop, drag within a day to select a range. Choose **Day**, **Workweek**, or **Week** and use the project filter to narrow the view. Calendar and Reports use the browser timezone. **Projects → Edit → Automatic** uses a saved Toggl color when available.

While a timer runs, today's tracked total updates every second. **Share of tracked time** above the calendar includes the running timer and shows each project's percentage of tracked time in the visible period. An overnight timer counts toward each day only for the time spent on that day. Unassigned time appears under **No project**. Selecting one project shows its percentage of the same total.

Click **Pomodoros** in the Calendar toolbar to see focus time, completed 25-minute Pomodoros, and carry for each visible day. The breakdown uses the Calendar project filter and carries leftover time forward within the visible period. Choose **Day** before opening the breakdown to see only that date.

Under **Reports → Pomodoros**, select up to 366 days and optionally change the session length or turn on **Reset carry each day**. Choose a focus project to exclude breaks tracked under a separate project. Pomodoros and Reports count completed tracked time.

Under **Reports → Time by project**, choose the **From** and **To** dates and click **Export CSV** to download the completed entries in that range. Entries that cross the range edges are clipped to it, as in the report. Each duration is rounded down to whole seconds, so their sum can be slightly below the report total. Text that a spreadsheet would run as a formula gets a leading apostrophe.

## Privacy and optional connections

Chron serves its interface on IPv4 loopback. Use it on a trusted computer. Tracking, reports, backups and local imports need no network connection. A requested Focus download contacts Toggl. Telegram setup contacts Telegram, and enabled recaps send time totals and project names to the selected chat. See the [security policy](SECURITY.md) for the limits of local access and encryption.

### Weekly Telegram recap

In **Settings → Telegram**, connect a dedicated bot by pasting its token, opening the bot from Chron, and pressing **Start** in the private chat. Return to Chron to check and confirm the chat, choose the timezone and delivery schedule, then enable recaps. Chron starts paused and sends nothing until you enable it. If the bot already has a webhook, Chron reports the conflict without changing it.

The default recap arrives Saturday at 09:00 in the selected timezone and covers completed time from Monday through Friday. Empty weeks are skipped. Chron reports the total and time per project. If the app was closed or the computer was asleep, Chron sends the latest missed recap when the server starts again. Check the delivery status in Settings if Telegram rejects a recap or its acceptance is uncertain.

Chron stores the bot token in a private `0600` file next to the database, separate from SQLite, so database backups do not contain it. Use a dedicated bot and keep its token private.

## Database and backups

The installed app uses `${XDG_DATA_HOME:-$HOME/.local/share}/chron/chron.sqlite3`. New databases are ordinary SQLite files unless you enable encryption.

### Encrypt an existing database

Chron can encrypt an existing database with SQLCipher. It generates a random database key, saves it in your desktop's Secret Service keyring, and displays the recovery key during setup. Save the recovery key somewhere separate from the database before confirming the conversion. Chron needs the keyring unlocked to open the encrypted database.

Stop Chron and any foreground server using the database before conversion. First create and verify a backup. Then run `chron encrypt` for the installed database, or pass `--database PATH` before the command to select another existing Chron database.

```bash
systemctl --user stop chron.service
chron backup "$HOME/chron-before-encryption.sqlite3"
chron restore "$HOME/chron-before-encryption.sqlite3" "$HOME/chron-backup-check.sqlite3"
chron encrypt
```

Afterward, open Chron normally. The app reads the key from the unlocked desktop keyring. If the keyring is unavailable or locked, unlock it and start Chron again. Repeating `chron encrypt` verifies that the encrypted database opens. The two safety copies above and any earlier exports still contain plaintext. Keep them on protected storage.

To view or print another copy, open **Settings → Database encryption → Show recovery key** in a local browser running under the same Linux account as Chron. The desktop keyring must be unlocked.

To restore access after moving the database to a new desktop account or reinstalling Linux, run `chron recover-key`. Chron prompts for the recovery key without echoing it, checks that it unlocks the selected database, and saves it in the current desktop keyring.

Encryption protects the database file and its SQLite journal or WAL data while they are on disk. Chron can read your entries while it is running and unlocked. Keep the recovery key private. Losing both the database keyring item and its recovery key makes the database unreadable.

### Database backups

Keep backups in a private directory. Use a new file path for each backup and restore. Backups made from an encrypted Chron database are encrypted with the database key.

```bash
backup_dir=$(mktemp -d "$HOME/chron-backup.XXXXXX")
chron backup "$backup_dir/chron.sqlite3"
chron restore "$backup_dir/chron.sqlite3" "$backup_dir/restored.sqlite3"
chron --database "$backup_dir/restored.sqlite3" serve --port 54878
```

## Import from Toggl Focus

Take the organization and workspace IDs from your Focus calendar URL. Choose the inclusive UTC dates to migrate and a private archive path outside the checkout. Downloading requires a Focus API key in a `0600` file. If you use `TOGGL_FOCUS_API_KEY` instead, omit `--key-file`. Preview and import use the saved archive offline. [Toggl Focus API authentication](https://engineering.toggl.com/docs/focus/start/authentication/)

```bash
mkdir -p -m 700 "$HOME/chron-import"
archive="$HOME/chron-import/focus-workspace.json"
chron toggl-download --archive "$archive" \
  --organization ORGANIZATION_ID --workspace WORKSPACE_ID \
  --from YYYY-MM-DD --through YYYY-MM-DD --key-file "$HOME/.config/chron/toggl-focus-key"

preview_dir=$(mktemp -d)
chron --database "$preview_dir/chron.sqlite3" toggl-import --archive "$archive"
chron --database "$preview_dir/chron.sqlite3" toggl-import --archive "$archive" --apply
```

Re-run the same download command to resume from the last saved batch. Reconcile the preview against your expected entry counts and elapsed totals. Then run `chron toggl-import --archive "$archive" --apply` to import into the installed database. Chron backs up an existing database before applying and skips source records already imported.

Keep the private archive to retain the original source records. Each archive covers the requesting user's accessible entries in one Focus workspace. Some accounts reject the draft-task request with HTTP 403, which interrupts the download. Toggl Track uses a separate API.

## Development

Run `make help` for available commands. The [contributing guide](CONTRIBUTING.md) covers Rust, browser and security checks, packaging and the release process.

[Release notes](CHANGELOG.md) · [MIT license](https://github.com/ghost-circuit/chron/blob/main/LICENSE)
