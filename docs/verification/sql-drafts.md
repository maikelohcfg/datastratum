# PostgreSQL private SQL drafts

The maintainer approved Private SQL drafts revision 1 on November 26, 2026. The desktop can keep the exact unfinished source in one tab and resume it through **Queries → Private drafts**. [Approved visual concept](../design/sql-drafts-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#keep-and-recover-private-sql-drafts)

## Restart and ownership

On macOS 27.2.1 arm64, a test invoked the desktop commands through Tauri's test runtime with the main window's shipped permissions and a TLS-authenticated PostgreSQL 16.16 reader. It began a transaction and ran a bound query. Ordinary editing and execution left the private draft database absent. An explicit create followed by an update kept the unfinished source, including Unicode, CRLF, a comment and a literal. Retrying each request returned the same document version. A read-only lookup recovered the original creation receipt after a lost reply. [Native command checks](../../apps/desktop/src-tauri/src/workbench/draft_tests.rs)

The test closed the workbench, discarded the in-memory password, opened fresh native profile and workbench instances, and re-entered the session-only password. The original source came back byte for byte. Repeating the open request recovered the same new editor. After adoption it was idle with no result batch. The SQL audit contained exactly the original two statements, and neither the supplied parameter value nor its derived result appeared in the draft or audit database. [TLS fixture](../../scripts/check-postgres-tls.py)

Editing the saved profile invalidated its old catalog session. The reconnected profile could inspect and remove its earlier revision's text. It could only open or update drafts on its current revision. An unrelated profile could neither retrieve nor affect that document. A secondary window was denied access to the commands. [Library handoff](../../apps/desktop/src-tauri/src/workbench/builder.rs)

## Storage and recovery

The desktop keeps exact SQL in the separate, unencrypted `private-drafts.sqlite` under the user's local application state directory. The SQL can include sensitive text typed directly into an editor. Retrieving a list reads titles, versions and update times. The source of a selected draft is read separately. The store uses the device user's private directory and owner-only file permissions on Unix. [Storage implementation](../../crates/activity/src/drafts.rs)

The store permits 64 drafts per revision, 256 on the device, 512 KiB of UTF-8 per draft and 16 MiB of SQL in total. A full store rejects the write and preserves existing drafts. Storage tests cover two simultaneous writers, retries after a missing acknowledgement, stale saves and deletes, and interruption during a SQLite transaction. Reopening after the interrupted transaction recovered the last committed source. A delayed request could not recreate a removed draft. [Storage tests](../../crates/activity/tests/drafts.rs)

The native command tests also filled the bounded draft-opening registry after releasing an unused ticket. A delayed open for the discarded ticket was rejected. A new ticket still opened the document, and an interrupted open recovered the same editor. Two live query-builder handoff tests and five history command tests exercised the same native mechanism. [Editor ticket checks](../../apps/desktop/src-tauri/src/workbench/draft_tests.rs) · [Query history regressions](../../apps/desktop/src-tauri/src/editor_commands/history_tests.rs)

## Desktop editor and library

The full browser suite passed on macOS arm64 with Chromium 149.0.7827.55. It exercised the production React workbench and Monaco through an instrumented native bridge. Opening and closing an untouched draft preserved its leading byte-order mark and CRLF line endings with zero writes. Typing a character and immediately closing the tab flushed exactly one update, preserved the remaining bytes and submitted zero SQL statements. Separate cases covered Cancel on first save, empty SQL, removal from an open tab, version conflicts, preserving both copies, reopening after a lost reply, compact keyboard navigation and copying earlier revisions. [Browser checks](../../apps/desktop/tests/private-drafts-browser.mjs)

The editor controller recovered missed create and update acknowledgements by reading the device copy. Two edits submitted while a write was outstanding reached storage in order. An explicit retry after a size refusal kept the corrected text. [Save and recovery checks](../../apps/desktop/tests/private-draft-saves.mjs)

## Local desktop packages

On Debian 12 amd64 with WebKitGTK 2.50.6, the packaged app connected to PostgreSQL 16.16 through a saved profile with a session-only password. Dismissing the first consent left the draft store absent. Confirming it kept the exact Unicode SQL. Closing and reopening the tab preserved its emoji byte for byte. A subsequent edit replaced it with `nº 17` and advanced the same saved document. After a process restart and password re-entry, that edit returned with unset parameters, empty results and an idle transaction. Removing the draft emptied its store. The SQL audit contained the same 11 original receipts across both launches. Independent SQLite checks found none of the tested private SQL or bound-value markers in the draft, history or audit files after removal. PostgreSQL observed ten TLS 1.3 connections for the saved-profile workflow. [Debian window capture](sql-drafts-linux.png) · [Packaged Debian check](../../infrastructure/linux-smoke/profile-ui.py)

The Apple Silicon app launched twice from the read-only mounted DMG on macOS 27.2.1. In the environment launcher, the user explicitly ran one TLS query returning `74041`, then left an unfinished edit. After a process restart, the editor was empty. SQLite recorded exactly the one explicit execution. Neither the temporary query text nor a draft or history database remained. Saved-profile recovery on the Mac was exercised in the Tauri command test above, using a CA scoped to its test instance. [Mac window capture](sql-drafts-macos.png) · [Packaged Mac check](../../scripts/mac_drafts_acceptance.py)

The Windows x64 cross-build produced an unsigned NSIS installer. Its extracted PE32+ GUI executable matched the locally linked payload apart from the three-byte Tauri installer marker. The package contains the same compiled renderer assets verified locally. Installation and WebView2 interaction on native Windows remain unverified.

The packages contain the application from local commit `4bf5d83`. All 231 files in the Debian build manifest matched that commit. Rust workspace tests, Clippy with all targets and features, formatting, generated TypeScript bindings and the frontend production build passed.

| Local package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS Apple Silicon DMG | 11,434,695 | `7e87cc7ac2b9136298425c335cbbc44fb8139719b7cce19ed5255f37ed6027cb` |
| Debian amd64 DEB | 13,507,578 | `6b325a31a144297851b3a4b5a6b89480b9f3bfb3e77e2b7a6e13d27aca93754d` |
| Windows x64 NSIS | 6,969,537 | `55f936a0b39ff802dabf9f9765590fc52a7f9aba789203fb7e349ae9e9790baf` |

## Reproduce

Run from the repository root. The TLS script creates its own disposable PostgreSQL fixture and CA. The final command uses the development fixture's restricted reader.

```sh
cargo test --locked --offline -p datastratum-activity
cargo test --locked --offline -p datastratum-desktop --bin datastratum-desktop workbench::draft_tests
pnpm desktop:build
pnpm desktop:test
python3 scripts/check-postgres-tls.py --profiles
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked --offline -p datastratum-desktop --features fixtures --bin datastratum-desktop editor_commands::history_tests -- --include-ignored --test-threads=1
```

The packaged Mac check uses an unlocked desktop with Accessibility access. The Debian check uses an unprivileged user and Xvfb in the project's local Docker fixture.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-drafts-ui --mac-screenshot /tmp/datastratum-drafts-mac.png
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui session --linux-drafts-screenshot /tmp/datastratum-drafts-linux.png
```
