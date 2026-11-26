# PostgreSQL estimated execution plans

The M2 estimate workflow uses the PostgreSQL planner on the selected SQL editor’s connection. A user can estimate the current statement or a selection containing one complete statement. The estimate has its own request ID and receipt. Existing query results and an active user transaction belong to the editor. [M2 implementation plan](../implementation-plan.md#m2--daily-query-and-data-workbench)

## Native behavior and checks

The checks ran on macOS 27.2.1 arm64 with the project-owned PostgreSQL 16.16 development fixture. All 21 editor service cases passed. One offline and five live estimate tests passed through Tauri's test runtime using the desktop command handlers and main-window permissions. The production TypeScript build, generated contract check and existing Chromium 149 workbench suite also passed. The new Plan tab is an interactive prototype under maintainer review. [Desktop command tests](../../apps/desktop/src-tauri/src/editor_commands/estimate_tests.rs) · [Interactive visual review](../design/sql-estimate-v1/index.html)

- Offline discovery found the scope and original UTF-16 parameter offsets in a draft with Unicode and CRLF. It rejected a clipped statement, multiple selected statements, whole-tab scope, and explicit utility or EXPLAIN commands. The grammar distinguishes a real `SELECT INTO` clause at any depth from the alias in `SELECT 1 AS into`. [Source eligibility tests](../../crates/sql-text/tests/estimate.rs)
- Live command tests estimated INSERT, UPDATE, DELETE, MERGE and a data-changing CTE. Reading the session's temporary table afterward confirmed its original contents. A request with the same ID and identical source and bindings recovered the existing receipt. Changing the captured input was rejected.
- An estimate that failed during planning returned SQLSTATE `22012`. A separate test held an exclusive lock on the editor's temporary table and observed PostgreSQL waiting before cancelling. The confirmed cancellation returned `57014`. Both cases preserved the active caller transaction, its earlier work and the previous SQL result. The editor could still use its own identically named savepoint. [Pinned editor checks](../../crates/application/src/editor/tests/estimate.rs)
- Inside an open transaction with `SET LOCAL ROLE ds_reader`, the editor obtained a plan for a SELECT on `public.orders`. PostgreSQL denied the UPDATE estimate with `42501`. A subsequent query confirmed that the restricted role was still active on the same transaction.
- Disconnecting only the fixture backend that held the estimate produced an unavailable estimate, an unknown transaction state and an `outcome_unknown` activity record. The earlier result remained readable. The editor rejected further execution on the lost connection.
- The default receipt contains structural fields. The native JSON matcher compared an explicit request on the original editor against PostgreSQL's own output byte for byte. The native plan can contain aliases, filter text and bound values. A different editor, a superseded request, a closed editor and a secondary WebView cannot retrieve it. The loss of a physical connection during an ordinary SQL run also retires access to its earlier plan JSON. The journal recorded the operation type and outcome with no private query text or values. [Desktop command tests](../../apps/desktop/src-tauri/src/editor_commands/estimate_tests.rs)

The driver accepts up to 256 KiB of PostgreSQL plan JSON, 256 structural nodes and 32 levels. It preserves the server's decimal spelling and estimated counts beyond JavaScript's exact integer range. Width is the estimated average number of bytes per row. When a bound is exceeded, the operation reports a limit instead of presenting an incomplete tree. The driver's local 8-second statement and 5-second lock timeouts respect a shorter user setting. The private transaction or savepoint restores the original settings when planning ends. [PostgreSQL driver](../../crates/postgres/src/estimate.rs) · [Structural limit tests](../../crates/postgres/src/estimate/tree.rs)

PostgreSQL also uses SQLSTATE `57014` for its own statement timeout. The driver reuses a session after an in-flight cancel when it can identify the server's user-cancel acknowledgement. An ambiguous race, lost connection or unrecognized localized response retires the connection and reports an unknown transaction. Opening a new editor creates a new connection. [Cancellation handling](../../crates/postgres/src/estimate.rs)

Run the native checks from the repository root with the local development fixture available.

```sh
cargo test --locked -p datastratum-sql-text --test estimate
cargo test --locked -p datastratum-postgres --lib estimate::tree::tests
cargo test --locked -p datastratum-desktop --bin datastratum-desktop editor_commands
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-application --features fixtures --lib editor::tests -- --ignored --test-threads=1
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop editor_commands::estimate_tests -- --ignored --test-threads=1
```

The Windows x64 desktop host passed `cargo xwin check --locked --offline --release --target x86_64-pc-windows-msvc -p datastratum-desktop --bin datastratum-desktop` on macOS with the cached SDK. Runtime verification on Windows still needs a local Windows installation.

## Reproduce the visual review example

The reference plan came from the development fixture on PostgreSQL 16.16 with 1,000 orders. The desktop draft uses `:customer_id`. The equivalent PostgreSQL protocol parameter is `$1`, bound separately to the text `16`. From the repository root, open the fixture reader with `python3 scripts/fixtures/manage.py exec --target development --role reader -- psql -X`. In a version of psql supporting `\bind`, enter the following.

```sql
EXPLAIN (FORMAT JSON, ANALYZE FALSE)
SELECT o.id, o.total, c.name
FROM public.orders AS o
JOIN public.customers AS c ON c.id = o.customer_id
WHERE o.customer_id = $1::bigint
ORDER BY o.placed_at DESC
LIMIT 5
\bind '16'
\g
```

| Plan node | Parent | Relation or index | Startup cost | Total cost | Estimated rows | Average width (bytes) |
| --- | --- | --- | ---: | ---: | ---: | ---: |
| Limit | — | | 0.28 | 18.05 | 5 | 34 |
| Nested Loop | Limit | | 0.28 | 35.83 | 10 | 34 |
| Index Scan | Nested Loop | orders · orders_customer_lookup | 0.28 | 32.45 | 10 | 31 |
| Materialize | Nested Loop | | 0.00 | 3.25 | 1 | 19 |
| Seq Scan | Materialize | customers | 0.00 | 3.25 | 1 | 19 |

PostgreSQL reports costs in planner units. The Limit cost accounts for requesting the first five rows. Other datasets, indexes, statistics or server settings can produce a different plan for this query. [PostgreSQL 16 EXPLAIN](https://www.postgresql.org/docs/16/sql-explain.html) · [Reading a PostgreSQL plan](https://www.postgresql.org/docs/16/using-explain.html)
