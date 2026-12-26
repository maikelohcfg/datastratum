# Browsing data in DataStratum

**Interaction review · 25 December 2026 · DataStratum 0.1.1 at `3bf25e46`**

Give the available space to the records people are comparing. Open details on demand. Keep the selected identity, the next action and the scope of a write clear throughout the interaction.

The [workbench journey review](workbench-journeys.md) extends this first comparison with a wider task inventory, searches across empty batches, later navigation changes, recovery checks and updated verification results. The test totals below describe the earlier browsing pass.

## What the screenshots reveal

In the Navicat reference, related keys can fold under a prefix, the key column has room for the part that varies, type and value appear in the same row, and the selected value sits below the list. The add and remove controls stay beside the records.

In DataStratum the Redis key list was capped at 415 px. Extra width went to the inspector, and long names showed the same beginning. The string insert action and the checkbox-based delete action were already present but easy to miss. A readable string initially looked like a hex dump. These problems compounded on a large screen because the surrounding empty space suggested the names had room to expand.

The MongoDB document list was capped at 335 px. A grid inside that space could show little more than the ID. The default field was often the immutable `_id`, leaving **Edit field** disabled. Double-click and F2 existed, but discovering either required knowing which cell and BSON type to try.

## First use and repeat work

The first proposal gave the lists more room. I could still finish saving a connection and land on a screen that told me to look in Explorer. A key appeared to be a name to inspect, and the edit route had separate staging and review screens even for a one-line change. The revision makes the normal path visible on the object itself.

| Task in the desktop window | 0.1.1 | Revised | Revised path |
| --- | ---: | ---: | --- |
| Fresh workspace to Redis or Valkey keys | 8 | 3 | Engine → Save and connect → Browse keys |
| Visible string to applied edit | 5 | 3 | Edit on the row → Review change → Apply change |
| Fresh workspace to first MongoDB documents | 7 | 3 | MongoDB → Save and connect → collection |
| Fresh workspace to PostgreSQL, MySQL or MariaDB rows with an initial database | — | 3 | Engine → Save and connect → table |
| MySQL or MariaDB without an initial database | — | 4 | Engine → Save and connect → database → table |
| Selected MongoDB document to applied edit on its first field page | — | 3 | Pencil → Review changes → Apply change |
| Visible Redis or Valkey hash to applied field change | — | 4 | Edit on the key → Edit on the field → Review → Apply |

These counts describe the visible button and row actions in a scripted walkthrough. They exclude text input, authentication and transport choices, trust prompts and dismissing the final receipt. A dash means the earlier path was not counted. No people were recruited or timed. The original key route used **Create a connection**, engine, **Save profile**, **Connect**, server, database, **Browse keys**, **Start scan**. Editing followed the visible key → **Edit string** → **Stage change** → **Review change** → **Apply change** path. The earlier keyboard and double-click shortcuts avoided part of that path. Its replacement input required Hex or Base64.

### Decisions that remove steps

- **Setup.** First-launch Home offers the seven server engines, three file choices and the sample shop. The host gets focus, a profile name is suggested until edited, and the password button names its purpose. The native window still owns passwords. Test, save-only and combined save and connect remain distinct choices. A combined action checks the saved revision, endpoint, environment and returned session before presenting it.
- **First data.** Home reuses the active Explorer catalog and its paging state. Connecting may list names. Only choosing an object asks for the first page. A server-only MySQL or MariaDB login offers the database list first. Known names, empty lists, restricted discovery and retry use the same session. Opening another source while a document is active keeps that document visible.
- **Returning to work.** Large saved lists can be filtered by engine, environment or name. Search the loaded tables or collections and press Enter on a single match. Typed search alone neither connects nor reads records. Expanding one database never opens every table.
- **Edits.** A visible pencil starts on the selected record. **⌘+Enter** or **Ctrl+Enter** opens review for string, hash and MongoDB grid edits. A separate **Apply change** submits the reviewed mutation. Staging remains available for deferred work. A lost acknowledgement still requires verification.
- **Fields outside a MongoDB preview.** An unsuccessful column lookup opens the selected document with that term. A unique field name can suggest one more page of descriptors. Only the returned BSON descriptors determine type and editability. Ambiguous names and uncertain ordering retain manual paging. **Find an editable field** can move to another field page while preserving local changes. The form can review at most 24 changes to one document.

