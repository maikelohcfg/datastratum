# PostgreSQL query builder

The native service compiles a structured query against a PostgreSQL catalog captured for one Data tab. It supports an optional INNER or LEFT join through one outgoing, enforced foreign key, including every pair of columns in a composite key. Users can project and rename fields, combine typed filters with AND, group ordinary output fields, aggregate, sort by output position and set a limit of 1–1,000 rows. The desktop visual concept is pending maintainer approval. [Interactive revision 1](../design/query-builder-v1/index.html) · [Native design](../adr/0004-native-results.md#postgresql-query-builder)

## Database conformance

Local verification uses macOS 27.2.1 arm64 and the disposable PostgreSQL 16.16 development fixture. The paid-orders query joins customers, filters on status, counts orders and sums exact numeric totals. Generated SQL and an independently written SELECT returned matching rows and PostgreSQL result types. Cases also cover LEFT joins with missing references, composite key order, empty grouped results, quoted identifiers, significant text whitespace and literals containing quotes, line breaks and backslashes under both PostgreSQL string settings. Revalidation detects changed source identities, replaced view definitions and revoked column grants on the joined target. [PostgreSQL fixture cases](../../crates/postgres/tests/query_builder.rs)

All nine driver conformance cases passed. The type comparison used real PostgreSQL view metadata for 25 projected field types and 87 aggregate expressions. Other cases verified that validating a foreign key makes it eligible, disabling its enforcement removes it, and reenabling it restores the join. A separate login as the fixture reader verified the seeded query under its own read-only transaction defaults.

## Desktop native handoff

The native workbench test opens the fixture as `ds_reader`, selects `public.orders` and captures its relationship to `public.customers`. A second Data tab cannot consume the first tab's catalog. Two concurrent deliveries of one handoff request return the same editor. Changed inputs and released requests are rejected. A release can arrive before its open. The activity journal records zero SQL operations through preview and handoff.

After four newer catalog captures and closure of the source Data tab, a replay recovers the original SQL and editor. The workbench acknowledges delivery, edits the draft, explicitly runs it in the regular editor and compares all 100 customer groups with independently written SQL. The preview preserves the PostgreSQL types for customer ID, customer name, order count and paid total. A delayed request release leaves an adopted editor’s transaction open until explicit rollback. This test exercises the native workbench services behind Tauri. The interactive concept runs with synthetic data in the browser. [Desktop fixture test](../../apps/desktop/src-tauri/src/workbench/builder_tests.rs)

Run the native checks from the repository root with the small development fixtures running.

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test query_builder -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role reader -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop workbench::builder_tests -- --ignored
```
