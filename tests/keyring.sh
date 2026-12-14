#!/usr/bin/env bash
set -euo pipefail

# Build before isolating HOME so Cargo can use the developer's normal cache.
binary="$("$@" --no-run --message-format=json | python3 -c '
import json, sys
binary, = (event["executable"] for event in map(json.loads, sys.stdin)
           if event.get("executable") and event["profile"]["test"])
print(binary)
')"
test_name=db::keyring::tests::concurrent_recovery_creates_one_keyring_item
"$binary" --list --ignored | grep -Fx "$test_name: test"

home="$(mktemp -d)"
trap 'rm -rf -- "$home"' EXIT
mkdir -m 700 "$home/run"
env -i PATH="$PATH" HOME="$home" XDG_RUNTIME_DIR="$home/run" \
    dbus-run-session -- bash -eu -s -- "$binary" "$test_name" <<'SESSION'
printf %s disposable | gnome-keyring-daemon --foreground --unlock \
    --components=secrets --control-directory="$XDG_RUNTIME_DIR/keyring" &
pid=$!
trap 'kill "$pid" 2>/dev/null || :; wait "$pid" 2>/dev/null || :' EXIT
gdbus wait --session --timeout 10 org.freedesktop.secrets
kill -0 "$pid"
timeout 30s "$1" --ignored --exact "$2"
SESSION
