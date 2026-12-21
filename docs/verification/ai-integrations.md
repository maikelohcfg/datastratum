# AI integrations verification

December 16, 2026 · macOS 27.3 arm64 · Rust 1.96.1 · Node 24.21.0 · pnpm 9.15.0. See the [operator guide](../ai-integrations.md), [design decision](../adr/0024-ai-integrations.md) and [companion reference](../../crates/mcp-bridge/README.md).

## Client coverage

- The installed Codex CLI 0.159.2 ran with a temporary home, its local app server, a loopback model endpoint and the built STDIO companion. The acceptance runner invoked MCP tools directly. No model chose the tools. The desktop command tests used a Tauri test runtime and the real local IPC service. The initial context had no shared databases. The client received the selected PostgreSQL object, paged its structural definition, requested a draft, observed the operator’s refusal and lost access on revocation. The original PostgreSQL column grant still returned its reviewed payload. Independent source hashes matched.
- Separate Codex runs covered the four previously reviewed catalog responses, a single authorized row page, a plan estimate and its unsent editor, saved-schema comparison and opening the seven-step migration review. The staging fixture exercised one approved cell change, a conflict, an uncertain commit and preservation of declined and revoked rows. A separate signed client exercised metadata reconnect, revocation and expiry across process restarts.
- These Codex runs were not repeated after the client, SQL, catalog, row, query, change and comparison revokes and **Revoke remembered access** were changed to answer nothing (December 20, 2026). Each run pairs through the native code window, which has to be shown on screen. The catalog run's changed revoke assertion in `mcp_row_integration.rs` has not run.
- Codex CLI 0.159.2 and Claude Code 2.1.312 accepted the generated add and remove commands in private temporary homes. Paths with spaces and apostrophes reached the client as distinct, exact arguments. The Claude Code check covered registration only.
- The packaged macOS debug app also ran with Codex through the native workbench. The manual setup check used the displayed generic JSON, paired, verified an empty list of databases and revoked the client. The guided check installed the reviewed entry in an isolated Codex home, verified a fresh session context in the app, revoked the client and removed the entry. The fixture's unrelated settings survived both edits.
- A third packaged run opened a two-table SQLite file read-only through the native file picker. The workbench granted access to one table's schema. Codex listed that table and read its column names, received a refusal for the withheld table and lost access through the original handle when the operator revoked the grant. The client remained paired until separately revoked. The file contents stayed byte-for-byte identical.
- The browser exercised setup instructions and configuration previews with synthetic paths. Native tests covered Codex TOML and JSON entry edits, refusal of ambiguous or changed files, review ownership and clean removal. Claude Desktop, Cursor, VS Code and generic clients were not launched.

## Native fixtures

The server tests used project-owned loopback containers. The access runner exercised the saved connection, selected database and authenticated desktop companion interface. It checked empty discovery before consent, the selected database in the response, absence of unrelated databases, request handling and loss of authority on disconnect. For engines with SQL it also checked that the result stayed private until its separate release. Fixture data and generated credentials remain outside source control.

The TLS companion suites passed on PostgreSQL 16.16, MySQL 8.4.13 and MariaDB 11.4.8. The fixtures verified login checks, native refusals, the result review boundary, revocation during execution, unchanged data checksums and no remaining fixture sessions. They now assert that disconnecting ends the grant, that reconnecting leaves the original handle invalid and that a new review can issue a different handle. A previously blocked MySQL account again gets its specific eligibility error. A separate PostgreSQL fixture verified that the desktop withheld a prepared response after the native role lost privileges and after a table was replaced with a new one with identical columns.

