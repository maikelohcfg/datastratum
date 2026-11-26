# PostgreSQL SQL workspace

The maintainer approved revision 2 on 25 November 2026. The desktop opens a Monaco SQL editor on a dedicated PostgreSQL session for every query tab. The packaged application includes the editor, PostgreSQL formatter worker, fonts and third-party notices. [Approved visual concept](../design/sql-workspace-v2/review.md) · [Desktop guide](../../apps/desktop/README.md#use-the-sql-workspace)

## What the local checks cover

| Surface | Observed behavior |
|---|---|
| PostgreSQL 16.16 editor service | Fourteen fixture tests exercised current statement, selection and Run all, autocommit, BEGIN/COMMIT/ROLLBACK, savepoint recovery, stop on error, cancellation races, retained prior pages and an independent check following a lost acknowledgement. A saved-profile change between preparation and execution prevented the INSERT. |
| PostgreSQL driver | Fourteen integration tests checked exact values, zero-row results, DML row counts and native command tags, transaction status following errors, cancellation, a dropped write acknowledgement and bounded wire/result delivery. |
| Desktop host | Four integration tests ran against a restricted fixture reader. Two SQL tabs reported different PostgreSQL backend PIDs and read exact bigint values. Holding the catalog lock still allowed an editor to cancel and close. A simulated editor journal-retirement failure was reported even when closing the metadata session succeeded. Stale handles failed after disconnect. |
| PostgreSQL statement boundaries and formatting | Ten table-driven tests covered protected tokens, comments, dollar quotes, SQL functions, complete selections, UTF-16 offsets, limits and validating the formatted selection in its original document. A live fixture executed the original and formatted CTE and compared the results. It also verified that selecting an UPDATE short of its WHERE clause caused no change. |
| One million rows | The integrated editor read 1,000,000 native bigint values into 2,000 pages in 4.59 seconds on the Apple Silicon host. The fixture set its encoded result-memory budget to 256 KiB. It used 253,908 in-memory bytes and 35,636,988 private spill bytes and checked the first, middle and last pages. These figures measure stored row data. |
| Direct and SSH profiles | A disposable restricted PostgreSQL login authenticated over TLS using the saved revision's credential material, both directly and through a pinned OpenSSH bastion. Each session queried its role and the server's TLS status. The fixture also rejected an unrelated CA and a replaced bastion. |
| Browser interactions | The production bundle ran in Chrome 158 on macOS with an instrumented native bridge and the desktop content security policy. Coverage included UTF-16/CRLF offsets, live metadata completion, formatting and exact undo, selection versus Run all, read-only value inspection, paging, savepoints, cancellation, lost acknowledgements and recovery from a lost close reply. Layout checks included 390 px through 1440 px. |

Rust workspace tests and Clippy, generated TypeScript bindings, frozen frontend dependencies and the production TypeScript build passed locally. Cargo advisory, license and source checks passed, as did the frontend advisory check and the license inventory for all 18 production packages.

## Local packages

These local development builds use the same bundled SQL workspace. The Apple Silicon executable has an ad hoc signature. The DMG and the Windows installer are unsigned.

| Package | Bytes | SHA-256 |
|---|---:|---|
| macOS 27.2.1 · Apple Silicon DMG | 8,404,656 | `687bf1606cac3e3c7719c2b822ccbd73e03921449421090676c34f12324a1860` |
| Debian 12 · amd64 DEB under Docker emulation on Apple Silicon | 10,408,924 | `2557a33cb74441d4906e54337dc9ce12eb311990f4118da2e164b87fe3b5fd90` |
| Windows x64 · NSIS installer cross-built on macOS | 5,299,281 | `599491e7ade6e0c90edea4dad9ba6af993aa374c799fe6f25a552181910ad64b` |

On macOS 27.2.1 arm64, the mounted application ran in system WebKit 22625.2.8.11.9 against PostgreSQL 16.16. Accessibility drove a current statement, two selected statements and the whole three-statement tab while the smaller selection remained active. The journal contained exactly six completed SQL operations on one session. The tester inspected a 64-bit integer, an exact decimal, SQL NULL and binary data. Formatting a CTE and JOIN preserved its literal and comment. The physical formatting shortcut, Command–Z, native Edit → Undo and Redo, and the visible Undo formatting button restored the expected text and status. Undo in the Explorer filter affected only that field. [Packaged macOS window](sql-workspace-macos.png)

The Debian amd64 DEB launched as an unprivileged user under Xvfb with WebKitGTK 2.50.6-1~deb12u2. The tester used the normal GTK password field and saved profile, pasted a CTE in Monaco, restored the exact draft with Undo and exercised all three execution scopes. The journal contained six SQL operations, all completed in one editor session. The grid and inspector distinguished bigint 9007199254740993, SQL NULL, empty text and bytes 00 FF. The server observed three TLS 1.3 sessions for the profile test, catalog and editor. The session-only password expired after app restart. A separate GNOME Keyring 42.1-1+b2 check reconnected after restart with the stored device credential. The build manifest and package log are under `target/linux-x86_64/runs/8c12d89b7d/`.

The Windows build produced a PE32+ x86-64 GUI executable and NSIS installer using the locally cached Windows SDK. Native installation and WebView2 have yet to run on a Windows machine.

## Reproduce the checks

The Parameters inspector uses these same execution scopes. It displays authored placeholders and submits the reviewed values with the captured PostgreSQL statements. [PostgreSQL editor parameters](sql-parameters.md)

Use the disposable development fixture from the repository README. Run these commands from the checkout.

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-sql-text --test fixture -- --ignored
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-application --features fixtures --lib editor::tests -- --ignored --test-threads=1 --nocapture
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop workbench::tests -- --ignored
python3 scripts/check-postgres-tls.py --ssh --profiles
pnpm desktop:build
pnpm desktop:test
```

On macOS, build with `pnpm tauri build --ci --bundles app,dmg -- --locked`, mount the DMG, then pass its executable to the fixture. The test opens a real window through Launch Services. It uses Accessibility and a disposable TLS reader. The optional screenshot captures that application window.

```sh
python3 scripts/check-postgres-tls.py --desktop /Volumes/DataStratum/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-sql-ui
```

For Debian packaging, SQL interaction, GTK credential entry and Secret Service persistence, use the local Docker smoke. [Debian reproduction](../../infrastructure/linux-smoke/README.md)

Revision 2 uses the PostgreSQL 16 grammar, UTF-8 and standard-conforming strings. Source is capped at 512 KiB and a run at 128 statements. Drafts and result navigation belong to the open tab. [Earlier profile and platform evidence](m0.md)
