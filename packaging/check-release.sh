#!/usr/bin/env bash
set -euo pipefail

script_dir="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
repo_root="$(git -C "$script_dir/.." rev-parse --show-toplevel)"

if ! command -v cargo-audit >/dev/null 2>&1; then
    printf 'cargo-audit 0.23 is required. Install it with:\n  cargo install cargo-audit --version 0.23.0 --locked\n' >&2
    exit 1
fi

version_output="$(cargo-audit --version)"
if [[ ! "$version_output" =~ (^|[[:space:]])0\.23(\.[0-9]+)?([[:space:]]|$) ]]; then
    printf 'cargo-audit 0.23 is required; found: %s\nInstall it with:\n  cargo install cargo-audit --version 0.23.0 --locked\n' \
        "$version_output" >&2
    exit 1
fi

cd "$repo_root"
exec cargo-audit audit --file "$repo_root/Cargo.lock" "$@"
