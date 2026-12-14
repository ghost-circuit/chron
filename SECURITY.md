# Security policy

## Report a vulnerability

Use [GitHub’s private reporting form](https://github.com/ghost-circuit/chron/security/advisories/new) to contact the maintainer. If the form is unavailable, ask for a private reporting channel in a new issue and omit the vulnerability details.

Include the Chron version or commit, Linux distribution, installation method, impact and steps to reproduce with fictional data. Keep reports private until a fix and disclosure have been coordinated. Never attach your database, time logs, exports, recovery key, API keys or bot token.

## Supported versions

Security fixes target `main` and the latest published stable release. The first release series is 0.1.x for Fedora 45 x86_64. Earlier builds and development snapshots have no separate maintenance branch.

## What Chron protects

- **Local access.** Chron listens on IPv4 loopback and assumes a trusted machine. The calendar API has no account login. Other local programs and users may be able to read or change entries while Chron runs. Keep the service off public networks and avoid forwarding its port.
- **Stored data.** New databases use ordinary SQLite. Optional SQLCipher encryption protects the database and journals at rest. Someone with access to the unlocked session may still read data or reveal the recovery key. Save the key separately. Old plaintext backups and exports remain readable.
- **Credentials.** Keep the desktop keyring locked when away. The Telegram token lives in a separate private file beside the database. The Toggl downloader reads a private key file or an environment variable. Rotate any exposed token with its provider.
- **Network use.** Focus downloads and Telegram setup or enabled recaps contact the respective providers. Telegram can see the chat and the reported project names and totals. The core calendar and reports work offline.

See the [backup and recovery instructions](README.md#database-and-backups) before moving or encrypting data.