## Interaction by engine

| Area | Proposed interaction | What the operator can verify |
| --- | --- | --- |
| Redis and Valkey | Start with a full list. Keep long key endings visible, wrap full names, group recurring prefixes or search by literal text. Open one key for its type, expiry and value. | Each group counts only the current batch. Local sorting and grouping issue no new reads. Search and prefix scans start a new cursor. |
| Redis and Valkey changes | Use **Add string key**, **Edit** on the row or **Delete selected**. **Edit** reads the selected key and opens the string editor or the hash fields. The menu also offers single-key deletion. | Check the database and exact key names before confirming. A collapsed group is excluded from select-all. Checked groups stay open. A single deletion targets the inspected key independently of checked rows. |
| MongoDB collections | Start with a full grid. Keep the ID fixed. Use **Jump to column**, **Grid layout**, compact rows, resizing and pinning. Click an ID or choose **Inspect document** to see native fields or Canonical Extended JSON. | The selected row and checked rows are distinct. A dash means unavailable in the grid preview. Search the inspected fields to check whether a field exists. |
| MongoDB changes | Use the row pencil, **Edit document** or F2 on an eligible cell. Review typed changes directly. Use **Save Document** to review a staged row. | The ID stays immutable. The review shows the specific document and old and new values. Only a separate Apply submits the change. Unsupported and nested fields remain inspectable. |
| PostgreSQL | Jump by partial column name. If several match, choose one in the filtered layout dialog. Jumping to a hidden column also makes it visible. | Check keyboard focus after horizontal scrolling and reordering. Keep the existing row identity and transaction controls. |
| MySQL and MariaDB | Choose an object directly on Home, in Explorer or via **Open data** in the catalog. Use the same column lookup in Table Data. | Preserve native integer and decimal text, SQL NULL distinctions, engine-specific write eligibility and receipts. |
| SQLite | Use the shared column lookup for local files and the sample shop. | Keep storage classes and read-only file state visible. Explorer must pass keyboard focus to the grid without changing tabs. |
| SQL Server | Use the shared chooser on a wide table. At 760 px or less, the standalone Explorer opens on demand to keep the first columns visible. | Keep generated and identity fields read-only. Retain the existing stale-row checks. |
| DuckDB and Parquet | Use the same jump and visibility controls in analytical tables and file previews. | Read-only sources stay read-only. Writable DuckDB still requires its existing opt-in. |

Table grids share a searchable column chooser and keyboard focus behavior. Shared styles load with the workspace so a fresh DuckDB or Parquet tab has labeled controls and a readable connection bar. Existing edit, transaction and recovery workflows remain engine-specific. See the [table guide](../guide/table-data.md) and [document and key guide](../guide/documents-and-keys.md).

## Layout at different window sizes

The available work area determines the layout. With at least 840 px for a list and an open inspector, start with about 64% for the list. The inspector starts between 390 and 520 px. Drag the divider or use the keyboard to adjust it. Below 840 px, show one pane at a time and return focus with **Back** or Escape. Below a 940 px window width, Explorer initially folds for key and collection work. The rail can reopen it. The regular Explorer preference and the SQL workspace stay separate.

The comparison used the complete desktop shell with identical fictional data and 100% zoom. The first numeric column is the new key list before selecting a key. Other entries show 0.1.1 → revised. The Redis comparison selects a key and leaves its inspector open where the list fits alongside it. Narrow windows return to the list. MongoDB opens at its default grid. Widths are CSS pixels. Counts include only fully visible rows and column headers inside the pane.