| Engine | Exercised here |
| --- | --- |
| PostgreSQL 16.16 | Scoped discovery and SQL, compare and draft handoff, catalog reads under both the saved login and the metadata role. The restricted read transaction accepted the reviewed identity and refused a different login or simulated server identity. Index counters excluded private columns. Monitoring returned an explicit denial before the disposable metadata role received stats access. After that grant, a real advisory-lock wait reported one blocker without exposing process IDs or query text. |
| MySQL 8.4.13 | Server selection, catalog reads, reviewed SQL and unsent draft. |
| MariaDB 11.4.8 and 11.6.2 | Server selection and reviewed SQL on 11.4.8. Driver metadata and native structural reads on 11.6.2. |
| SQLite 3.54.1, bundled | Temporary file with an exact open handle. Scope and SQL review, withheld rows, release and retirement of the linked grant. |
| MongoDB 8.0.20 | Collection access on separate fixtures with and without authentication. |
| Redis 7.4.12 and Valkey 8.1.3 | Logical database and keyspace metadata. No key values shared. |
| SQL Server | Rust query and contract checks plus synthetic browser coverage. A live SQL Server run needs the separately provisioned x64 fixture. |

The PostgreSQL regression first reproduced the disclosure of an expression index name to a login that lacked access to the underlying column. Both the index listing and the usage report now withhold private keys, included columns, expressions and partial predicates. Positive cases still return index metadata on a fully visible table without exposing expression or predicate text.

The browser tests covered all 78 named suites in groups on Chromium 159.0.8154.107, using the production frontend and a synthetic native bridge. They included connection selection while the tab is open, distinct identifiers with embedded dots, same-named databases, stale reviews, operation choices by engine, incoming requests, narrow layouts, keyboard navigation and revoking a request while it is open. Two harness corrections covered the last virtualized MariaDB catalog page and the empty assistant inbox used by Query Builder. Neither changed the database or query logic.

The macOS run exposed a lost first click when the desktop needed a new workspace to open AI integrations. The workbench now waits for the initial native context before consuming the command. The regression test deliberately holds that response, releases it and returns to the same setup tab after visiting the SQLite connection. It also checks the assistant status and the navigation label with a pending badge at two window widths.

## Reproduce the focused checks

Follow [the development setup](../../CONTRIBUTING.md#run-the-checks) and [fixture prerequisites](../../fixtures/README.md). Only run the macOS client checks on a host with local Codex and access to its own disposable pairing prompt. The commands below use ephemeral data. The staging test changes only its dedicated fixture.

```sh
pnpm desktop:build
pnpm desktop:test mcp-clients mcp-sql assistant-inbox assistant-engines ai-access ai-native-choices
pnpm desktop:test mcp-comparison mcp-rows mcp-query mcp-change mcp-catalog
python3 scripts/check-ai-catalog.py
python3 scripts/check-server-explorer.py --ai
python3 scripts/mcp_codex_acceptance.py
python3 scripts/mcp_catalog_codex.py
python3 scripts/mcp_row_read_codex.py
python3 scripts/mcp_row_read_codex.py --query-plan
python3 scripts/mcp_change_codex.py
python3 scripts/mcp_comparison_codex.py
python3 scripts/mcp_sql_acceptance.py
python3 scripts/mcp_sql_acceptance_mysql.py
python3 scripts/mcp_reconnect_acceptance.py
python3 scripts/mcp_held_privilege.py
pnpm tauri build --debug --bundles app --ci -- --locked --offline
app=target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
python3 scripts/macos_mcp_desktop.py "$app"
python3 scripts/macos_mcp_desktop.py --guided-codex "$app"
python3 scripts/macos_mcp_desktop.py --sqlite-codex "$app"
```

## Build and coverage limits

The non-desktop workspace ran 406 tests successfully and skipped 158 opt-in cases. The desktop binary ran 206 tests successfully with 49 ignored. With fixture support enabled it ran 209 tests successfully with 130 ignored. The latter two counts overlap. Both bindings checks, the required non-desktop Clippy command, the frontend production build, Cargo dependency checks against the local advisory database, the Rust notice check and the 18-package runtime frontend license inventory passed. The full browser suite uses a test bridge and cannot establish platform packaging or live engine support.

The dependency audit reported one high and one moderate advisory on the pre-existing frontend lockfile. The high advisory was reported through Monaco 0.58.0 and DOMPurify 3.4.17. An additional desktop Clippy run with all warnings denied found four existing diagnostics in data movement, profiles, the SQL Server grid and table commands. The required workspace Clippy command excludes the desktop. No Windows, Linux, Intel macOS, live SQL Server or remote model run is claimed.
