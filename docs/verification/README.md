# Verification guide

Start with the [0.1.4 release record](release-0.1.4.md) for the published installers. Use the individual records below for setup steps, test design and engine-specific results. Earlier candidates have separate results.

The records distinguish native runs from emulated desktops and simulated command responses. A pass in one of these environments only applies to the version, platform and workflow described.

| Record | Contents |
| --- | --- |
| [Release 0.1.4](release-0.1.4.md) | Windows startup fix, runtime resolution, installer checks and remaining limits. |
| [Release 0.1.3](release-0.1.3.md) | Contextual help, published guide, installer checks, upgrade coverage and open limits. |
| [Release 0.1.2](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.2) | Changes to browsing and editing, download checks and preview limits. |
| [Release 0.1.1](release-0.1.1.md) | Downloads, source checks, operating systems, scenario results and preview exceptions. |
| [User guide and workbench help](user-guide.md) | Engine and task screenshots, offline instructions, browser navigation and release labels. |
| [Engine compatibility](engine-compatibility.md) | Server versions exercised and the workflows each engine supports. |
| [First use, editing and navigation](desktop-usability.md) | The sample shop, Save cell and unfinished-work prompts, keyboard and screen reader checks, and the latest Linux results per engine. |
| [Known limits](limits.md) | Size bounds, unsupported cases and unverified platforms. |
| [Platforms and performance](release-candidate.md) | Earlier 0.1.0 candidate measurements and instructions for repeating the ten release scenarios. |
| [AI integrations](ai-integrations.md), [MCP permissions](mcp-permissions.md), [MCP grant lifetime](mcp-grant-lifecycle.md), [AI providers](ai-providers.md) | Which assistants, providers and MCP clients were exercised, and how grants and reviews were tested. |

## Workbench journeys

The [workbench journey review](workbench-journeys.md) covers the changes shipped in 0.1.1. Read it for the before-and-after counts, engine-specific paths, display sizes and remaining gaps.

## What CI runs

Every pull request and every push to `main` runs Rust formatting and Clippy, the workspace tests outside the desktop crate, and a check that the generated TypeScript contracts are current ([checks.yml](../../.github/workflows/checks.yml)). The same job starts the fixtures, runs the PostgreSQL driver, editor, table and CLI fixture tests, and probes MongoDB, Redis and Valkey. A second job checks Rust and frontend licenses, runs `pnpm audit` and tests the release scripts with synthetic inputs. The [native workflow](../../.github/workflows/native.yml) builds and launches the package on Linux, macOS and Windows, runs the workbench tests in Chromium, tests PostgreSQL profiles over TLS and SSH from the Debian package, and checks the license files in every installer. The [contributor checks](../../.github/workflows/contributor-checks.yml) scan new commits for secrets with Gitleaks, check DCO sign-offs, local Markdown links and the workflow files with actionlint, and test those checks against disposable commits. A change that touches only Markdown or community files skips the native package builds.

This describes what the workflows are set up to run. A workflow counts as evidence only after a successful run, and the other pages in this folder record only checks that were actually run.

## Repeat a check

Run commands from the repository root after [setting up a checkout](../../CONTRIBUTING.md#set-up-a-checkout). Database checks use [disposable fixtures](../../fixtures/README.md); many scripts start their own private container instead. The [scripts guide](../../scripts/README.md) explains the families of checks.

| Engine or area | Start with | Further checks |
| --- | --- | --- |
| PostgreSQL | `python3 scripts/check-postgres-tls.py --ssh --profiles` | `python3 scripts/postgres-versions.py` for 15 to 18. Fixture tests as in [CONTRIBUTING](../../CONTRIBUTING.md#use-the-database-fixtures). Schema, backup and import: `scripts/postgres_*_acceptance.py` with a package. |
| MySQL and MariaDB | `python3 scripts/check-mysql-table-native.py` | `check-mysql-{profile,catalog,editor}-native.py` and the `check-mysql-*-desktop.py` checks. |
| SQL Server | [Driver fixture](../../crates/sqlserver/README.md#disposable-x64-conformance) on an x64 Docker host | `python3 crates/sqlserver/tests/fixture.py --desktop` |
| SQLite | `cargo test --locked -p datastratum-sqlite -- --include-ignored` | `scripts/sqlite_*_acceptance.py` with a package. |
| DuckDB and Parquet | `cargo test --locked -p datastratum-duckdb -- --include-ignored` | Create the sample files with `uv run --no-project --python 3.13 --with duckdb==1.4.2 python scripts/fixtures/manage.py files --engine duckdb`. |
| MongoDB | `python3 scripts/check-mongo-browse.py --server 8.0` | `check-mongo-aggregation-native.py`, `check-mongo-edit-native.py`, `check-mongo-edit-desktop.py`. |
| Redis and Valkey | `python3 scripts/check-key-browser-native.py --engine redis` and `--engine valkey` | `check-key-{hash,profile,string-edit}-native.py` and the `check-key-*-desktop.py` checks. |
| Several connections and SSH | `python3 scripts/check-multi-connection-desktop.py` | `check-server-explorer.py`, `check-ssh-engines.py`. |
| Transfers | `python3 scripts/check-network-data-movement.py --help` | `scripts/fixtures/benchmark-data-movement.py` for timing. |
| Workspaces, jobs and CLI | `cargo test --locked -p datastratum-workspace` | `python3 apps/cli/tests/workspace_workflow.py` with the PostgreSQL fixture. |
| Sample shop and first use | `pnpm desktop:test shell profiles` | The [native Linux walkthrough](desktop-usability.md#native-linux-walkthrough) drives the real app with a temporary SQLite file. |
| Workbench screens | `pnpm desktop:build`, then `pnpm desktop:test --list` | Runs the renderer in Chromium against a simulated desktop bridge. |
| AI and MCP | `cargo test --locked -p datastratum-ai-provider` and `cargo test --locked -p datastratum-mcp-bridge` | `scripts/mcp_*.py` and `scripts/ai_*.py`; see the AI records above. |
| Packages | `python3 scripts/release/qualify.py --list` | [Platforms and performance](release-candidate.md) |

When you report a result, include the operating system and architecture, the engine version, the command and the outcome. Keep output synthetic: no real hosts, credentials or data.