| Window | Keys on entry | Redis list after inspection | Redis rows | MongoDB grid | MongoDB columns | MongoDB rows |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 2560 × 1440 | 2,224 | 414 → 1,703 | 18 → 32 | 334 → 2,224 | 1 → 13 | 18 → 25 |
| 1920 × 1080 | 1,584 | 414 → 1,063 | 11 → 21 | 334 → 1,584 | 1 → 11 | 10 → 19 |
| 1600 × 900 | 1,264 | 414 → 808 | 7 → 15 | 334 → 1,264 | 1 → 9 | 7 → 14 |
| 1440 × 900 | 1,104 | 385 → 706 | 7 → 15 | 308 → 1,104 | 1 → 7 | 7 → 14 |
| 1366 × 768 | 1,030 | 360 → 639 | 5 → 12 | 287 → 1,030 | 1 → 7 | 3 → 10 |
| 1280 × 800 | 944 | 329 → 553 | 5 → 13 | 263 → 944 | 1 → 6 | 4 → 10 |
| 1100 × 700 | 794 | 269 → 794 | 2 → 10 | 214 → 794 | 1 → 5 | 2 → 8 |
| 1024 × 768 | 735 | 254 → 735 | 3 → 12 | 214 → 735 | 1 → 5 | 3 → 9 |
| 940 × 700 | 669 | 254 → 669 | 1 → 10 | 214 → 669 | 1 → 4 | 2 → 7 |
| 900 × 700 | 836 | 254 → 836 | 1 → 10 | 214 → 836 | 1 → 5 | 2 → 8 |
| 800 × 600 | 736 | 531 → 736 | 1 → 8 | 531 → 736 | 3 → 5 | 1 → 5 |
| 760 × 500 | 709 | 529 → 709 | 3 → 6 | 529 → 709 | 3 → 4 | 2 → 5 |
| 390 × 720 | 339 | 159 → 339 | 0 → 6 | 159 → 339 | 0 → 2 | 0 → 4 |

The desktop minimum is 760 × 500. The 390 × 720 run is an additional stress test. A grid can scroll horizontally inside its own pane. The proposed work areas had no horizontal page overflow in these captures.

## How to check discoverability

Use the fictional shop with someone who has not seen the new controls. Start at 1440 × 900, then repeat with a different record at 760 × 500. Give them the goal without naming the buttons.

- Find order 421811 in the cache, read its status and get as far as reviewing the removal of that one key. Cancel and verify that the key remains. Then prepare a new string key and cancel its review.
- Compare the status and total for the first two orders in MongoDB. Find the warehouse bin for the second order, stage a change to it and its status, and check both values in the review. Cancel without applying.
- Find a hidden column on a wide table using part of its name. Verify which row has focus and whether the filter and sort stayed in place.

Record completion without assistance, incorrect selections, unexpected writes and where people hesitate. A user should always be able to identify the target and cancel before a change is submitted. The automated checks exercise these paths. A usability session is still needed to measure discoverability.

## What needs native work

1. **Optional type, expiry and value columns for Redis and Valkey.** The current scan returns key names. Inspecting every result separately would create a burst of reads and replace the active string edit capture. Add an explicit preview action in the future. Bind the response to the session, cursor page and exact key bytes. Bound the visible rows, bytes per value, total bytes and time. Preserve partial errors, type changes and missing keys. Keep this operation separate from edit captures and generate any new frontend contract from Rust.
2. **Wider MongoDB projections.** The native summary examines the first 13 BSON entries per document, usually the ID plus 12 fields. The proposed grid renders up to 48 distinct preview fields across the page. The inspector handles groups of up to 100 field descriptors. The form can include eligible fields from that group, including fields beyond the grid. To compare a late field across every document, add an explicit projection with native bounds and source identity checks. Avoid an inspection request for every row.
3. **Additional key operations.** Creating other Redis types, changing expiry or renaming keys needs dedicated native reviews with explicit conflict, expiry and uncertain-outcome handling. This revision covers new string keys, supported string and hash field edits, and reviewed deletion. It does not expose an arbitrary command console or a bulk delete by pattern.

## Verification and handoff

The screen comparison used macOS 27.3 on arm64 and Chromium 159.0.8154.113. The [fictional shop fixture](../../apps/desktop/tests/browser-ux-fixture.mjs) supplies 40 keys and 36 documents. The screen captures use simulated responses. The separate desktop walkthrough below used native connections.

