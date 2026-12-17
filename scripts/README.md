# Choosing a check

Run commands from the repository root. Start with [the development setup](../CONTRIBUTING.md#run-the-checks) and [the verification guide](../docs/verification/README.md). The guide links to the fixture versions and expected results for each workflow.

## Without a database server

| Change | Check | What it exercises |
| --- | --- | --- |
| Multiple tables | [SQLite transfer walkthrough](../docs/verification/desktop-usability.md#copy-20-tables-between-two-files) | File selection, duplicate keys, excluded tables, review and independent readback in Linux. |
| Documentation | `python3 scripts/ci/check-doc-links.py` | Local Markdown links, images and headings. It does not contact external sites. |
| Contribution rules | `bash scripts/ci/test-contributor-checks.sh` | Disposable Git histories, sign-offs and redaction. Use the Gitleaks version in [Contributor checks](../.github/workflows/contributor-checks.yml). |
| Start screen or navigation | `pnpm desktop:build` followed by `pnpm desktop:test shell multi-connection` | The [Chromium runner](../apps/desktop/scripts/workbench-browser.mjs) drives a built renderer with a simulated desktop bridge. `pnpm desktop:test --list` lists the other groups. |
| Native first use and transfers | [Sample shop](../docs/verification/desktop-usability.md#native-linux-walkthrough) and [20-table copy](../docs/verification/desktop-usability.md#copy-20-tables-between-two-files) | Run the Linux app with temporary SQLite files and independently check the saved rows. Use a private display because both tests use the keyboard and clipboard. |
| Frontend dependencies | `pnpm licenses list --prod --json \| node scripts/check-frontend-licenses.mjs` | Runtime license policy. The [dependency job](../.github/workflows/checks.yml) also checks the Rust bundle. |

Use `pnpm tauri dev` for the app. The [launcher](tauri.mjs) stages the CLI and MCP binaries for the target. The [DuckDB helper](prepare_duckdb.py) prepares the native runtime. The [desktop guide](../apps/desktop/README.md) describes the prerequisites.

## With disposable data

Read [the fixture guide](../fixtures/README.md) before running a server check. Use only the project fixtures. Some checks change tables, replace test files or stop a server to observe recovery. Keep fixture credentials and generated files out of issues and commits.

| What you need to verify | Where to start |
| --- | --- |
| Start and seed the local services | [Fixture manager](fixtures/manage.py). `down` stops this checkout’s services and retains their data. `reset` deletes fixture volumes and requires explicit confirmation. |
| Connect to a server or switch databases | [Server Explorer](check-server-explorer.py) and [multiple connections](check-multi-connection-desktop.py). The latter observes sessions on both PostgreSQL targets and MySQL while a SQLite file is open. |
| Test transport and server identity | [PostgreSQL TLS](check-postgres-tls.py) and [SSH routing](check-ssh-engines.py). See [engine-specific steps](../docs/verification/ssh-all-engines.md). |
| Check a driver or the desktop | Compare the [MySQL and MariaDB native checks](check-mysql-table-native.py) with the [desktop checks](check-mysql-table-desktop.py). For another engine, use its row in the [verification guide](../docs/verification/README.md). |
| Move data | [PostgreSQL and MySQL-family transfers](check-network-data-movement.py) and the separate [Insert missing benchmark](fixtures/benchmark-data-movement.py). Use the fixture and binary named in each script. |
| Check a packaged window | [Linux UI harnesses](../infrastructure/linux-smoke) and the platform steps in [Native desktop](../.github/workflows/native.yml). The macOS UI sources in this directory need a Mac and a desktop session. |

## Release checks

Start with [the release instructions](../RELEASING.md) and [qualification record](../docs/verification/release-candidate.md). The [candidate builder](release/candidate.py) targets an Apple Silicon build host. The [notice checker](release/notices.py) inspects a package and the [qualification runner](release/qualify.py) records a specific exercise. Inspecting an archive, launching its contents and installing it on a target operating system cover different behaviors.

For a new check, link it from the relevant workflow, document its inputs and cleanup, and report the operating system, engine version, command and result. Keep output examples synthetic.
