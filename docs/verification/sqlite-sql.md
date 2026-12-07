# SQLite SQL workspace

From an admitted file’s **Connection** or **Database catalog** tab, **New query** opens a blank editor. The native host opens a dedicated SQLite connection to the same file identity with the same access mode. Each tab owns its draft, connection, transaction, interrupt handle, and most recent result pages. [Desktop guide](../../apps/desktop/README.md#run-sql-on-a-sqlite-file) · [Approved concept](../design/sqlite-sql-v1/review.md)

## Execution and result receipts

**Run statement** uses the caret, **Run selection** requires complete statements, and **Run all** uses the whole tab. Preview and formatting inspect local text. SQLite’s completeness check handles semicolons inside trigger bodies, quoted content and comments. The host plans the submitted source again. The driver prepares each statement in sequence and checks its native parser tail before stepping it. Later statements can reference objects created by earlier ones. This version supports formatting SELECT statements. A token and boundary check covers the whole document when formatting a selection. Undo restores the original text and selection. [Statement planning and formatting](../../crates/sqlite/src/editor/syntax.rs)

The host admits at most eight editors per file session. A draft can contain up to 512 KiB and a run can contain up to 128 statements. The driver retains up to 10,000 rows, 256 columns, 64 KiB per value, and approximately 1 MiB of values per statement. The host applies an 8 MiB serialized budget across the run. Rows per page can be set to 25, 50, 100, 250, 500 or 1,000, subject to a 512 KiB page limit. Every stored value carries its own SQLite storage class. Integers and real values use string representations across the WebView boundary. Text with invalid UTF-8 retains its bytes and TEXT classification. Reaching a retention limit stops collecting rows. A modifying statement with RETURNING must still reach its terminal outcome. When a returned value cannot be decoded after a write starts, the driver drains the remaining SQLite steps and reports the result retention problem separately from the write acknowledgement. [Native execution](../../crates/sqlite/src/editor/native.rs) · [Result pages](../../apps/desktop/src-tauri/src/workbench/row_pages.rs)

Begin, Commit, Rollback and Cancel act on the selected tab. The driver reads SQLite’s autocommit state after each observed statement. A failed COMMIT can leave the transaction open. A failed multi-row statement can preserve earlier changes under SQLite’s FAIL conflict action. The receipt can include a native extended code, an observed direct affected-row count and a prompt to verify earlier changes. An execution deadline of 30 seconds is checked by SQLite’s progress callback. SQLite I/O can extend elapsed wall time. Closing a running tab interrupts its work and releases the connection, which rolls back an open transaction.

Run requests include an editor ID, a unique request ID and the expected predecessor. An identical retry can recover the current receipt. If the native worker’s acknowledgement is lost, the tab records an unknown outcome and stops the batch. A fresh editor can verify the resulting file state. Replacing the selected file requires a new native selection. The local activity journal stores opaque operation and session IDs, outcomes and observed counts. [Native editor host](../../apps/desktop/src-tauri/src/workbench/sqlite_editors.rs) · [Statement lifecycle](../../apps/desktop/src-tauri/src/workbench/sqlite_editors/runner.rs)

SQLite permits ordinary file-scoped queries, DDL, DML and transaction control on the tab’s admitted connection. Opening another database, loading an extension, changing protected connection settings and VACUUM are outside this revision’s file scope. Unbound parameters are declined before execution. [Native authorization](../../crates/sqlite/src/editor/policy.rs)

## Verification

On macOS 27.2.1 arm64, the SQLite driver passed all 38 tests, including two opt-in project fixture cases. Thirteen tests covered SQLite editing and execution, including exact storage classes, interrupted work, mixed SELECT and DML drafts, partial constraint failures, and reading a modifying RETURNING statement through its terminal outcome. A forced decoder error dropped retained values and a separate connection observed all three writes. [Native cases](../../crates/sqlite/src/editor/tests.rs)

Seven desktop IPC tests used disposable real SQLite files. They covered source scope and UTF-16 offsets, whole-trigger selection, reversible formatting support, page boundaries, exact mixed-type results, secondary WebView permissions, read-only writes, tab-specific cancellation, close during execution, stale file identity and duplicate run requests. An independent reader kept a transaction open across a failed COMMIT and observed its original row. Another test suppressed a real completed COMMIT reply at the worker boundary. The journal recorded one unknown outcome, the next statement stayed unsent, and a fresh editor verified the committed value. A UNIQUE constraint failure with OR FAIL retained exactly one row change, later verified on another connection. [Desktop IPC checks](../../apps/desktop/src-tauri/src/sqlite_editor_ipc_tests.rs)

An independent macOS stress check held an admitted file session open while a second process committed 5,000 updates in SQLite’s DELETE journal mode. All 11,170 concurrent native file-status reads succeeded. This covers ordinary journal removal, including the transient zero-link regular file observed on APFS. [File scope and stress regression](../../crates/sqlite/src/tests.rs)

The renderer suite exercised both workspace entry points, three execution scopes, formatting and a single undo, exact value inspection, independent transactions, completion and cancellation, late responses and recovery at seven viewport sizes. The full desktop suite passed on Chromium 149.0.7827.55. The native IPC checks complement the browser’s scripted responses. [Browser cases](../../apps/desktop/tests/sqlite-sql-browser.mjs)

The frozen product revision is `7e67ef2`. Its Rust workspace suite passed 227 tests. The default run skipped 93 opt-in cases. The two project SQLite fixture checks ran separately as part of all 38 driver tests on macOS arm64 and Debian 12.14 amd64. Rust formatting, workspace Clippy with all targets and features, and generated frontend contract verification passed.

## Packaged desktop

On macOS 27.2.1 arm64 the desktop ran directly from a read-only mounted DMG in WebKit 22625.2.8.11.9, using bundled SQLite 3.54.1. Starting from the native picker, the walkthrough opened queries from the catalog and receipt, used all three scopes and Cmd+Enter, exercised selection/document formatting and Undo, and inspected all five storage classes. It paged 53 rows and exercised the 1,000-row cap. Independent fixture reads confirmed transaction isolation, a blocked COMMIT, one successful explicit retry, rollback on demand and close, a partial UNIQUE failure, and an interrupted query whose trailing write stayed unsent. The opened read-only file remained byte-identical. The 18,446,366-byte DMG had SHA-256 `4a3db1d6ba5536cbf2f11b6300beee15040aecbd9f8d333590acfe1d1eb0953b`. The mounted executable contained the 44 complete frontend payloads and all eight native editor commands and permissions. [Packaged macOS workspace](sqlite-sql-macos.png)

An earlier automated macOS walkthrough exited in AppKit text input while injecting a synthetic keystroke into the editor, before opening a writable connection. The harness reduced repeated focus changes, verified the exact editor text and passed the complete walkthrough on the same frozen DMG. Ordinary keyboard input has not independently reproduced that crash.

The Debian 12.14 amd64 build used a source archive checked against all 397 frozen inputs. Its ELF contained all 44 embedded frontend payloads and the eight native editor commands and permissions. The extracted executable completed the WebView startup handshake. The DEB measured 21,399,512 bytes with SHA-256 `5242a2660c8d8bce6be2c01d7df8f01b94ab4d0c389af6e731de63fc025d20b5`.

The Debian walkthrough installed the frozen DEB with `dpkg` and launched its installed executable as the unprivileged `smoketest` user with networking disabled. WebKitGTK 2.50.6 exercised the native picker, named catalog page ranges and schema version, three execution scopes, Ctrl+Enter, reversible selection formatting, exact value inspection, paging, retention limits and read-only refusal. A separate reader confirmed the blocked COMMIT, the subsequent committed balance of 12, rollback on close, partial constraint failure and cancellation without a trailing write. Closing the file released every observed descriptor. The installed ELF had SHA-256 `edcbab2e594b83ea35ed7a5ebe67ecc06a2602748bd4b5a33edd66403a23b70a`. [Installed Debian workspace](sqlite-sql-linux.png)

The Windows x64 installer passed NSIS archive integrity checks. The extracted AMD64 PE32+ GUI executable matched the linked binary with the expected Tauri bundle marker. It contained all 40 frozen frontend asset names and all eight SQLite editor commands and permissions. The installer measured 11,532,572 bytes with SHA-256 `944bd72050636c5820b4d5bf972ccfbabff5231b1b976403c40dca9e58d35cc4`. Native installation and WebView interaction still require a Windows runner.

## Reproduction

The desktop harness creates its own temporary database and application state. It opens the database through the system file picker. An independent SQLite connection checks what was committed, what rolled back and which later statements stayed unsent. The Debian workflow installs the package before launching the desktop as the unprivileged test account. [Packaged acceptance](../../scripts/sqlite_sql_acceptance.py)

```sh
python3 scripts/fixtures/manage.py files --engine sqlite
cargo test --locked -p datastratum-sqlite -- --include-ignored
cargo test --locked -p datastratum-desktop sqlite_editor_ipc_tests
pnpm desktop:test
python3 scripts/sqlite_sql_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/sqlite_sql_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```

On macOS, pass `--screenshot /absolute/path/sql.png` to check that the two painted SQL lines follow the native text input's 24-point row spacing and that clicking the second line edits only that statement. The check uses the packaged workbench and its temporary SQLite fixture. It requires Accessibility and Screen Recording permissions and saves the caret image as `sql-caret.png` alongside the results image.
