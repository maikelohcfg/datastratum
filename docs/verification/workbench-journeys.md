# Workbench journeys

**Desktop interaction review · 25–26 December 2026 · based on 0.1.1 at `3bf25e46`**

A visible table, collection or keyspace should take one selection to show its first bounded page. A familiar value should be editable where it was found. Reserve extra decisions for choices that change what will happen, such as selecting an environment, trusting a server, approving a change or sharing data.

The [initial browsing comparison](browser-ux.md) explains the reference screenshots, records the earlier checks and gives dimensions for 13 windows. This second review followed the work across setup, tabs, navigation, records, queries, recovery, external tools and operations. The evidence comes from automated product walkthroughs with fictional data. No new-user study has been run.

## Friction and changes

| What I ran into | Proposed behavior | What must stay explicit |
| --- | --- | --- |
| The first screen made connection setup a separate trip. The form asked for a profile name before the endpoint. | Put engines, local files and the sample on Home. Focus the host. Suggest a name until the user edits it. Offer **Save and connect** and **Save profile**. | The operator chooses the engine, account, route and trust decisions. Do not fetch credentials while typing. |
| Choosing a table could leave me with another command to find. | Load the first bounded page when a user opens a visible object. Give server-only connections a database choice first. Show retry beside the failed session. | Connecting may load a catalog. Do not pick the first table or run a saved query on the user's behalf. |
| Similar names and many open tabs made it easy to lose the original object. | **Find data** searches loaded names across connections. **Switch tabs** goes back to the existing document. Include connection details. Match familiar command names. | Ambiguous results need a selection. Explain the loaded catalog scope and how to include other objects. |
| Repeated Redis prefixes hid the meaningful part of a key. A filtered scan could stop on an empty batch. | Let names fill the window. Preserve suffixes, group prefixes, wrap or search. Continue an explicit filter to the first nonempty batch, completion or a cap. Focus the first result without reading the value. | Respect the native cursor. Stop when requested. Avoid reading all values to decorate a list. Keep byte-exact search. |
| String edits took me through inspection, a staged state and a second review. A canceled direct review could leave a pending stage. | Start with **Edit** or **F2** in the row. Open readable strings as text. Review directly and apply once. Going back keeps the typed value. Cancel ends a direct edit. Explicit staging still works. | Preserve exact bytes, identity, size limits, conflicts, expiry and a separate Apply decision. Delete names and counts appear in review. |
| MongoDB made the ID easy to select and hard to edit. One or two fields could fill the list. A plain filter could require JSON quoting. | Open the grid at full width. Show a pencil per document. Jump to a column or a field beyond the current preview, edit several fields and review together. Accept simple typed filters, UTC dates and Extended JSON. | Keep the ID immutable. Preserve BSON types, mixed values, empty strings and missing fields. Do not silently convert an unsupported value. |
| An empty SQL result area left little space to compose a statement. Going back to a failed statement meant scanning long lists. | Give empty space to the editor until output exists. Respect deliberate resizing. Search query history and local drafts. Use contextual tools and preserve the bounds of each connected session. | Explicitly run SQL. Retrieving a draft or changing tabs cannot submit it. Keep data and commands in the correct connection. |
| Transfer direction was harder to compare when the endpoints were separated. Grant lists and analytical choices were cumbersome to navigate. | Keep source and target visible together. Search loaded grants, drafts and dataset choices. Keep review, skipped rows, approval and failures distinct. | No transfer, restore, migration, external result release or permission grant on selection alone. |
| A lost write reply left several buttons and no clear next step. A long review could hide the receipt. | Put the uncertainty and **Verify** at the top of the user's attention. Keep actions visible and allow the receipt to be reopened. Show observations separately from the original outcome. Clarify that discarding drafts only clears local edits. | Verification is a read. Never silently retry the write or infer historical success from the current value. |

## What changed in the walkthroughs

Counts are button, row or keyboard activations in fixed tasks. They exclude typing, first-launch privacy, authentication, transport, identity confirmation and trust prompts. The tables were already visible for the one-selection test. The starting connection tasks used a fresh workspace and configured test databases. They do not predict elapsed time.

- The first list of Redis or Valkey keys went from eight activations to three. MongoDB documents went from seven to three. With an initial PostgreSQL, MySQL or MariaDB database, the route was engine, **Save and connect**, table. Choosing a database on a server-only connection added one action.
- An eligible visible string went from five activations to three. Use **Edit**, **Review change** and **Apply change**. For deliberate keyboard use, **F2** opens the editor and **⌘+Enter** or **Ctrl+Enter** opens review. The last action remains explicit. An existing hash takes one more selection to choose a field.
- In a controlled search with the match in batch eight, Enter followed by seven requests for the next batch became one Enter. A filtered search starts up to 20 batches or keeps starting reads for up to two seconds per action, whichever comes first. A read in progress may take longer. Stop, leaving the view or hiding the page prevents further reads after the current one. **Search more** resumes from the cursor. No value inspection occurs until selection or edit.
- At 1366 × 768 with Explorer open, the inspected Redis list grew from 360 to 639 px and from five to twelve fully visible rows. MongoDB grew from one to seven fully visible columns and three to ten rows. At 760 × 500, the empty SQL editor grew from 53 to 154 px compared with the previous proposal. At 900 × 650 it grew from 91 to 291 px. The earlier proposal is the comparison point for SQL and the sparse search. Browsing and connection counts use the 0.1.1 baseline.

