# MCP grant lifecycle

December 16, 2026 · macOS 27.3 arm64 · Rust 1.96.1 · Node 24.21.0 · pnpm 9.15.0.

The [operator guide](../ai-integrations.md#choose-an-access-duration) describes the choices. [ADR-025](../adr/0025-assistant-grant-lifetime.md) describes the native checks. The tests used disposable project fixtures and isolated application state.

## Duration and replacement

The clock test checked each timed grant one millisecond before expiry and at expiry. Both session and remembered grants had no expiry after **three simulated days**. The test also checked clock regression and deserialization. No connection was left open for three physical days.

The desktop tests changed duration while an SQL operation held a deadline, preserved the earlier retention deadline on a held result, and checked that automatic sharing and result review stayed independent of duration. The SQLite test used a real read-only file. It invalidated a stale edit, kept the existing grant usable and then confirmed a replacement that retired the old SQL handle. Store tests reopened private state, checked pause and signing identity, and exercised a failed revocation.

## SQL through the companion

The native SQL acceptance scripts used the actual STDIO companion, desktop commands on the test runtime and disposable TLS servers. All three passed. Before and after checksums matched and no fixture SQL sessions remained open. The scripts also checked private state for fixture values, credentials and submitted SQL.

| Server | Observed behavior |
| --- | --- |
| MariaDB 11.4.8 | The server identified the actual fixture administrator as a superuser. A session grant with automatic sharing returned one application row, refused an update and rejected the handle after revocation. |
| MySQL 8.4.13 and MariaDB 11.4.8 | Explicit approval worked for administrative, monitoring and broad read privileges. The companion reported `restrictedSelect` and null expiry after switching a timed grant to the session duration. Manual review withheld the row until release. |
| PostgreSQL 16.16 | An approved administrator read an ordinary application table under the same restricted mode. The separate native driver test covered relation binding, views, row policies and inherited tables. |

The suites also exercised ordinary readers, production opt-in, query limits, held failures, suspension, disconnect and revocation during a running query. The MySQL and MariaDB driver checks separately exercised generated columns and non-InnoDB tables.

## Signed reconnects and database sets

Both `--ai` and `--ai-sets` passed on all seven fixture configurations. These tests used native desktop commands on the test runtime, a local bridge and real servers on loopback. The signing client in these checks is a test peer. It holds its own Ed25519 key.

| Server | What the checks covered |
| --- | --- |
| PostgreSQL 16.16 | A single database, SQL, database sets and native object identity. Dropping and recreating a selected database under the same name during disconnection prevented restoration. |
| MySQL 8.4.13 and MariaDB 11.4.8 | A single database, SQL, database sets and exclusions. Revoking just the SQL handle retained schema access on reconnect. |
| MongoDB 8.0.20 with and without authentication | Collection metadata, reconnects and database sets. |
| Redis 7.4.12 and Valkey 8.1.3 | Logical database scopes, reconnects and database sets. |

On each server the operator upgraded a session grant to remembered access, paused the client and closed the bridge. A different key with the same client label still required pairing. The original key stayed paused until resumed. Discovery issued fresh handles and refused the old ones. A removed set member stayed excluded on reconnect. Revoking the dormant registration required fresh pairing on the next connection. Separate set checks covered explicit current and future membership.

## Renderer

Thirteen browser groups passed in Chromium 149.0.7827.55 against the built renderer and a simulated desktop bridge. The checks covered administrator consent, timed and untimed choices, production guidance, permission edits, recovery from a failed restore, saved preferences, result review and revocation. A native message with extra private text fell back to a generic recovery message.

After the final scope correction, `ai-access` and `ai-native-choices` passed again. Returning to **Edit access** from **Use schema only** preserved the all-objects choice and a separate explicit two-object selection. Development PostgreSQL and MariaDB omitted the staging action.

## Packaged macOS application

The debug app used the bundled STDIO companion, AppKit's session-only password field, a temporary client configuration and the installed Codex CLI 0.159.2. The harness invoked tools through Codex's app server with a loopback model endpoint. These are actual client calls, with no model conversation or customer data.

On a separate disposable MariaDB 11.4.8 server, the harness reviewed one database as `root@%`, chose **Allow**, **Share automatically** and **No time limit for this session**, then pressed **Grant access as root@%**. Codex discovered exactly one grant. It reported the correct database and role, `restrictedSelect`, `session`, null expiry and caps of 50 rows, 16 KiB and 10 seconds.

The harness changed the live grant to **8 hours** and then back to **No time limit for this session**. Codex reported a deadline eight hours from the first save and no deadline after the second. Both the connection and SQL handles stayed the same, as did the permissions and limits. Three queries, one before the edits and one after each save, returned the expected typed value automatically with distinct result IDs. Revoking access from the workbench cleared discovery and the old handle failed on reuse.

The administrator check passed twice on the rebuilt renderer after the scope correction. On the first run, macOS Accessibility retried one menu selection before saving the exact requested value. The second run needed no retries. Three additional checks used the first debug bundle with the same client and a fresh isolated configuration each time.

- Guided setup installed an entry, verified discovery, revoked access and removed the entry without changing unrelated fixture settings.
- A read-only file opened with bundled SQLite 3.54.1 exposed one object. The test exercised **Ask first**, one-use and session decisions, pause, resume and denial. The withheld object and revoked handle were refused. The original file bytes matched.
- Two separate MariaDB servers exposed identically named databases. Each database had a distinct handle. Revocation of the first set preserved the second. Both sets were then removed.

## Scope of the evidence

The non-desktop Rust workspace passed 413 enabled tests, including 13 STDIO tests. The desktop passed 231 enabled tests in its normal configuration. The fixture build passed 234 enabled tests across the main run and a rerun of five cases that needed local socket permission. These runs overlap. The separately invoked server suites above are independent of these counts. Both Rust-to-TypeScript checks, non-desktop workspace Clippy with warnings denied, formatting and the desktop frontend build passed.

An additional desktop Clippy run reported four warnings outside the grant changes, in data movement, profile removal, the SQL Server grid and table commands. It also flagged a clone in a grant test. The test now uses a borrowed slice. The frontend build warned about the size of the application bundle.

SQL Server coverage was limited to the Rust checks, generated contracts and simulated desktop flows. No live SQL Server or Linux or Windows desktop was exercised. Database replacement evidence applies to PostgreSQL. Reusing a name or number on a different engine can still refer to new data. Revoke the old approval before such reuse.

## Pairing on demand

December 17, 2026 · macOS 27.3 arm64 · Codex CLI 0.159.2 · branch `claude/mcp-core-850d9a`.

The maintainer had seen four code dialogs in about five minutes, and three conversations created three sessions before any tool call. The bridge now connects only when a tool is called and shows a code only after **Review request**.

- `cargo test -p datastratum-mcp-bridge`: 19 STDIO tests ran the real companion binary against a test broker with a display-free window seam. Ten conversations plus tool discovery and ping created no connection, request or window; an unregistered signing client proved its key without a request or window. With no desktop, `initialize`, `tools/list` and ping succeeded and tools reported `unavailable`. Repeated protected calls and `request_access` reused one request. Show, Hide, Approved, rejected, expired, exhausted attempts, bridge exit and desktop exit each closed the helper within 1.5 seconds. A second process with the same label stayed unauthorized after the first was approved. A trusted signer resumed without pairing. A looping client created one request and further processes were refused at the limit.
- `cargo test -p datastratum-desktop --bin datastratum-desktop mcp_clients`: 81 tests. They include registry checks that opening sessions creates nothing, review and code expiry, three wrong codes per request across reviews and five codes per request, the ten-minute request bound, the per-process and total limits, rejection with the one-minute label rule, grouping, the bounded list of ended requests with each outcome, and that neither the renderer views nor activity contain a code.
- `python3 scripts/mcp_codex_acceptance.py --pairing`: stock Codex with an isolated `CODEX_HOME` and a loopback model URL, the real companion and the real desktop registry on the test runtime. Three conversations started three companions and no request or window. One protected call returned `pending` in well under five seconds and repeats reused it. After review the companion's window was on screen and not the active application. Confirmation paired the same process. Two more conversations formed one group; dismissing kept a request, rejecting the other closed its window. Quitting Codex removed the remaining request. This session lacks Accessibility permission, so the acceptance took the shown code from the test-only native accessor instead of reading it off the window.

The security review's findings for this area were fixed on the same branch and checked with the same commands:

- The bridge unit tests refuse all eight small-order Ed25519 encodings and three non-canonical ones, both as a key and in the handshake. They also refuse the forged identity signature (R = identity, S = 0) for two challenges, and a small-order R with an honest key. They refuse labels with bidirectional overrides or invisible characters.
- A registry test stores an approval with the identity key. It checks that the desktop withdraws the approval on open, records why, and opens cleanly afterwards.
- A journal test makes 600 cheap requests after a disclosure. The disclosure stays, and it leaves only once it is older than 30 days, with the removal counted. 16,000 further rows stay within the 4 MiB cap, and the byte total matches the stored rows. The grant summary keeps its totals and is removed only after the grant has ended and the retention age has passed.
- Other tests check that a database joining a future set later starts with result review, that a disconnected remembered client can be paused and resumed, and that accept retries back off from 10 ms to one second.

The second review's findings were fixed the same way, each with a test that failed with the fix removed (all four desktop tests were run that way together):

- Repeated review, wrong code and code expiry end a request after three wrong codes in total, a second review while a code is shown keeps it, and a request shows at most five codes.
- A refused process gets `refused` with no reason; the registry records the reason in activity.
- 20,000 discovery rows and 2,000 session-context rows keep their own 64-row window and leave a disclosure in place; the grant summary counts every discovery row, and a live grant's summary is listed first.
- A remembered member's SQL grant keeps its journal summary.
- Labels also refuse U+2065, variation selectors and tag characters.
- On Windows a failed connect replaces the pipe instance. This was not run or compiled for Windows here: the cross-build stops in `ring`'s C sources.

Not run:
- The packaged guided check (`macos_mcp_desktop.py --guided-codex`), which needs the new **Review request** control.
- The Linux and Windows windows and accept paths.
- The fixture database suites that pair through `mcp_integration.rs`, `mcp_sql_integration.rs`, `mcp_reconnect_integration.rs`, `mcp_comparison_integration.rs` and `mcp_row_integration.rs`. They compile with the fixtures feature, but no database fixture was started.
- An exhausted file-descriptor table, which was not provoked.

## Keyboard focus on macOS

December 26, 2026 · macOS 27.3 arm64 · Codex CLI 0.159.2

The [release check](release-0.1.1.md) reported intermittent focus loss. Starting the code helper from a background process could hide the problem. A temporary foreground app reproduced it on the first trial with the earlier companion. With the revised companion compiled in release mode, the client stayed active, its original window stayed key and the same control kept focus through three consecutive launches. The test checked for an on-screen panel owned by the helper each time. Closing the test pipe ended each helper.

The separate Codex test passed with three conversations and an isolated desktop registry. The code window appeared only after review. Approval, dismissal, rejection and cleanup passed. An in-process AppKit check exercised both the **Close** button and the title bar control with dummy content. These checks exercise the macOS helper. Linux and Windows use different code.

To repeat the focus test, use an unlocked Mac with the display awake. Leave the temporary test window in front. The check shows three dummy panels without connecting to a database, asking for Accessibility access or entering a real code.

```sh
cargo build --locked --release -p datastratum-mcp-bridge --bin datastratum-mcp
python3 scripts/macos_mcp_focus.py target/release/datastratum-mcp
```

Run the separate `--pairing` test below to exercise the full request and review flow.

## Trusted assistants

December 17, 2026 · macOS 27.3 arm64 · Codex CLI 0.159.2 · Rust 1.96.1 · Chromium 149.0.7827.55.

[ADR-027](../adr/0027-trusted-assistants.md) describes the design and its security review. Trust applies to assistants that sign in over HTTP. The STDIO companion always pairs with a code.

- `python3 scripts/mcp_trust_acceptance.py` used the installed Codex CLI with an isolated `CODEX_HOME` and no model call, the real companion, and the real endpoint, trust store and client registry on the desktop test runtime with a temporary SQLite file. It passed four times in a row:
  - Codex signed in once with a typed code and 24-hour trust. Two conversations then connected without a code and without a database.
  - A 15-minute SQL grant to one conversation returned one row after the operator released it. The other conversation could not use that grant.
  - After the grant expired, the query was refused. The session and its trust stayed.
  - Ending one session left the other one connected.
  - A conversation through the companion created a pairing request and no trust.
  - After Codex and the endpoint restarted, two new conversations connected without a code and without a database.
  - Revoking trust ended both. A new Codex process could not connect.

  The test moved the grant's clock to its end instead of waiting 15 minutes. It took the code from the sign-in page and passed it to the desktop host directly, so no one typed it in the window.
- `trust_never_widens_database_access` covers the same rules with a test client. It adds a second app that signs in under the same name: it gets a separate trust, cannot use the first app's grant, and stays connected when the first trust is revoked.
- `crates/assistant-endpoint/tests/codex/codex_acceptance.py` passed 27 of 27 checks against the endpoint alone, including simultaneous token refreshes from two Codex processes.
- The browser groups `assistant-sign-in` and `trusted-assistants` covered the screens against a simulated desktop: the explicit choice of duration, a wrong code, denying, ending one session, revoking trust, a revocation that could not be saved, a port in use, and a window of 760 by 500.
- In the debug app with isolated state, assistant sign-in was off at first. After it was turned on, `codex mcp login` appeared under **Pending requests** and in the notice at the bottom, and the status bar counted it. The review offered three durations with none selected, and **Trust app** stayed disabled. The sign-in nobody approved ended by itself and left no trust. With sign-in on, the real companion still created a pairing request. Turning sign-in off closed the local address and left that request in place.
- On 18 December 2026 a person typed the code in the debug app bundle of `0cbdde40` (macOS 27.3, arm64, isolated state, Codex CLI 0.159.2 with an isolated `CODEX_HOME` and no model call). They turned sign-in on, `codex mcp login datastratum` opened the sign-in page in the default browser, and they approved the sign-in in the app's window. The login ended successfully. Two Codex processes then connected one after the other without a code. Each was paired with no connections and no grants. After the person revoked the trust, with sign-in still on, the open conversation received `Authentication required` and a new Codex process was refused. The check observed Codex's side only, not the windows.

Not run:
- The same steps in a release build or an installer. The debug bundle above is the only app build in which a person typed the code.
- The dialog's line for a missing sign-in page, in the app. It was checked in the browser group.
- Linux and Windows desktops. Assistant sign-in is not available on Windows.
- A connection from a second macOS user. Two users were exercised on Linux against the endpoint alone.
- Waiting 24 hours for trust to end, a power loss during a save, and a restore from Time Machine.

## Repeat the checks

Use the [fixture instructions](../../fixtures/README.md) and the [contributor checks](../../CONTRIBUTING.md#run-the-checks). The server runner accepts `--test-binary` with the matching DuckDB runtime on the library path to reuse a desktop fixture build.

```sh
cargo test --locked -p datastratum-desktop --bin datastratum-desktop
python3 scripts/check-server-explorer.py --ai --engine all
python3 scripts/check-server-explorer.py --ai-sets --engine all
python3 scripts/mcp_sql_acceptance.py
python3 scripts/mcp_sql_acceptance_mysql.py
python3 scripts/mcp_codex_acceptance.py --pairing
python3 scripts/mcp_trust_acceptance.py
pnpm desktop:build
pnpm desktop:test shell ai-access ai-database-sets assistant-inbox assistant-engines ai-native-choices mcp-clients mcp-catalog mcp-comparison mcp-query mcp-rows mcp-change mcp-sql assistant-sign-in trusted-assistants
pnpm tauri build --debug --bundles app --ci -- --locked --offline
app=target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
python3 scripts/macos_mcp_desktop.py "$app" --administrator-codex
python3 scripts/macos_mcp_desktop.py "$app" --guided-codex
python3 scripts/macos_mcp_desktop.py "$app" --sqlite-codex
python3 scripts/macos_mcp_desktop.py "$app" --server-codex
```
