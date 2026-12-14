#!/usr/bin/env bash
set -euo pipefail

repo_root="$(git -C "$(dirname "${BASH_SOURCE[0]}")/.." rev-parse --show-toplevel)"
output_dir="${1:-$repo_root/target/rpm-dist}"

for executable in cargo git python3 rpmbuild; do
    command -v "$executable" >/dev/null || {
        printf 'Required command not found: %s\n' "$executable" >&2
        exit 1
    }
done

[[ -f "$repo_root/Cargo.lock" ]] || {
    printf 'Cargo.lock is required. Run cargo generate-lockfile first.\n' >&2
    exit 1
}

version="$(cargo read-manifest --manifest-path "$repo_root/Cargo.toml" | python3 -c 'import json,sys; print(json.load(sys.stdin)["version"])')"
source_date_epoch="$(git -C "$repo_root" log -1 --format=%ct)"
work_dir="$(mktemp -d)"
trap 'rm -rf "$work_dir"' EXIT
source_dir="$work_dir/snapshot"
rpm_topdir="$work_dir/rpmbuild"
mkdir -p "$source_dir" "$rpm_topdir/BUILD" "$rpm_topdir/BUILDROOT" "$rpm_topdir/RPMS" "$rpm_topdir/SOURCES" "$rpm_topdir/SPECS" "$rpm_topdir/SRPMS"

python3 - "$repo_root" "$source_dir" <<'PY'
from pathlib import Path
import stat
import shutil
import sys

root, snapshot = map(Path, sys.argv[1:])
allowed_files = [
    "Cargo.toml",
    "Cargo.lock",
    "askama.toml",
    "README.md",
    "docs/images/chron-calendar.png",
    "AGENTS.md",
    "CHANGELOG.md",
    "CONTRIBUTING.md",
    "SECURITY.md",
    "LICENSE",
    "src/main.rs",
    "src/cli.rs",
    "src/db.rs",
    "src/db/schema.rs",
    "src/db/encryption.rs",
    "src/db/keyring.rs",
    "src/db/locks.rs",
    "src/db/migrations/001_initial.sql",
    "src/db/migrations/002_project_color.sql",
    "src/db/migrations/003_telegram.sql",
    "src/db/queries/completed_entries.sql",
    "src/db/entries.rs",
    "src/db/projects.rs",
    "src/db/reports.rs",
    "src/db/tests.rs",
    "src/db/encryption_tests.rs",
    "src/toggl.rs",
    "src/toggl/archive.rs",
    "src/toggl/download.rs",
    "src/toggl/import.rs",
    "src/telegram.rs",
    "src/telegram/api.rs",
    "src/telegram/schedule.rs",
    "src/telegram/claim.sql",
    "src/telegram/tests.rs",
    "src/web.rs",
    "src/web/reports.rs",
    "src/web/telegram.rs",
    "src/web/tests.rs",
    "static/index.html",
    "static/app.css",
    "static/app.js",
    "static/theme.js",
    "static/report.html",
    "static/pomodoros.html",
    "tests/browser.mjs",
    "packaging/chron.desktop",
    "packaging/chron.service",
    "packaging/chron.spec",
    "packaging/chron.svg",
    "packaging/chron.metainfo.xml",
    "packaging/third-party-notices.py",
    "packaging/licenses/rsqlite-vfs-0.2.0.txt",
]
for path in allowed_files:
    relative = Path(path)
    source = root / relative
    if source.is_symlink():
        raise SystemExit(f"Refusing to include a symlink: {path}")
    if not source.is_file() or not stat.S_ISREG(source.lstat().st_mode):
        raise SystemExit(f"Required source file is missing or not regular: {path}")
    destination = snapshot / relative
    destination.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(source, destination, follow_symlinks=False)
PY

[[ -f "$source_dir/packaging/chron.spec" ]] || {
    printf 'Packaging files are missing from the source snapshot.\n' >&2
    exit 1
}

(
    cd "$source_dir"
    cargo vendor --locked --versioned-dirs vendor >/dev/null
    python3 packaging/third-party-notices.py > THIRD-PARTY-NOTICES.txt
)
mkdir -p "$source_dir/.cargo"
cat > "$source_dir/.cargo/config.toml" <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
EOF

tar --sort=name --mtime="@$source_date_epoch" --owner=0 --group=0 --numeric-owner \
    --transform="s,^snapshot,chron-$version," \
    -C "$work_dir" -czf "$rpm_topdir/SOURCES/chron-$version.tar.gz" snapshot
cp "$source_dir/packaging/chron.spec" "$rpm_topdir/SPECS/chron.spec"

SOURCE_DATE_EPOCH="$source_date_epoch" rpmbuild -ba --nodeps \
    --define "_topdir $rpm_topdir" \
    "$rpm_topdir/SPECS/chron.spec"

mkdir -p "$output_dir"
find "$rpm_topdir/RPMS" "$rpm_topdir/SRPMS" -type f \( -name '*.rpm' \) -exec cp -t "$output_dir" {} +
printf 'RPM packages written to %s\n' "$output_dir"
