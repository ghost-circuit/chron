#!/usr/bin/env bash
set -euo pipefail

# Official Linux x86_64 release archives, verified before extracting a single binary.
destination="${1:?Provide a directory for the security tools}"
tmp="$(mktemp -d)"
trap 'rm -rf -- "$tmp"' EXIT
mkdir -p "$destination"

install_tool() {
    local url=$1 member=$2 digest=$3
    curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
        "https://github.com/$url" -o "$tmp/archive"
    printf '%s  %s\n' "$digest" "$tmp/archive" | sha256sum --check --status
    tar -xOzf "$tmp/archive" "$member" > "$tmp/binary"
    install -m 755 "$tmp/binary" "$destination/${member##*/}"
}

install_tool rustsec/rustsec/releases/download/cargo-audit/v0.23.0/cargo-audit-x86_64-unknown-linux-gnu-v0.23.0.tgz \
    cargo-audit-x86_64-unknown-linux-gnu-v0.23.0/cargo-audit \
    b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59
install_tool EmbarkStudios/cargo-deny/releases/download/0.22.3/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz \
    cargo-deny-0.22.3-x86_64-unknown-linux-musl/cargo-deny \
    f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c
install_tool gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz \
    gitleaks 551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
install_tool rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz \
    actionlint 8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8
install_tool zizmorcore/zizmor/releases/download/v1.33.1/zizmor-x86_64-unknown-linux-gnu.tar.gz \
    zizmor 3e6a301c7a820a2501915f5a9de8c0486da82bdec7965f068477538a98743d43
