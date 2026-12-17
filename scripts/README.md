# Scripts

Run every script from the repository root. Most Python scripts take `--help` and describe their inputs in the first lines of the file. Start with [the checks in CONTRIBUTING](../CONTRIBUTING.md#run-the-checks); the scripts below go further and need Docker, a built binary or an installed package.

Use only the project fixtures. Some checks change tables, replace files or stop a server to observe recovery. Read [the fixture guide](../fixtures/README.md) first and keep fixture credentials and generated files out of issues and commits. The [verification guide](../docs/verification/README.md) says which check covers which engine and workflow.

## Checks without a database server

| Script | Purpose |
| --- | --- |
| [`ci/check-doc-links.py`](ci/check-doc-links.py) | Checks local Markdown links, images and headings. It does not contact external sites. |
| [`ci/test-contributor-checks.sh`](ci/test-contributor-checks.sh) | Runs the sign-off and secret-scan checks against disposable Git histories. Use the Gitleaks version pinned in the [contributor checks workflow](../.github/workflows/contributor-checks.yml). |
| [`ci/test-release-scripts.sh`](ci/test-release-scripts.sh) | Tests the release and version scripts against disposable inputs. |
| `pnpm desktop:build`, then `pnpm desktop:test <group>` | Drives the built renderer in Chromium with a simulated desktop bridge. `pnpm desktop:test --list` lists the groups. |

The [sample shop walkthrough and 20-table copy](../docs/verification/desktop-usability.md#native-linux-walkthrough) run the real Linux app with temporary SQLite files.

## Build and development helpers

| Script | Purpose | Used by |
| --- | --- | --- |
| [`tauri.mjs`](tauri.mjs) | Runs the Tauri CLI after staging the CLI and MCP companion binaries for the target. | `pnpm tauri` |
| [`prepare_duckdb.py`](prepare_duckdb.py) | Prepares the checksum-pinned DuckDB C library for compiling and packaging. | Desktop builds |
| [`generate-brand-icons.mjs`](generate-brand-icons.mjs) | Regenerates the app icons from the logo. See [brand](../docs/brand.md). | Manual |
| [`check-frontend-licenses.mjs`](check-frontend-licenses.mjs) | Checks the licenses of runtime frontend packages. | CI dependencies job |
| [`package-evidence.py`](package-evidence.py) | Writes the SHA-256 and SPDX inventory of an installer. | CI and [RELEASING.md](../RELEASING.md) |

## Fixtures and shared helpers

[`fixtures/manage.py`](fixtures/manage.py) starts, seeds, verifies and removes the Docker Compose fixtures. `down` stops this checkout's services and keeps their data; `reset` deletes the fixture volumes and asks for confirmation. CI uses it for every database job. The other files in [`fixtures/`](fixtures) start private engine containers with their own certificates for individual checks. [`postgres_desktop_fixture.py`](postgres_desktop_fixture.py) does the same for PostgreSQL and is imported by many tests. [`fixtures/benchmark-data-movement.py`](fixtures/benchmark-data-movement.py) measures large transfers.

## Driver and desktop command checks

These start private servers and run ignored Rust tests or the CLI against them. They need Docker but no installed package.

| Pattern | What it covers |
| --- | --- |
| [`check-postgres-tls.py`](check-postgres-tls.py) | PostgreSQL TLS, SSH routes, saved profiles and backups. CI runs it in the native Linux job. |
| `check-<engine>-…-native.py` | Engine drivers on every pinned server version: MySQL and MariaDB, MongoDB, Redis and Valkey. Example: `python3 scripts/check-key-browser-native.py --engine valkey`. |
| `check-<engine>-…-desktop.py` | The same workflows through the desktop's Rust commands. |
| [`check-server-explorer.py`](check-server-explorer.py), [`check-multi-connection-desktop.py`](check-multi-connection-desktop.py) | Server profiles, database switching and several open connections. |
| [`check-ssh-engines.py`](check-ssh-engines.py) | SSH routes for every engine that supports them. |
| [`check-network-data-movement.py`](check-network-data-movement.py) | Transfers between PostgreSQL and the MySQL family. |
| [`check-mongo-browse.py`](check-mongo-browse.py) | MongoDB browsing through the CLI and desktop commands. |
| [`postgres-versions.py`](postgres-versions.py) | The SQL editor and CLI on PostgreSQL 15 to 18. |
| [`check-ai-catalog.py`](check-ai-catalog.py), `ai_*.py`, `mcp_*.py`, [`index_proposal_authority.py`](index_proposal_authority.py) | Assistant context, MCP grants, restricted SQL and reviewed proposals. |

## Packaged app checks

These drive an installed or extracted package and confirm the result with an independent database read.

- Linux: `*_acceptance.py`, `debian_*.py` and `linux_*.py` run the Debian package in a container with Xvfb and AT-SPI, using the harnesses in [`infrastructure/linux-smoke`](../infrastructure/linux-smoke/README.md).
- macOS: `mac_*.py` and `macos_*.py` drive a mounted DMG with the Objective-C accessibility drivers `macos-*.m`, compiled on demand by [`macos-sql-ui.sh`](macos-sql-ui.sh) or by the Python script. They need a logged-in desktop session. [`local_database_package.py`](local_database_package.py) picks `macos-<engine>-<workflow>-ui.m` by name, so keep that naming.
- Windows: [`inspect-windows-package.py`](inspect-windows-package.py) extracts an NSIS installer and checks its contents on any host with 7-Zip. The native Windows job in CI installs and launches it.

## Release

[`release/`](release) builds candidates, checks notices and licenses, and records platform qualification. [`release/qualify.py`](release/qualify.py) maps each release check to one of the scripts above. Start with [RELEASING.md](../RELEASING.md).

## Adding a check

Link a new check from the workflow, guide or record that uses it. Document its inputs and cleanup, keep output examples synthetic, and report the operating system, engine version, command and result when you share evidence.
