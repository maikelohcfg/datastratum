# PostgreSQL physical ER diagram

From **Explorer → Saved schema snapshots**, select a saved capture and table, then choose **Open physical diagram**. The diagram opens at that table. Switching workbench tabs preserves the diagram’s current focus. Opening it again from the inspector follows the newly selected table. [Desktop guide](../../apps/desktop/README.md#explore-a-physical-er-diagram) · [Approved design](../design/postgres-physical-er-v1/review.md)

## What a relationship represents

An arrow points from the table declaring a foreign key to its referenced table. Each key has its own identity even when several constraints connect the same tables. The graph shows up to three incoming and three outgoing keys. The searchable list pages through all recorded relationships touching the focused table, four at a time. Selecting a key opens its ordered source and target column pairs and the original PostgreSQL definition. Selecting a captured table opens its column names, native types and captured primary key.

When PostgreSQL exposed a target outside the saved tables, the diagram identifies it as an **External reference**. When the capturing role could see only the foreign key name, the list reports **Unavailable in snapshot**. A visible definition outside the supported grammar remains readable as **Definition only**. Names that resemble foreign keys never create edges. [Native projection](../../crates/application/src/physical_er.rs) · [Recognized key syntax](../../crates/application/src/physical_er/grammar.rs)

Graph, key detail and column reads each bind to the saved capture ID and content fingerprint. The desktop reconstructs and checks the stored content before serving it, and invalidates its cache when the snapshot store changes. New receipts record PostgreSQL’s version from the capture transaction. Original format 1 receipts still open and report **PostgreSQL version unavailable**. Their saved definitions and fingerprints remain usable offline. [Desktop reader](../../apps/desktop/src-tauri/src/workbench/snapshots/physical_er.rs) · [Receipt and compatibility regression](../../apps/desktop/src-tauri/src/workbench/snapshots/comparison/tests.rs)

## PostgreSQL fixture

The installed walkthrough uses a disposable TLS server, a read-only login and a separate fixture owner that changes the schema and grants between observations. A separate catalog query checks PostgreSQL’s ordered `conkey` and `confkey` arrays. The final storage check compares all captured columns, keys and indexes with an independent read. [Installed walkthrough](../../scripts/postgres_physical_er_acceptance.py) · [Catalog fixture](../design/postgres-physical-er-v1/fixture_probe.py)

| Observation | Expected result in the workbench | Schema fingerprint prefix |
| --- | --- | --- |
| Four captured tables | Three keys touching `orders`. The customer key maps `region → Region` first and `customer_no → Account, no` second. The carrier is external and the order line is incoming. | `048e12818770` |
| Deferred, unvalidated carrier key | The inspector retains the native definition, including `DEFERRABLE INITIALLY DEFERRED NOT VALID`. | `336af0b21950` |
| Twelve captured tables | Eleven relationships remain available over three pages. | `da8415edaab1` |
| Restricted reader | One captured table and two source constraints. Both targets and their ordered pairs are unavailable. Reopening the capture after restarting the app works with zero reader sessions on PostgreSQL. | `953f478f1c11` |

## Checks and package evidence

The local qualification builds use product revision `552813b` (Git tree `ba0b2c8735f7985e11bc83be1e48b7a70e3fb29f`). The serial Rust workspace suite passed 303 tests and skipped 127 opt-in tests. All eleven PostgreSQL driver snapshot regressions passed separately against the development fixture. The Tauri host regression reopened an original format 1 receipt without a database session and rejected a mismatched fingerprint and externally altered content. Formatting, strict workspace Clippy and the generated contract check passed.

The full compiled workbench suite passed on macOS arm64 in Chromium 149.0.7827.55. The focused browser check passed at seven viewport sizes in Chrome 158 on macOS arm64. It covered keyboard navigation, exact composite pair order, parallel and self-referencing keys, paging, focus after an explicit reopen and preservation of focus when switching tabs. Distinct fixtures covered new and legacy server-version metadata, empty captures, identity mismatches and late replies. [Browser regression](../../apps/desktop/tests/physical-er-browser.mjs)

The app mounted from a read-only DMG on macOS 27.2.1 arm64. In the normal workbench it captured all four fixture states, displayed the catalog-reported PostgreSQL 16.16 version, reopened offline and passed independent checks of every saved definition. The mounted executable contained all three ER commands and capabilities and all 74 production assets. The DMG measured 55,525,551 bytes with SHA-256 `78f35c6ed878b8fe759d5225024e16ca4cd434dd96ad6cdace04e8e1c2a4fe66`. [Mounted desktop walkthrough](postgres-physical-er-macos.png)

The installed Debian 12.14 AMD64 desktop ran under emulation on the arm64 host with WebKitGTK 2.50.6. All 583 staged source files matched the product revision, and all 74 frontend payloads matched the installed ELF. The DEB measured 46,612,318 bytes with SHA-256 `39aa10de88ca64bd7e42a5db8892335837bfa7b0716bec41e77427671b294f0f`. The installed app completed all four PostgreSQL 16.16 fixture cases and reopened the restricted capture offline. On both macOS and Debian, the walkthrough located all eleven foreign keys on their expected pages and independently checked the native version in all four saved receipts. [Installed Debian diagram](postgres-physical-er-debian.png)

The local Windows x64 NSIS installer measured 22,029,607 bytes with SHA-256 `36f55c369c87a32a56b4dda41940cfdbae878b18beeb272283e0b1f38b41f7bb`. Inspection of the packaged AMD64 GUI executable found all three ER commands and capabilities and matched all 74 embedded frontend assets. Native Windows installation and execution remain unverified.

## Reproduction

With the project’s development dependencies and packaged app available, run the compiled workbench suite and the package walkthrough. The latter accepts a DMG, macOS app bundle or Debian package.

```sh
pnpm desktop:build
pnpm desktop:test
python3 scripts/postgres_physical_er_acceptance.py /path/to/DataStratum_0.1.0_amd64.deb
```