## What ran

**Host** — macOS 27.3, Apple silicon. Desktop checks used an isolated debug build, temporary application storage, the project's sample and disposable loopback fixtures. The hosted UI walkthroughs used UI controls with native Rust command handling. The offline scenarios use simulated command responses. No live customer connection, credential, user database or assistant service was needed.

| Engine or surface | Entry and evidence |
| --- | --- |
| Redis 7.4.12 and Valkey 8.1.3 | Setup, keyspace, exact search and string replacement. A separate hash edit preserved the sibling field. In fresh fixtures with 683 keys per engine, search reached batch five. Review, Back and Cancel preserved the original. Reopening and applying changed the intended key. Independent reads checked 679 other generated values and an additional neighboring key. A hidden-window run stopped after the first read. |
| MongoDB 8.0.20 | Opened a collection with eight documents and 132 top-level fields. Tried plain and Extended JSON filters, jumped to field 126, edited the second document's string, UTC Date and number, and refreshed. Independent checks confirmed one changed document and seven unchanged. A separate packaged macOS TLS run exercised denied reads, a large document, filtering, refresh and keyset paging at the desktop minimum, with 25 redacted receipts, 13 finds and no open cursors. Native keyset pages fit in single batches. The separate CLI test also exercised cursor continuation and exact BSON filters. |
| PostgreSQL 16.16, MySQL 8.4.13 and MariaDB 11.4.8 | Connected with a fixture viewer, selected the table, saw three records, opened Home and a new SQL editor, ran a filtered SELECT, identified one matching order and returned to the original table through **Switch tabs**. MySQL and MariaDB also passed the server-only database choice. |
| SQLite | Opened the disposable six-row sample through Home. Found orders via **Find data**, returned to the grid, filtered to orders 101 and 103, canceled an edit, then saved one changed status. Only 103 remained in the filtered list. An inactive-window save in a separate run left the data unchanged. |
| SQL Server | Browser fixtures for setup, rows, SQL, native type displays, edit restrictions, cancellation, recovery and narrow layouts. No live SQL Server connection in this pass. |
| DuckDB and Parquet | Browser fixtures for local source choice, lock handling, file identity, previews, read-only state, query output and analytics. No native file picker qualification. |
| Other workbench views | Browser fixtures for startup, saved profiles, SSH, local and portable workspaces, history, exports, transfers, schedules, schemas, diagrams, migrations, backups, administrative views, AI and MCP review. External effects were simulated. |
| Write recovery | Simulated missing acknowledgements on MongoDB, Redis and Valkey. Each test issued one grid write, reopened its receipt, failed the first check, then read again successfully. The status stayed uncertain. A long review kept the primary action in reach at 760 × 500. |

The separate packaged PostgreSQL TLS and accessibility exercise reached query execution and format undo and redo. Repeated automation also encountered inconsistent text entry and search focus. Full native macOS accessibility acceptance is still open. The successful UI-driven query tests do not resolve that issue. No Windows or Linux native run, human screen reader session, native credential prompt qualification, production deployment or live write fault injection is claimed.

### Review and recovery checks

A repeatable validation test moved from a failed Save to the name field before the next paint. Focus previously returned to the host. The corrected form kept the chosen field. Two same-name saved profiles on different ports showed distinct destinations. Holding Enter after searching for them started zero connections. A double click on Review did not confirm the write.

The browser tests cover an application reply that is missing or references a different review, a failed receipt lookup, reopening the receipt and recovering it with the original ID. They also change MongoDB collections and reopen a Redis or Valkey session and key tab before verifying a server outcome. A successful receipt lookup and an independent observation of current data are distinct results.

The MongoDB Int64 test reconnects with an uncertain field edit and checks that both the inspector and Insert stay disabled before verification. The Redis and Valkey hash tests lose both the Apply reply and the first attempt to recover it. Checking again, including after closing and reopening the receipt, leaves no saved draft to discard and sends no second write. If a successful verification reply is lost, the desktop can replay the observation from that same bounded receipt. The result describes the data at verification time. It cannot establish which write produced it.

