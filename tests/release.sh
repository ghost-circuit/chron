#!/usr/bin/env bash
set -euo pipefail

rpms="$(realpath "$1")"
prepare="$PWD/packaging/release.sh"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT

# Keep every test ref in a temporary repository, even on a tagged checkout.
git clone -q --no-tags --no-checkout --shared . "$tmp/repo"
mkdir "$tmp/repo/packaging"
cp Cargo.toml CHANGELOG.md "$tmp/repo/"
cp packaging/chron.spec "$tmp/repo/packaging/"
cd "$tmp/repo"
tag="v$(rpmspec -q --srpm --qf '%{VERSION}' packaging/chron.spec)"
git update-ref refs/remotes/origin/main HEAD
git update-ref "refs/tags/$tag" HEAD

reject() {
    if "$prepare" "$1" "$2" "$tmp/rejected" >"$tmp/log" 2>&1; then
        echo "Unexpectedly accepted $1 from $2" >&2
        exit 1
    fi
    grep -F "$3" "$tmp/log"
}

"$prepare" "$tag" "$rpms" "$tmp/assets"
(cd "$tmp/assets" && sha256sum --strict --check SHA256SUMS)
reject "$tag.1" "$rpms" "must match the Cargo version"
mkdir "$tmp/empty"
reject "$tag" "$tmp/empty" "RPM metadata does not match"
git update-ref -d refs/remotes/origin/main
reject "$tag" "$rpms" "must match origin/main"
