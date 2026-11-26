# PostgreSQL estimated execution plans

The M2 estimate workflow uses the PostgreSQL planner on the selected SQL editor’s connection. A user can estimate the current statement or a selection containing one complete statement. The estimate has its own request ID and receipt. Existing query results and an active user transaction belong to the editor. [M2 implementation plan](../implementation-plan.md#m2--daily-query-and-data-workbench)

## Native behavior and checks

The native-service checks ran on macOS 27.2.1 arm64 with the project-owned PostgreSQL 16.16 development fixture. All 21 editor service cases passed. One offline and five live estimate tests passed through Tauri's test runtime using the desktop command handlers and main-window permissions. The generated contract check passed. The maintainer approved revision 1 for the desktop on 25 November 2026. [Desktop command tests](../../apps/desktop/src-tauri/src/editor_commands/estimate_tests.rs) · [Design approval](../design/sql-estimate-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#inspect-a-postgresql-estimated-plan)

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

## Desktop interaction checks

The full desktop browser suite passed, including six estimate scenarios that exercised the production React and Monaco bundle with a controlled desktop bridge in Chromium 149.0.7827.55 on macOS arm64. They covered a bound selection, explicit confirmation, changing SQL or bindings, navigating a plan by keyboard and retaining a previous result after losing the editor session. They also checked cancellation, statement boundaries at the end of a document, late replies from earlier estimates and status recovery. A lost reply triggered a status lookup for the original request. The harness counted estimate requests and ordinary SQL starts independently. [Browser checks](../../apps/desktop/scripts/sql-estimate-browser.mjs)

The design review exercised the production bundle with the five-node order lookup below in Chromium 158.0.8127.88. A check at widths of 1440, 1280, 1100, 760 and 390 pixels confirmed that the column headings fit with a wider system font and enlarged text. At 390 pixels users can read total cost and estimated rows in the tree, open node details to read startup cost and row width, and return keyboard focus to the same node. [Approved keyboard and layout behavior](../design/sql-estimate-v1/review.md#keyboard-and-verification)

From the repository root, build the production renderer and run its workbench checks.

```sh
pnpm desktop:build
pnpm desktop:test
```

## Local development packages

The packages contain implementation `e5490b8` and column-sizing correction `9dcd68c`. On macOS 27.2.1 arm64, the executable on the read-only mounted disk image matched the executable in the built app bundle byte for byte. The mounted app launched its WebView and rendered a catalog object using a restricted PostgreSQL login over verified TLS. The x64 Windows installer was cross-built on macOS. Installation and WebView2 interaction on Windows remain unverified.

The macOS workbench retained the fixture value `74041` from a previous query while the tester selected a two-line count query, reviewed its bound values, dismissed the review and explicitly confirmed a fresh estimate. The displayed Aggregate had total cost `41.92`, one estimated row and width 8 bytes. Its child Seq Scan on `desktop_tls_sample` had total cost `41.88`, 13 estimated rows and width 0 bytes. Both matched an independent PostgreSQL 16.16 plan for that reader. The original-statement dialog kept the two placeholders. An invalid integer then produced SQLSTATE `22P02`, and the previous result was still readable. The journal recorded one ordinary query and two estimates on the same editor. [Mounted macOS screenshot](sql-estimate-macos.png) · [macOS accessibility check](../../scripts/macos-estimate-ui.m) · [Database and journal assertions](../../scripts/mac_estimate_acceptance.py)

On Debian 12 amd64, the packaged WebKitGTK 2.50.6 workbench estimated a selected query that read `sample_id` with two bound parameters. Its Seq Scan on `desktop_tls_sample` showed total cost `41.88`, 13 estimated rows and width 4 bytes. The original-statement dialog contained just the selected SQL, including its placeholders. The previous result still contained `74041` and the exact decimal `9007199254740993.0700` after both a successful estimate and an independent planning failure with SQLSTATE `22P02`. The session-only profile workflow made six TLS 1.3 connections. Its private journal distinguished the two estimates from the eleven ordinary statements. Both estimates belonged to the editor that supplied the previous result. Their event records had no affected-row counts, and the stored activity files contained none of the fixture's private markers. [Packaged Debian screenshot](sql-estimate-linux.png) · [Debian accessibility check](../../infrastructure/linux-smoke/profile-ui.py)

Run the packaged interaction check for the local platform from the repository root. The macOS accessibility check uses an unlocked desktop. The Debian runner uses an isolated Xvfb display in the local Docker environment.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop --mac-estimate-ui --mac-screenshot /tmp/datastratum-mac-plan.png
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui session --linux-estimate-screenshot /tmp/datastratum-debian-plan.png
```

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS Apple Silicon DMG | 10,236,335 | `e36f385207875caff31b905227a9c87c38c043c0c4442638f030e07461614ea0` |
| Debian amd64 DEB | 12,378,618 | `e06faf79695201bba6b8d77f3d06308a49f8e133f68640304179181157cccf63` |
| Windows x64 NSIS | 6,479,120 | `b11c5960886d88588ef7483b5771cc0e7cafd8b3291a57c047ce65657aff1e08` |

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