- Open the [browser checks](../../apps/desktop/tests/browser-ux-browser.mjs) through the test bridge. Check long shared prefixes, escaped glob characters, readable and binary string values, collapsed selection, exact review targets, sparse documents, an immutable ID, typed decimal edits and a field outside the preview. Use the separate 137-field sample to reach and review a change on the second group of fields. Resize with a staged change and toggle Explorer. Cancelling review must send zero Apply requests.
- On PostgreSQL, MySQL, MariaDB, SQLite, SQL Server, DuckDB and Parquet, open the table through the existing browser tests. Check that the search box receives clicks, the chooser fits the pane and keyboard focus reaches the requested column. Check the standalone SQL Server Explorer at the minimum window size.
- The offline tour uses the proposed desktop components with a local in-memory bridge. Its separate example bar is outside the measured app area. It adds a hash and a document with more than 100 fields. Switching examples or reloading restores fictional records.

### What ran

The desktop tests used a local debug build at 0.1.1 on Apple silicon, a temporary profile directory, the real Rust commands and a hidden 1280 × 768 WKWebView. A local walkthrough sent UI events and delayed the test window's ready signal until the actions completed. The 0.1.1 comparison used the original frontend on the same host. Each server was a disposable loopback-only fixture with synthetic data. These runs used fixture authentication and plain transport, with no personal connection profiles.

| Source | Native walkthrough | Result checked |
| --- | --- | --- |
| Redis 7.4.12, Valkey 8.1.3 | Set up the connection, open keys, replace a string, edit a Unicode hash value | Independent reads verified the chosen key, a similar neighbor, the edited field and an unchanged sibling. Both the original and revised string paths completed. |
| MongoDB 8.0.20 | Connect and open eight documents. Change a string and an Int32 in the second document. Repeat with 131 top-level fields including the ID. | Jumping to `field_126` reached the second field page. Readback verified both changes in the intended document only, seven other documents and the neighboring numeric field. |
| PostgreSQL 16.16, MySQL 8.4.13, MariaDB 11.4.8 | Use a fixture viewer to connect, choose a table and read its three rows. Repeat MySQL and MariaDB without an initial database. | Home exposed the selected database's objects. Choosing the database when needed and choosing the table produced the expected records. |
| SQLite sample shop | Open the temporary sample, open orders, filter and cancel an edit | Six rows initially, then orders 101 and 103. Escape preserved the original. The hidden window lacked focus, so the focus guard blocked Save. A focused Chromium bridge test covered the cell-save path. |

The 92 desktop browser groups cover the interface using test bridges. The offline workspace checks passed 604 Rust tests, with 239 ignored. The desktop host passed 445 tests with 63 ignored. The native package's main run passed five with one ignored and its isolated subprocess check also passed. Formatting, Clippy, both generated binding checks, three Linux package-script tests and the desktop TypeScript and production build checks passed. The Rust suites exercise unchanged lower layers separately from the walkthrough.

SQL Server, DuckDB and Parquet were exercised through browser bridges, including direct data entry, read-only controls and wide grids. No live SQL Server, native file picker, production credential, installer, Windows or Linux desktop session was exercised in this round. The connection setup tests simulated the protected password window, trust prompts and failure cases. The walkthrough verifies the listed paths. A first-time user study remains open.

### Before release

Have an independent reviewer check write entry points, stale page protections and unchanged native authorization. Use project-owned [disposable fixtures](../../fixtures/README.md) for a packaged-app pass covering concurrent changes, read-only sessions, binary values, partial permission failures, uncertain outcomes and explicit verification. Repeat keyboard and scaling checks on the supported operating systems.

From a prepared checkout, run the following groups or use `pnpm desktop:test` to run the complete suite.

```sh
pnpm desktop:build
pnpm desktop:test browser-ux key-browser key-editing hash-browser key-profiles
pnpm desktop:test mongo-collections mongo-paging mongo-editing mongo-aggregation
pnpm desktop:test table-data mysql-table sqlite-table sqlserver saved-sqlserver duckdb-sources duckdb-writable-data
pnpm desktop:test multi-connection multi-connection-review workbench-navigation profiles mysql-profiles sqlite-files
python3 scripts/ci/check-doc-links.py
```

This proposal changes the desktop interface, checks and documentation. It leaves release metadata, native commands and generated contracts intact.

Suggested wording for the next Unreleased entry follows.

> Start a connection on Home, select a table or collection to read its first page, or browse keys with one scan. Redis and Valkey can open a string or hash from the row. MongoDB offers a wider grid, direct field lookup and a searchable document editor. Staging is optional before review.
