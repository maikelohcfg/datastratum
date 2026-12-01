# Applying and verifying a PostgreSQL migration

From a reviewed plan, choose **Prepare apply…**. Open the saved target connection and check its endpoint, database, role, visible definitions and operation prerequisites. **Review and apply…** displays the exact target and the complete transaction for the human decision. The desktop opens a separate writer for the run. [Desktop guide](../../apps/desktop/README.md#apply-and-verify-a-reviewed-postgresql-migration) · [Approved concept](../design/postgres-migration-apply-v1/review.md)

## Admission and recovery

The Rust host generates the statements from the native plan and binds approval to the two receipts, plan fingerprint, SQL digest, saved profile revision and writer session. A transaction rechecks the target under the required locks. Native read-only settings and insufficient privileges prevent execution. Production profiles remain protected until per-connection enablement is available.

The local journal claims a run before sending its statements and records commit intent before sending COMMIT. After a lost reply or process restart, reopening the pair returns to its journaled run. Verification waits for the original writer, identified by its backend PID and start time, to end. A new connection reads the schema under the bound role and compares all planned, omitted and additional differences. The receipt keeps the transaction outcome and the later observation separately. [Native transaction](../../crates/postgres/src/migration.rs) · [Durable desktop receipt](../../apps/desktop/src-tauri/src/workbench/snapshots/apply/journal.rs) · [Verification comparison](../../crates/application/src/comparison/migration/verification.rs)

Two desktop processes attempting the same plan share a single durable claim. An unresolved transaction also protects the same destination from an overlapping plan. A completed or uncertain run can be verified after the profile is resaved or renamed if its saved UUID, persistent credential reference, transport and bound database authority match. The later observation records its actual profile name and revision. A changed route or login blocks this read. [Host regression tests](../../apps/desktop/src-tauri/src/workbench/snapshots/apply/tests.rs)

## Native PostgreSQL evidence

Four live driver tests passed against disposable PostgreSQL 16.16. They exercised stale definitions, a table recreated with identical definitions, limited privileges, concurrent schema rename, cancellation while waiting for a table lock, acknowledged commit and an actual dropped COMMIT reply. The concurrent rename hit PostgreSQL lock timeout `55P03` before the first migration statement. Cancellation returned `57014` and the driver obtained a rollback acknowledgement. After the dropped reply, an independent session found the expected definitions while the original outcome remained unknown. [Driver fixture](../../crates/postgres/tests/migration_apply.rs)

On macOS arm64, a Tauri command test used a private fixture CA, a real saved writer and a disposable database. It exercised an acknowledged commit, a profile revision change after approval, a rollback followed by an equivalent change from a different session, and recovery after the local terminal receipt was deliberately interrupted. It verified the acknowledged transaction after an unchanged profile save. After restarting and reattaching the credential, it verified the uncertain run after a rename back to the original label and refused changed login and transport settings. Independent catalog queries checked the row defaults and definitions. [Native desktop fixture](../../apps/desktop/src-tauri/tests/postgres_migration_apply.py)

## Desktop builds

The standard locked offline workspace run passed 294 tests with 123 fixture-dependent or opt-in tests skipped. The four live PostgreSQL driver cases and the live Tauri command test ran separately. Workspace formatting, strict Clippy and generated-contract checks passed. An existing DuckDB cancellation timing test completed its query before cancellation on two serial workspace runs. It passed alone and in the complete workspace run with default scheduling. The full renderer suite passed on Chromium 158.0.8127.89, including seven migration workspace viewport sizes. [Renderer regression](../../apps/desktop/tests/migration-apply-browser.mjs)

The local qualification packages use production source `739d1d5`. On macOS 27.2.1 arm64 the mounted DMG also completed the 104-action migration-plan walkthrough, including six genuine capture readbacks and review of the displayed SQL. Inspection matched all 65 embedded web assets and the ten native migration-application commands and their permissions. The DMG measured 54,646,657 bytes with SHA-256 `844a6fa2e13f4c7d181bcd95eab911cee4c3292a6e7f878f1710eddf69cc22ba`. [Plan walkthrough](../../scripts/postgres_migration_plan_acceptance.py)

The cross-built Windows x64 NSIS installer measured 21,359,290 bytes with SHA-256 `741a6f87d167dde34aad8060b9bcd68699a61151a909cac77a3d2a61aa7fa71b`. Static inspection checked the PE32+ executable, DuckDB runtime and notices, command permissions and the 65 embedded web assets. Native Windows installation and interaction remain unverified.

The Debian 12.14 amd64 build used the local emulated runner and WebKitGTK 2.50.6. Package inspection matched all 540 build inputs to the signed-off source and all 65 production WebView assets to their encoded payloads. The DEB measured 45,474,216 bytes with SHA-256 `3d93c97f541bd8753d24f1c71bb8fb3ad25438f143d37c46c507631af50acd0a`.

Two separate installations ran as an unprivileged user against PostgreSQL 16.16. In the 62-action walkthrough a concurrent default change after opening the confirmation caused the stale plan to roll back. The user reviewed the fresh plan and approved its three statements. A new session observed the nullable `packing_slot` column, its index and the new default of 1 on `quantity`. The existing row retained quantity 2, a new row received 1 and all five omissions retained their previous definitions. Reopening the saved pair returned the same verified receipt. [Installed Debian result](postgres-migration-apply-linux.png)

The 48-action walkthrough ended the installed app while PostgreSQL was waiting for synchronous replication at COMMIT. It released the replication wait, confirmed the original writer had exited, reattached the saved profile's session-only credential and verified through a new database session. The journal retained exactly one run with an unknown outcome, the independently observed planned changes and all five unchanged omissions. [Interrupted-commit result](postgres-migration-apply-unknown-linux.png)

The mounted macOS DMG reopened both of those genuine synthetic receipts offline. The 12-action acknowledged-commit and 13-action unknown-outcome walkthroughs inspected the three effects and the remaining differences. The macOS app retained the warning about the unknown commit while displaying the successful fresh observation. The live macOS write and verification used the Tauri command fixture described above. [macOS acknowledged receipt](postgres-migration-apply-macos.png) · [macOS uncertain receipt](postgres-migration-apply-unknown-macos.png)

## Reproducing the desktop scenarios

The installed Debian walkthroughs create separate disposable PostgreSQL clusters and app state. The first changes an object while the approval dialog is open, then checks that the fresh plan commits the reviewed statements. The second waits until PostgreSQL is holding the commit reply for synchronous replication, exits the desktop and releases the wait. Both compare the reopened receipt to native catalog reads. The optional SQLite output contains the synthetic receipt used by the macOS offline walkthrough. [Acknowledged commit](../../scripts/postgres_migration_apply_acceptance.py) · [Interrupted commit](../../scripts/postgres_migration_commit_recovery.py) · [macOS receipt recovery](../../scripts/macos_postgres_migration_recovery.py)

```sh
python3 scripts/postgres_migration_apply_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --recovery-fixture target/apply-committed.sqlite
python3 scripts/postgres_migration_commit_recovery.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --recovery-fixture target/apply-unknown.sqlite
python3 scripts/macos_postgres_migration_recovery.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg target/apply-unknown.sqlite
python3 apps/desktop/src-tauri/tests/postgres_migration_apply.py
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --offline --locked -p datastratum-postgres --features fixtures --test migration_apply -- --ignored --test-threads=1
```
