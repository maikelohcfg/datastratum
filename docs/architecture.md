# Architecture

This document describes how DataStratum is built today, in the 0.1.x technical preview: which code owns what, where the trust boundaries are, and how a request travels from the interface to a database. It describes the code on the `main` branch. [Structure notes](#structure-notes) list where the code is simpler than the eventual design. Decisions behind this design are recorded in the [architecture decision records](adr/README.md).

## Overview

DataStratum is a Tauri 2 desktop application. A React/TypeScript interface runs in the operating system's WebView, and a Rust host process owns everything that touches a database, a credential or the file system. A headless CLI and an MCP companion reuse the same Rust crates.

```
 React/TypeScript WebView                 datastratum (CLI)
         │ typed Tauri IPC                        │ direct calls
         ▼                                        ▼
 datastratum-desktop (Rust host) ───────► shared crates: core, application,
   │  commands, sessions, approvals,             results, profiles, credentials,
   │  native dialogs, scheduler                   activity, workspace, export …
   │                                                   │
   ├── local socket / named pipe ◄── datastratum-mcp ◄─┼── external MCP client (STDIO)
   ├── formatter plugin workers (child processes)      │
   └── optional Ollama endpoint (AI)                   ▼
                                               engine crates ──► databases (TLS / SSH)
```

There is no DataStratum server or account. Database connections and optional AI provider calls originate on the user's machine. Release builds send [usage statistics](usage-statistics.md) to PostHog from the Rust host, under a random installation ID and with the country PostHog derives from the connection, on by default once the person chooses **Continue** in the first-launch dialog and off at any time under **Privacy**; builds from source, debug builds, the CLI and the MCP companion send nothing. See [Usage statistics](#usage-statistics).

## Crate map

All Rust code is one Cargo workspace (`Cargo.toml`): `apps/cli`, `apps/desktop/src-tauri` and every directory under `crates/`.

### Contracts and shared services

| Crate | Owns | Internal dependencies |
|---|---|---|
| `crates/core` (`datastratum-core`) | Platform-independent wire contracts: typed values, columns, pages, operation state, profiles, editor, export, migration, MCP and plugin request types. The source of the generated TypeScript. | none |
| `crates/application` | Use cases shared by the desktop and CLI: SQL editor sessions and their serial executors, table browsing and edits, connection setup, history, drafts, schema comparison, physical ER, and MongoDB browsing (behind the `mongo` feature). The host supplies the native session and private journal. | core, activity, postgres, results, sql-text; mongodb optional |
| `crates/results` | Bounded, session-owned storage of serialized result pages, with spill to private temporary files. | core |
| `crates/sql-text` | Source-preserving SQL text operations: statement boundaries, parameters, formatting checks, history templates. Planning never connects. | core |
| `crates/profiles` | Saved connection profiles, private certificate authorities and pinned SSH bastion keys, in a local SQLite file. Saving does no network I/O. | core, credentials; workspace on Windows |
| `crates/credentials` | Access to the operating-system credential store and session-only secrets. | none |
| `crates/activity` | Local, redacted operation history; opt-in query history; private drafts. | core |
| `crates/workspace` | Bounded, non-executing reader for Git-shareable workspace files; private-file helpers (Unix permissions, Windows ACLs). | none |
| `crates/export`, `crates/export-jobs`, `crates/import` | Streaming CSV/JSON/Parquet export, durable export job records with verified file publication, and bounded import decoding. | core; workspace; duckdb optional |

### Engines

| Crate | Engines |
|---|---|
| `crates/postgres` | PostgreSQL, including SSH routes, plans, snapshots, migrations, backup and restore, AI context and MCP row grants |
| `crates/mysql` | MySQL and MariaDB, detected separately |
| `crates/sqlite` | SQLite files chosen through a system picker |
| `crates/sqlserver` | SQL Server over TDS |
| `crates/mongodb` | MongoDB |
| `crates/keyvalue` | Redis and Valkey, detected separately |
| `crates/duckdb`, `crates/duckdb-native-sys` | DuckDB and Parquet, through the packaged DuckDB C library |
| `crates/engine-probes` | Development-only conformance probes against the loopback fixtures |

Each engine crate depends on `core` and not on the others at runtime. The [driver development guide](driver-development.md) describes their common pattern.

### Integrations and executables

| Crate | Owns | Executable |
|---|---|---|
| `apps/desktop/src-tauri` | The desktop host: Tauri commands, workbench session state, file pickers, scheduler, AI and MCP hosts | `datastratum-desktop` |
| `crates/desktop-native` | The desktop's native credential dialogs (AppKit sheet, GTK dialog, Win32 dialog), its pinned OpenSSH tunnels and its Windows package identity | none |
| `apps/cli` | Headless commands (see [CLI](#cli)) | `datastratum` |
| `crates/mcp-bridge` | The external MCP companion and its authenticated link to the desktop | `datastratum-mcp` |
| `crates/assistant-endpoint` | The optional loopback HTTP address where assistants sign in: OAuth, token rotation, peer-owner check and session routing. It has no database access. | none |
| `crates/plugin-host` | Installation, verification and execution of formatter plugins | none |
| `crates/ai-provider` | Bounded requests to an Ollama chat endpoint | none |

The frontend lives in `apps/desktop/src`. Generated TypeScript contracts live in `packages/contracts/src`.

## Process and trust boundaries

### WebView

The WebView renders the workbench and edits text. It is treated as less trusted than the host:

- **No network access.** The content security policy in `apps/desktop/src-tauri/tauri.conf.json` allows `connect-src` only to `'self'` and the Tauri IPC origin. The WebView cannot open database sockets or call AI providers.
- **No general platform APIs.** No Tauri plugins (file system, shell, HTTP) are installed. `build.rs` declares the application's commands, and a single capability, `main-shell`, covers the primary workbench and workbench windows created by the native host. The host checks the invoking window before dispatching commands.
- **No secrets.** Passwords are typed into native dialogs, never into the WebView, and profile responses carry only flags such as whether a credential is attached.
- **No trusted identifiers.** The WebView names sessions and editors by ID; the host resolves paths, profile revisions and targets itself and validates every request in Rust.

The frontend calls the host through small per-feature modules (`apps/desktop/src/*-native.ts`) that wrap `invoke` from `@tauri-apps/api/core` and use the generated contract types.

### Rust host

`datastratum-desktop` registers its commands in `tauri::generate_handler!` in `apps/desktop/src-tauri/src/main.rs` and its state with `app.manage(...)`. It owns database sessions, credentials, approvals for database changes and disclosures, the local scheduler, the MCP host and plugin execution. Its private state directory (`DATASTRATUM_STATE_DIR`, or the platform's local application data directory) holds the profile, activity, history and draft databases, created with owner-only permissions.

The desktop selects [contextual help](adr/0029-user-guide.md) locally. Only an explicit browser action asks the host to open a public link from the built-in topic catalog. The static site runs separately on GitHub Pages.

### CLI

`datastratum` is a separate process with its own headless lifecycle. It links the same shared crates and engine crates and calls them directly. It does not talk to the desktop, does not use saved profiles or the credential store, and reads connection settings from its environment (`PGHOST`, `PGUSER`, `PGDATABASE`, `PGPASSWORD`, `PGSSLROOTCERT` and related variables for PostgreSQL; `MSSQL_*` for SQL Server; `DS_MONGO_*` for MongoDB). It records activity in its own `--state-dir`. Subcommands include `connections test`, `schema objects`, `query`, `snapshot`, `diff`, `export`, `job inspect|run`, `documents` and `sqlserver`. See the [CLI guide](../apps/cli/README.md).

### MCP companion

`datastratum-mcp serve --transport stdio` is launched by an external MCP client and speaks MCP over STDIO. It holds no database connections of its own: it forwards each tool call to the running desktop over a local link (a Unix socket in an owner-only directory with peer UID checks, or a Windows named pipe with a single-account DACL and process checks), framed at 8 KiB. The desktop and companion authenticate each other with Ed25519 signatures; a new external client is paired by a code shown in a native window, and paired clients can resume. The companion starts without the desktop ([ADR 0025](adr/0025-assistant-grant-lifetime.md)): `initialize` and tool listing answer, `get_session_context` reports `authorization_required` with the desktop unreachable, and every other tool is refused with `authorization_required`. In an approved session, the first call after the desktop stops fails with `application_not_running`, and that session then ends.

Tools such as `list_objects`, `compare_schemas`, `execute_read_query`, `explain_query`, `open_in_editor` and `propose_data_changes` operate only within grants the desktop operator issued, and database changes need a one-time approval in the desktop. The operator chooses a duration, whether to review each operation and how to release SQL results. Remembered access needs a verified client key and a fresh match to an already open connection. Privileged SQL accounts use a limited SELECT grammar and engine-specific table checks. See [ADR-011](adr/0011-external-mcp-pairing.md), [ADR-024](adr/0024-ai-integrations.md) and [ADR-025](adr/0025-assistant-grant-lifetime.md).

### Assistant sign-in

An assistant that supports MCP authorization over HTTP can connect without the companion. This is off until the operator turns it on, and is not available on Windows. The desktop then listens on `127.0.0.1` only, checks that each connection comes from the desktop's own OS user, and runs an OAuth 2.1 authorization server for public clients with PKCE and rotating refresh tokens. The operator approves each sign-in by typing the code from the browser page and chooses how long to trust it. Each HTTP session runs the same MCP server as the companion inside the desktop, as its own client with its own grants. Trust identifies the assistant and opens no database. Token digests and revocations are kept in `assistant-trust/` in the private state directory. See [ADR-027](adr/0027-trusted-assistants.md).

### Plugin workers

Formatter plugins are `.dsplugin` archives containing a manifest, a worker executable and an optional Ed25519 signature over the manifest. Installation checks the manifest's API version, platform and capability and the executable's SHA-256 without running it, and shows the archive and signer fingerprints for the operator to trust. At run time the host copies the worker to a private directory and starts it as a child process with a cleared environment, its own process group, and handshake and run timeouts, and exchanges newline-delimited JSON-RPC 2.0 over stdin/stdout. The only capability is `format-result-page`, limited to 1,024 rows, 2 MiB of input and 4 MiB of output. Process isolation does not sandbox the plugin: a trusted plugin runs with the user's permissions. See [ADR-009](adr/0009-workspaces-jobs-plugins.md) and the [plugin guide](plugin-development/README.md).

### AI provider

The embedded assistant calls an Ollama `/api/chat` endpoint from the Rust host: a local endpoint by default, or an optional remote HTTPS endpoint configured through environment variables. Plain HTTP is accepted only for a literal loopback address. Before anything is sent, the host builds the exact disclosure for review; sending requires that review's one-time consent, and tool calls need a separate approval. See [ADR-010](adr/0010-provider-disclosure.md).

## How a command reaches a database session

Running a PostgreSQL statement from a SQL tab follows this path:

1. The editor calls `editorApi.start(...)` in `apps/desktop/src/sql-native.ts`, which checks the 512 KiB source limit and invokes the `editor_start` command with the session ID, editor ID, a request ID and the statement range.
2. `editor_start` in `apps/desktop/src-tauri/src/editor_commands.rs` rejects oversized source, parses the IDs and asks the `Workbench` for the editor. The workbench confirms that the catalog session is still the connected one and looks up the editor's handle.
3. `Editor::start_bound` in `crates/application/src/editor/mod.rs` fingerprints the submission so a re-delivered request is recognized, and queues it for the editor's serial worker. If a run is already queued, the request is refused as busy.
4. The worker (`crates/application/src/editor/worker.rs`) runs the statement on the editor's own PostgreSQL session through `datastratum_postgres::Operation`, with page limits, and appends each page to the result store.
5. The frontend reads pages with `editor_page`, naming the run, statement and page index. The store checks that the reader presents the owning connection, revision, session and operation.

Ownership rules apply throughout:

- Every SQL or Data tab has its own physical database session, transaction and cancellation handle. The desktop allows at most 20 such PostgreSQL sessions in all, shared by every open connection.
- Operations carry an `OperationContext` (`crates/core/src/execution.rs`): operation ID, connection ID, connection revision and session ID. The host rechecks the saved profile's revision; if the profile changed, the session is closed rather than retargeted.
- Sessions are never reconnected with replayed work. A lost connection or an uncertain transaction ends the session.

A workbench window can hold up to 32 native workspaces, shared by open servers, database targets and local sources. Its Explorer can list databases without allocating a workspace for each name. Opening a database from the tree can create a child workspace for its sessions. Commands identify the workspace through the `datastratum-workspace` header. Rust checks the owning window and session. Background work resolves its recorded database target. A reload keeps the window and its workspaces, so each page the window loads asks the host once for a page number and sends it in the `datastratum-page` header. After its window check, the host refuses a command whose number is not the window's current one, from the moment the window begins showing the new page. Stops and cancels of a run, read or job are the exception, as are the assistant revokes, which answer nothing; the page reads the new state afterwards through its ordinary command, which the check covers. A command that arrived before then still runs. The number comes from the page, so this check only keeps a replaced page's late requests away from the new page's connections. It is not a security boundary. [Server profiles and Explorer](adr/0023-server-explorer.md)

## How results are bounded and paged

Results are stored in Rust, not pushed to the WebView. The engine streams pages under row and byte limits, and the WebView requests the pages it displays.

- PostgreSQL reads pages of 500 rows and 1 MiB by default (`PageLimits` in `crates/postgres/src/page.rs`, at most 4,096 rows and 8 MiB).
- `crates/results` keeps pages in memory up to 128 MiB per result and 512 MiB in total, then spills to one anonymous temporary file per result in the private state directory, up to 2 GB. Page and result counts are bounded separately. Partial results are marked.
- Metadata, snapshot and transfer lists page with `after`/`nextAfter` cursors instead of indexes.
- Other engines apply their own limits; the [driver guide](driver-development.md#bound-everything) lists them.

Cancellation is out of band. `editor_cancel` marks the statement `Cancelling` and sends PostgreSQL's cancel request over a separate connection (through the same TLS or SSH route) without waiting for the busy session. The statement then ends as `Cancelled`, `Completed`, `Failed` or `OutcomeUnknown` depending on what the server confirms, using the `OperationState` values in `crates/core/src/execution.rs`. See [ADR-004](adr/0004-native-results.md).

## Where credentials live

- **Profiles** (`crates/profiles`) are stored in `profiles.sqlite` in the private state directory, created with owner-only permissions (checked ACLs on Windows). They hold connection settings and an opaque credential reference, never the secret.
- **Secrets** (`crates/credentials`) are stored in the operating system's credential store through `keyring-core` under the service `org.datastratum.desktop.credentials.v1`: macOS Keychain, Windows Credential Manager or the Linux Secret Service. A profile can instead use a session-only secret that is held in memory and expires with the process. Secret values are zeroized on drop, redacted in debug output and cannot be serialized.
- **Entry** happens in a native dialog owned by the host (an AppKit secure text field, a Win32 password control or a GTK dialog). The WebView never receives the value.
- **The CLI** takes credentials from its environment. The remote AI bearer token, if used, also comes from the environment and stays in the host.
- **Portable workspaces** never contain secrets; each device maps workspace connections to its own local profiles and credentials.

See [ADR-008](adr/0008-credentials-and-transport.md) and the [threat model](security/threat-model.md).

## How TypeScript contracts are generated

Types that cross the IPC boundary are defined once in Rust and derive `serde::Serialize` and `ts_rs::TS`. Two generators write the TypeScript:

- `cargo run --locked -p datastratum-core --example bindings` writes `packages/contracts/src/index.ts`, including shared constants such as the wire version and binding limits.
- `cargo run --locked -p datastratum-sqlserver --example bindings` writes `packages/contracts/src/sqlserver.ts`, which `index.ts` re-exports.

Adding `-- --check` compares the output with the committed files and fails if they are stale. CI runs both checks. The generated files are committed and must not be edited by hand.

## Activity and privacy

The activity journal (`activity.sqlite`) records operation metadata: connection, revision, session, actor (desktop or CLI), action and state, with timestamps and affected-row counts. It stores no SQL text and no values. Query history is opt-in per connection revision, keeps parameterized templates with literals removed, and expires after 1, 7 or 30 days. Private SQL drafts store exact text only when the user chooses to keep a draft. AI receipts record a digest of the endpoint and model, not the request or response.

## Usage statistics

`apps/desktop/src-tauri/src/usage_statistics.rs` owns usage statistics. The events are Rust types in `crates/core/src/usage.rs`, with properties that are enums or bounded numbers turned into ranges; the page can read the sent events and set the decision through the `usage_statistics_*` commands but never builds an event. The decision (undecided, on or off) and the installation ID live in `usage-statistics.json` in the private state directory. The ID is a version 4 UUID from the operating system's random source, made when the decision becomes on, replaced by **Reset ID**, deleted when it becomes off, and never derived from the machine or the person; it is sent only as PostHog's `distinct_id` and shown only in the **Privacy** dialog. Nothing is queued or sent unless the decision is on. The app sends no location; PostHog derives country from the request, and the project's settings, which [RELEASING.md](../RELEASING.md) checks before each release, discard the IP address and every finer location property. A bounded in-memory queue is sent in batches to PostHog's United States ingestion host over HTTPS from the host, with the same HTTP/1.1 and native TLS stack as the AI provider; the WebView's content security policy is unchanged. The project key comes from `DATASTRATUM_POSTHOG_KEY` at compile time, only in release builds; without it the sender does not exist. [Usage statistics](usage-statistics.md) lists every event and value.

## Structure notes

Crates are extracted when a responsibility has at least two real uses, not created up front. As a result:

- **No driver SDK crate.** There is no `driver-sdk` crate and no shared `DatabaseDriver`/`DatabaseSession` trait. Each engine crate exposes its own API, and the host and CLI call it directly. A generic `CapabilityStatus` type exists in `crates/core` but is not yet used by the engines.
- **Engines are top-level crates.** Engines live in `crates/<engine>` rather than `crates/drivers/`. MySQL and MariaDB share `crates/mysql`, Redis and Valkey share `crates/keyvalue`, and SQL Server is `crates/sqlserver` rather than `mssql`.
- **Contracts are one crate.** `crates/core` plays the role of the planned `domain` and `contracts` crates.
- **Sessions and execution live in the host and application crates.** There are no `connection-manager`, `session-manager`, `query-engine` or `metadata-engine` crates; that logic is in `crates/application` and the desktop's `workbench` module. Schema, migration, transfer, backup and administration code lives in the engine crate that implements it (mostly `crates/postgres`).
- **The application layer is PostgreSQL-centric.** `crates/application` depends on `crates/postgres`; other engines are wired directly in the desktop host.
- **The desktop's native pieces are one crate.** `crates/desktop-native` holds the credential dialogs and the SSH tunnels, which only the desktop host uses. It is the exception to the rule above: it exists so that their tests, the Windows ones above all, build without the whole desktop application. The route interface the drivers use is `crates/ssh`, with PostgreSQL routing in `crates/postgres/src/ssh.rs`.
- **The MCP server is a crate, not an app.** The `datastratum-mcp` executable is built from `crates/mcp-bridge` instead of `apps/mcp-server`.
- **No frontend packages yet.** The UI, editor, grid and chart code is in `apps/desktop/src`; `packages/contracts` is the only package.
- **Tests sit with their code.** There is no top-level `tests/` tree. Each crate has its own tests, live database tests are marked `#[ignore]`, and the desktop, native and release checks are scripts under `scripts/` and `infrastructure/`. There is no shared cross-engine conformance harness.
- **Dependency direction is kept by the crate graph**, not by a dedicated architecture test in CI.
- **Documentation** lives in `docs/` as single files (`architecture.md`, `driver-development.md`) and the `adr`, `guide`, `plugin-development`, `security` and `verification` folders, with [design guidelines](design-guidelines.md) for the interface. The user guides are `docs/getting-started.md`, the desktop guide in `docs/guide/` and `apps/cli/README.md`; `apps/desktop/README.md` covers building the desktop.
- **Examples and infrastructure.** The plugin example is `examples/markdown-export`. Docker Compose is `compose.yaml` at the root, with fixtures under `fixtures/` and `scripts/fixtures/`; `infrastructure/` holds the Linux package smoke tests.
