#!/usr/bin/env bash
set -euo pipefail

tag="${1:?Expected release tag}"
rpms="${2:?Expected RPM output directory}"
out="${3:?Expected new staging directory}"
version="$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml", "rb"))["package"]["version"])')"
if [[ ! $tag =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ || $tag != "v$version" ]]; then
    echo "Release tag must match the Cargo version v$version" >&2
    exit 1
fi
head="$(git rev-parse HEAD)"
if [[ $(git rev-parse --verify "refs/tags/$tag^{commit}") != "$head" ||
      $(git rev-parse --verify refs/remotes/origin/main) != "$head" ]]; then
    echo "Release tag and checkout must match origin/main" >&2
    exit 1
fi

package="$(rpmspec -q --srpm --qf '%{NAME}-%{VERSION}-%{RELEASE}' packaging/chron.spec)"
[[ $package == "chron-$version-"* && $package =~ -[0-9]+\.fc45$ ]] || {
    echo "Unexpected Fedora package for $tag: $package" >&2
    exit 1
}
binary="$package.x86_64.rpm"
source="$package.src.rpm"
metadata='%{NAME}-%{VERSION}-%{RELEASE}'
if [[ $(rpm -qp --qf "$metadata %{ARCH} %{SOURCERPM}" "$rpms/$binary") != "$package x86_64 $source" ||
      $(rpm -qp --qf "$metadata %{SOURCEPACKAGE}" "$rpms/$source") != "$package 1" ]]; then
    echo "RPM metadata does not match the release" >&2
    exit 1
fi
# The build produces unsigned RPMs. Verify both payloads before hashing the files.
rpmkeys --checksig --nosignature "$rpms/$binary" "$rpms/$source"

mkdir "$out"
cp "$rpms/$binary" "$rpms/$source" CHANGELOG.md "$out/"
cd "$out"
sha256sum "$binary" "$source" > SHA256SUMS
