# MCP permission checks

For the subsequent duration, reconnect and privileged-login checks, see [MCP grant lifecycle](mcp-grant-lifecycle.md).

December 16, 2026 · macOS 27.3 arm64 · Rust 1.96.1 · Node 24.21.0 · pnpm 9.15.0. Local checkout based on `475aeb6`. See the [operator guide](../ai-integrations.md) for the choices shown to the user.

## Desktop and companion

The desktop test binary passed 224 enabled tests. It listed 50 separately gated tests. One enabled case used a disposable SQLite 3.54.1 file through the native workbench commands and a paired local bridge. The companion passed 13 STDIO tests including instructions for pre-execution approval, result retrieval and recovery after a pause.

The live checks exercised both individual grants and database sets through the desktop IPC harness. The suite ran 14 cases on project-owned, digest-pinned, disposable containers on loopback with plain transport. Each mode ran MongoDB twice.

| Target | Checks |
| --- | --- |
| PostgreSQL 16.16, MySQL 8.4.13, MariaDB 11.4.8 | Scoped metadata decisions, SQL approval before execution, independent result review, blocked estimates, unsent drafts and one-use handoffs. Database sets covered current and future membership and saved scope. |
| MongoDB 8.0.20 with authentication enabled and disabled | Collection metadata decisions, fresh pairing, database sets and membership exclusions. |
| Redis 7.4.12 and Valkey 8.1.3 | Logical database decisions, saved preferences, database sets and membership exclusions. |

The tests changed arguments before consuming one-time approval, retried after consumption and allowed different arguments for one tool only. They also checked a different tool, denial, pause, resume and fresh review. Saved server choices required a new paired grant. A saved set with exclusions became an explicit selection. On both MySQL-family servers, previously withdrawn SQL stayed disabled when saved.

## Browser coverage

Thirteen browser groups passed against the production frontend in Chromium 149.0.7827.55 with a simulated desktop bridge. Tests covered presets, query execution versus estimates, the exact approval dialog, temporary access in Manage, grant replacement and a two-connection saved profile. The latter withheld confirmation until both native reviews had returned. A separate test verified automatic navigation used an existing child database without invoking a new database open or running the draft.

The other checks covered the workbench shell, catalog, comparison, query, row, staging change and SQL review workflows. Browser coverage included SQL Server drafts. Live SQL Server, Intel macOS, Linux and Windows were outside this run.

## Packaged macOS app

The debug app ran against the installed Codex CLI 0.159.2 and bundled STDIO companion. The harness used temporary desktop state, isolated client configuration and a loopback model endpoint. It called tools directly through Codex. This exercise covers the client protocol and native UI. It does not measure a model's ability to select tools.

- With a disposable SQLite file, the operator shared one table using **Ask first**. The client exercised one-time and session approvals, a distinct tool requiring another decision, pause, resume and denial. The other table and the revoked handle stayed unavailable. The SQLite file matched its original bytes.
- With two disposable MariaDB 11.4.8 servers, the client received different handles for identically named databases. Revoking one set left the other usable. Both sets and the temporary Codex entry were removed.

The packaged client checks exercised metadata. The native IPC tests covered the SQL approval and result release sequence.

## Repository checks

Formatting, whitespace checks, both generated binding checks, the required non-desktop Clippy command and the frontend build passed. The frontend license inventory covered 18 runtime packages. Rust license and source checks passed.

The additional desktop Clippy run with warnings denied still reports four existing findings in data movement, profiles, the SQL Server grid and table commands. The Rust advisory check reported three advisories for `serde_json` 1.0.154. The frontend audit reported one critical, one high and one moderate finding, including Vite and DOMPurify. This permission change did not update dependencies.

## Repeat the focused checks

Use the [project fixture instructions](../../fixtures/README.md). The native server runner accepts `--test-binary` to reuse the desktop test executable with its DuckDB library path set.

```sh
pnpm desktop:build
pnpm desktop:test ai-access ai-database-sets assistant-inbox assistant-engines ai-native-choices mcp-clients
pnpm desktop:test shell mcp-comparison mcp-rows mcp-query mcp-change mcp-sql mcp-catalog
cargo test --locked -p datastratum-mcp-bridge --test stdio
cargo test --locked -p datastratum-desktop --bin datastratum-desktop
python3 scripts/check-server-explorer.py --ai --engine all
python3 scripts/check-server-explorer.py --ai-sets --engine all
pnpm tauri build --debug --bundles app --ci -- --locked --offline
app=target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
python3 scripts/macos_mcp_desktop.py "$app" --sqlite-codex
python3 scripts/macos_mcp_desktop.py "$app" --server-codex
```
