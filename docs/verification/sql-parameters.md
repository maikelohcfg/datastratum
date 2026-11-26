# PostgreSQL editor parameters

The Parameters inspector binds named and positional values for PostgreSQL queries and DML. The maintainer approved revision 1 on 25 November 2026. Rust identifies parameter occurrences in the original SQL, and the desktop sends values through PostgreSQL’s prepared-statement protocol on the editor’s existing session. [Using SQL parameters](../../apps/desktop/README.md#use-sql-parameters) · [Approved concept](../design/sql-parameters-v1/review.md) · [Engineering decision](../adr/0004-native-results.md#editor-parameters)

## Binding behavior

With the following draft, Run statement on the first SELECT requires `:status` and `:minimum`. Run all also requires `$1`. The supplied value for `:status` serves both statements. Values belong to the captured run, including its exact source and selection.

```sql
SELECT id, total FROM public.orders
WHERE status = :status AND total >= :minimum::numeric
ORDER BY id LIMIT 10;

SELECT count(*) FROM public.orders
WHERE status = :status AND customer_id = $1::bigint;
```

Names are case-sensitive ASCII identifiers up to 63 bytes. Positional keys range from `$1` to `$65535` and can be sparse. A run accepts up to 128 distinct keys, 64 KiB per value and 256 KiB for all keys and values combined. Explicit null binds SQL NULL. An empty string binds zero-length text. PostgreSQL determines the type from its SQL context. For an ambiguous expression, adding a cast such as `::numeric` supplies the type. [PostgreSQL parameter types](https://www.postgresql.org/docs/16/sql-prepare.html)

## Native planner and execution checks on macOS arm64

- The source planner preserves native array slices, SQL/JSON delimiters, comments, literals, quoted identifiers and utility statements with their own positional arguments. It maps the database error position back into the original Unicode editor document. Formatting validates placeholder identity and boundaries. [Planner tests](../../crates/sql-text/tests/parameters.rs)
- All 18 editor service fixture tests passed on PostgreSQL 16.16. The four parameter cases checked numeric and bigint precision, bytea, null and empty text, reused keys, scoped Unicode selections and changes to a retried request. A batch with a missing binding for its second statement left the first statement’s temporary table empty. Retrying a confirmed write produced exactly one row. [Editor fixtures](../../crates/application/src/editor/tests.rs)
- The Tauri test runtime routed the production desktop commands under the app’s shipping capabilities. Local discovery returned each original placeholder's UTF-16 location and its explicit cast where recognized. The command worked while disconnected and was restricted to the main workbench window. With the disposable reader, the regular open, start, peek, page and close commands returned `9007199254740993.0700`, a true SQL NULL test, zero-length text and a timestamp normalized to UTC with all six fractional digits. PostgreSQL returned `42P18` for a separate expression with an indeterminate parameter type. Omitting a binding's value field was rejected before a batch existed. [Desktop IPC tests](../../apps/desktop/src-tauri/src/editor_commands/parameter_tests.rs)
- The production React/Monaco bundle passed the existing desktop browser suite on Chromium 149. The formatter kept named and positional placeholders intact, kept numeric casts attached, and restored the original text with Undo. [Browser check](../../apps/desktop/scripts/sql-workspace-browser.mjs)

Run the checks against the project’s local development fixture from the repository root.

```sh
cargo test --locked -p datastratum-sql-text --test parameters
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-sql-text --test fixture -- --ignored
cargo test --locked -p datastratum-desktop --bin datastratum-desktop editor_commands::parameter_tests
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-application --features fixtures --lib editor::tests -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop editor_commands::parameter_tests::normal_editor_commands -- --ignored
pnpm desktop:build
pnpm desktop:test
```

## Desktop checks

The production TypeScript and Vite build passed. The complete desktop browser suite passed on macOS arm64 in Chromium 149.0.7827.55 with a controlled native bridge. Six parameter scenarios checked the three execution scopes, exact multiline text and large numerics, NULL and empty text, double activation, per-editor isolation, review invalidation and recovery after a lost start acknowledgement. When the final parameter check was held open and the user switched tabs, the late reply issued zero starts for the old editor. [Production browser scenarios](../../apps/desktop/scripts/sql-parameters-browser.mjs)

A second browser pass in Chromium 158.0.8127.88 checked the layout at 1440, 1100, 760 and 390 pixels. The final action stayed visible. Resuming typing while an initial scope lookup was still pending kept keyboard focus and the new text in Monaco, including at 390 pixels. [Approved layout](../design/sql-parameters-v1/review.md)

The Debian 12 amd64 package ran its WebKitGTK 2.50.6 workbench against PostgreSQL 16.16 over TLS 1.3. The tester supplied `9007199254740993.0700`, empty text and SQL NULL, chose **Keep editing** and checked that the preceding result was still on screen. A fresh review and **Run 2 statements** returned that exact decimal twice, the two distinct text/null states, and fixture row 74041. A second run with an ambiguous parameter opened **Messages** on SQLSTATE `42P18` and marked its next statement **Not run**. The local journal recorded the expected operation counts and states and contained no copy of the bound decimal. [Packaged workbench screenshot](sql-parameters-linux.png) · [Debian UI checks](../../infrastructure/linux-smoke/profile-ui.py)

The local development packages contain the implementation in `c9b8f8a`. On macOS 27.2.1 arm64, the executable in the read-only disk image matched the app bundle byte for byte, loaded the workbench and displayed a PostgreSQL catalog object over verified TLS. The macOS console was locked during this run, so interaction with the packaged inspector through Accessibility remains pending. The Windows x64 installer was cross-built on macOS. Native installation and WebView2 interaction on Windows remain unverified.

| Local development package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS Apple Silicon DMG | 10,025,356 | `30ed3756a2377b5df15d51527fde4db70ee0552999ba5bccd71a1b71be9007f4` |
| Debian amd64 DEB | 12,197,936 | `742de696afdfe6a8b9f816cde23ff10496447ca64c6de9a77e8f82681929172b` |
| Windows x64 NSIS | 6,372,556 | `d8a13fb27a5a9b17256425e7b0da6a764a3922a48be8bdeaa6f381c80db3331b` |

To exercise the packaged inspector with disposable TLS connections, run the command for the target platform. The macOS accessibility driver needs an unlocked desktop session.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-parameters-ui
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui session --linux-screenshot /tmp/datastratum-parameters.png
```
