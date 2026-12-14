# Contributing to Chron

Use the [Fedora setup instructions](README.md#try-it-from-source) and read [the source layout](AGENTS.md). Work on a branch and use disposable data. Keep personal databases, screenshots of private data, tokens and exports outside the checkout.

## Verify a change

Run the following from the checkout. On Fedora 45, the browser tests use Node.js 20 or newer and Chromium.

```bash
sudo dnf install rustfmt clippy nodejs npm chromium
npm ci --prefix tests --ignore-scripts
make check
CHROME_EXECUTABLE="$(command -v chromium-browser || command -v chromium)" make test-browser
```

`make check` checks formatting, Clippy, Rust tests and Git whitespace. `make test-browser` starts a loopback server with a temporary database and removes it on exit. Set `PLAYWRIGHT_MODULE` or `CHROME_EXECUTABLE` to use an existing installation.

## Security checks

On x86_64 Linux, the installer downloads versioned security tools into the specified directory and verifies each archive’s SHA-256 digest before extracting the binary.

```bash
sudo dnf install curl tar gzip python3 dbus-daemon glib2 gnome-keyring
packaging/install-security-tools.sh target/security-tools
export PATH="$PWD/target/security-tools:$PATH"
make security
```

Stage the files you want scanned before running `make security`. Gitleaks checks the complete Git index. CI also scans the history reachable from the checked-out commit. The remaining checks run against the working tree.

- `make audit` uses cargo-audit 0.23 and fetches RustSec data. To use a cached database, run `make audit AUDIT_FLAGS='--no-fetch --db PATH'`. Review maintenance warnings even when the audit passes.
- Cargo Deny checks licenses and dependency sources. Review any new license and include its notices in the RPMs. Actionlint and zizmor check the workflows.
- `make test-keyring` runs the concurrent recovery test in an isolated session with its own temporary home and GNOME Keyring. Always use this target for that test.

## Pull requests

Explain the user-visible change and list the checks you ran and any gaps. Include a regression test for a bug fix. For UI changes, include a screenshot with fictional data. Report security issues [privately](SECURITY.md).

## Packages and releases

Run `make rpm` on Fedora 45 after installing the [RPM build dependencies](README.md#try-it-from-source). The build vendors locked dependencies, gathers third-party notices, then builds and tests offline. Preload Cargo’s cache for a fully offline build. Set `RPM_OUT` to choose a fresh output directory.

Before enabling releases, restrict creation of `v*` tags to maintainers, prevent tag changes and deletions, and restrict the `release` environment to those tags. Require the Rust and browser, security and Fedora RPM checks on `main`. Enable Dependabot alerts and security updates, secret scanning, push protection, private vulnerability reporting and CodeQL for Rust and JavaScript where available.

For a release, align the Cargo version, lockfile, RPM spec and [changelog](CHANGELOG.md). Tag the reviewed tip of `main` as `vX.Y.Z`. Only a protected tag with passing checks can create a draft. Inspect the release notes, x86_64 RPM, source RPM and `SHA256SUMS` before publishing manually. A rerun refuses to overwrite an existing release or draft.
