# PostgreSQL migration-plan review

From the comparison of two saved PostgreSQL schemas, choose **Review migration plan**. Each proposed step identifies its target, exact SQL, prerequisites, lock and expected effect. The omissions list retains the associated reference and target observations. The transaction preview is generated locally. [Desktop guide](../../apps/desktop/README.md#review-a-postgresql-migration-plan) · [Approved design](../design/postgres-migration-plan-v1/review.md)

## Planning rules

Format 1 supports three operations on ordinary tables. A nullable built-in integer column can be appended when its position preserves the reference order. A supported integer literal can become the default on a compatible existing column. A new standard single-column B-tree index can be proposed for a supported integer column and depends on the step that adds that column if it is missing. Unsupported or ambiguous changes receive an omission reason. Native index definitions and expressions serve as evidence. Rust quotes identifiers and emits SQL from the recognized values. [Wire contracts](../../crates/core/src/migration.rs)

The direction and identity of the reviewed pair remain visible. Incomplete coverage blocks SQL generation. A later differing capture for the same target origin makes the older plan stale. Selecting the newer comparison is an explicit step. Freshness reflects saved metadata. Live privileges, current database state and preconditions belong to the apply workflow. [Architecture decision](../adr/0015-schema-verification.md)

## Fixture results

The PostgreSQL 16.16 fixture starts with eight differences. Its planned transaction adds the nullable `packing_slot` column, creates its non-unique B-tree index, and sets the default of `quantity` to 1. In the rehearsal database a rollback restored the original schema fingerprint. After a commit, the existing row kept quantity 2 and a new row received 1. Both had NULL in the new column. Separate catalog reads confirmed that the five omitted differences still matched their original observations. They concern a changed index, a changed foreign key, a target-only column, a target-only table and a reference-only table.

The service pages the review by item count and serialized size and returns the exact SQL in UTF-8 chunks. The plan fingerprint covers both physical origins, receipts, ordered steps, omissions and SQL. Tests check incorrect receipt pairs, reversed direction, restricted coverage, duplicate content, a changed target and a later return to the original fingerprint. [Native command tests](../../apps/desktop/src-tauri/src/workbench/snapshots/comparison/tests/migration.rs) · [SQL generation tests](../../crates/application/src/comparison/migration/tests.rs)

Independent review found two cases that needed corrections. When the latest target receipt is also the selected reference, the desktop explains the situation and returns to the existing comparison. PostgreSQL identifiers containing control characters, invisible formatting or unusual separators stay inspectable in the saved evidence. The planner omits statements that use those names and any steps that require them. Regression tests cover schema, table, index and column names, including ordinary Unicode and doubled quotes. [Desktop regression](../../apps/desktop/tests/migration-plan-browser.mjs) · [Identifier checks](../../crates/application/src/comparison/migration/grammar.rs)

## Local verification

The serial Rust workspace suite at `fa5310d` passed 290 tests and skipped 118 opt-in tests. Rust formatting, strict workspace Clippy and the generated TypeScript contract check passed. The package walkthrough exercises the native snapshot, comparison and plan commands via their desktop entry points.

The complete desktop browser suite passed on macOS arm64 with Chromium 158.0.8127.89. The migration tests cover seven viewport sizes, dependence on a step on another page, viewing native evidence for an omission, exact SQL chunk reassembly, stale data arriving late, withdrawal of a displayed transaction and keyboard focus recovery. [Browser walkthrough](../../apps/desktop/tests/migration-plan-browser.mjs)

The read-only DMG on macOS 27.2.1 arm64 with WebKit 22625.2.8.11.9 passed 104 desktop actions and six independent capture checks. These included a stale plan, review of the changed target, same-origin recovery, working offline and the exact SQL rehearsal. Inspection verified both migration commands and permissions and all 62 embedded web assets. The DMG measured 54,041,250 bytes with SHA-256 `2c06a490729c1e52dccecae705b6df676fd96bdfbaa6bd19c7927178467a9637`. [Packaged macOS workbench](postgres-migration-plan-macos.png)

The installed DEB completed the same 104 actions as an unprivileged user on emulated Debian 12.14 amd64 with WebKitGTK 2.50.6. The accessibility driver read the SQL from the displayed transaction. PostgreSQL catalog checks reproduced the three changes, the row defaults and all five omissions. Package inspection matched 524 build inputs against the pinned source and verified all 62 embedded web assets. The DEB measured 44,972,498 bytes with SHA-256 `4fd42ef75272f745f2f62fc035607366164f887dcf7268ab6485f5fc96dd130d`. [Installed Debian workbench](postgres-migration-plan-linux.png)

The locally cross-built Windows x64 NSIS installer measured 20,981,551 bytes with SHA-256 `7b21d27bd3bbfabd63b19ef845d888d3b4bedb3a16c0c904aa4f24f54731b3d1`. Static inspection verified the PE32+ executable, DuckDB runtime and notices, both planning commands and permissions, and all 62 embedded web assets. Native Windows installation and interaction remain unverified.

## Reproducing the walkthrough

The fixture owner creates Development, Staging and a separate rehearsal database on a disposable PostgreSQL server. The app uses read-only logins. The walkthrough compares the complete transaction shown by the packaged app with the approved three statements. The fixture owner then tests rollback and commit in the rehearsal database, compares every difference to independent catalog reads, and checks the default seen by existing and new rows. The walkthrough also checks matching, omitted, restricted and stale plans. [Package walkthrough](../../scripts/postgres_migration_plan_acceptance.py) · [Reference definitions and lock checks](../design/postgres-migration-plan-v1/fixture_probe.py)

```sh
python3 scripts/postgres_migration_plan_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/postgres_migration_plan_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
pnpm desktop:build
pnpm desktop:test
```