On macOS 27.3 arm64 the debug desktop and temporary local fixtures repeated the MongoDB 8.0.20 document and Redis 7.4.12 and Valkey 8.1.3 string and hash edits. A separate test-only client dropped the response after the native host completed one document edit or hash edit. Each of those three runs recorded one Apply and one successful receipt lookup. Independent fixture reads checked the changed values and their neighbors. This exercises loss of an application reply after an acknowledged write. It does not simulate loss of the database connection during execution. Validator recovery was not exercised against a live validator.

### Coverage and limits

The desktop browser suite has 94 groups. The diagnostic pass used a separate, local build with temporary source-location marks. It sampled the elements mounted and visible while the same test groups ran. The inventory in the review pairs tasks with those files and lists the unmounted controls. The marks and generated fixture state are excluded from the proposal.

- Chromium 159.0.8154.113 on darwin/arm64. The sample includes 48 window sizes across all groups. Each group used only its own sizes. A separate full-shell record comparison used twelve desktop sizes from 760 × 500 through 2560 × 1440 and a 390 × 720 stress case.
- Of 190 top-level React source files, 188 contained eligible markup. All 188 appeared, including all 41 tagged dialog definitions. The other files provide icons and document logic.
- Of 5,133 tagged markup locations, 4,849 mounted and 4,383 were sampled on screen. The remaining 284 unmounted sites include conditional states such as schedule retries, validator recovery and some SQLite batch outcomes. A mounted element may be hidden, disabled or untouched. Element counts cannot establish complete journey coverage. Timings affect these samples. Native system sheets and editor internals are outside the inventory.
- A 390 px portable-workspace sample briefly measured four pixels of horizontal overflow during resizing. The settled panel and page checks passed, including 360 px. Sub-minimum sizes are stress cases. Recheck animations, text scaling, keyboard focus, dense targets and error wrapping on each native platform.

## Follow-up checks after 0.1.1

These changes build on commit `e6f3c264`. They are outside the 0.1.1 installers. The browser checks used Chromium 159.0.8154.113 on macOS 27.3 arm64 with project fixtures.

| Journey | Regression to check |
| --- | --- |
| Refresh a saved Redis or Valkey string | Start from a key row. After a successful write, **Inspect again** should show the new bytes and expiry, with row navigation and editing available. Repeat after a conflict. A mismatched result or an uncertain write must stay in recovery. |
| Move through a wide MongoDB grid | Check access once per page. With details closed, moving ten rows should request zero full documents and zero additional field captures. Opening a document should still load its BSON fields. |
| Compare a field outside the preview | Give two documents the same field beyond the first 100 and a third a similarly named field in the grid. Search with Enter and with the button. Compare actual values at 960 × 500, then verify the absent field leaves editing disabled. |
| Reload an edited MongoDB Int64 | Open the second document, change a field and reload. Check focus after 100 similar names move the field onto the next page. A string that displays like the ObjectId must never match it. |
| Change column visibility in a second window | Keep an active editor and its text visible until the edit ends. Then use the latest layout. Check staging and cancellation separately. |
| Review staged SQL changes | Match by the original typed key across reordered pages. Verify the accessible label on the right row and clear it after discard. An insert must never match a displayed row. |

Run the related groups with a production frontend build.

```sh
pnpm desktop:build
pnpm desktop:test browser-ux key-editing key-browser mongo-editing mongo-collections mongo-paging
pnpm desktop:test mysql-table sqlite-table duckdb-writable-data table-data sqlserver
```

## Repeat and decide

Follow [Contributing](../../CONTRIBUTING.md#run-the-checks) and the [fixture guide](../../fixtures/README.md). The [connection](../guide/connections.md), [document and key](../guide/documents-and-keys.md) and [SQL](../guide/sql-editor.md) guides describe the visible routes.

```sh
pnpm desktop:build
pnpm desktop:test everyday-journeys find-records browser-ux key-browser key-editing hash-browser mongo-collections mongo-editing
pnpm desktop:test
python3 scripts/ci/check-doc-links.py
```

**Before merging**, have another reviewer inspect changes affecting execution, data integrity and credentials. Repeat the native keyboard, screen reader, credential and file picker cases on the target platforms. Include a duplicate table name, a read-only role, a lost session, an expired value and an interrupted write. Treat an unintended write or a wrong target as a blocker.

**Decisions to revisit** include first-run sharing, optional key type and value previews and searching a catalog beyond loaded objects. The privacy switch currently starts selected behind Continue. Present two equally visible choices for keeping statistics off or sharing them. This proposal leaves the privacy decision unchanged. Broader searches and preview reads need explicit scope, cancellation, limits and accurate partial-result labels.

**Usability study** — invite five people unfamiliar with the interface. Give goals without naming controls. Rotate the starting version and screen size. Ask them to reach orders, edit a long key, correct a date beyond the first hundred fields, recover a failed query and identify exactly where a transfer would go. Stop before transfer. Record first success, time to data, wrong destinations, abandoned tasks, requests for help and unintended effects. Target four of five unaided completions and five of five correct destinations. These are proposed targets.
