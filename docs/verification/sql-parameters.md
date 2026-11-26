# PostgreSQL editor parameters

The native desktop commands in `2f52216` support named and positional parameters in PostgreSQL queries and DML. The Parameters inspector is in visual review. [Interactive concept](../design/sql-parameters-v1/index.html) · [Engineering decision](../adr/0004-native-results.md#editor-parameters)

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

## Checks on macOS arm64

- The source planner preserves native array slices, SQL/JSON delimiters, comments, literals, quoted identifiers and utility statements with their own positional arguments. It maps the database error position back into the original Unicode editor document. Formatting validates placeholder identity and boundaries. [Planner tests](../../crates/sql-text/tests/parameters.rs)
- All 18 editor service fixture tests passed on PostgreSQL 16.16. The four parameter cases checked numeric and bigint precision, bytea, null and empty text, reused keys, scoped Unicode selections and changes to a retried request. A batch with a missing binding for its second statement left the first statement’s temporary table empty. Retrying a confirmed write produced exactly one row. [Editor fixtures](../../crates/application/src/editor/tests.rs)
- The Tauri test runtime routed the production desktop commands under the app’s shipping capabilities. Local discovery returned each original placeholder's UTF-16 location and its explicit cast where recognized. The command worked while disconnected and was restricted to the main workbench window. With the disposable reader, the regular open, start, peek, page and close commands returned `9007199254740993.0700`, a true SQL NULL test, zero-length text and a timestamp normalized to UTC with all six fractional digits. PostgreSQL returned `42P18` for a separate expression with an indeterminate parameter type. Omitting a binding's value field was rejected before a batch existed. [Desktop IPC tests](../../apps/desktop/src-tauri/src/editor_commands/parameter_tests.rs)
- The production React/Monaco bundle passed the existing desktop browser suite on Chromium 149. The formatter kept named and positional placeholders intact, kept numeric casts attached, and restored the original text with Undo. [Browser check](../../apps/desktop/scripts/sql-workspace-browser.mjs)
- The macOS arm64 release executable started its native WebView, connected through verified TLS as a restricted fixture reader and displayed a real catalog object. The parameter interactions in the design preview use simulated data. [TLS smoke](../../scripts/check-postgres-tls.py) · [Visual review](../design/sql-parameters-v1/review.md)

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
