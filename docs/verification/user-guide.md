# User guide and workbench help

This record covers the guide and contextual help built on the 0.1.2 source tree on 27 December 2026 UTC. It does not establish that a particular installer includes the help command. Check the [release notes](../../CHANGELOG.md) for the version you use.

## What ran locally

- macOS 27.3, Apple silicon (arm64), Node 24.21.0 through pnpm 9.15.0, VitePress 1.6.4, Chromium 149.0.7827.55 and Playwright WebKit 26.5.
- The [built workbench](../../apps/desktop/scripts/workbench-browser.mjs) ran in Chromium with the repository's synthetic desktop hosts. [Guide scenes](../../apps/desktop/scripts/docs-journeys.mjs) drive the same UI used for connection, table, document, key and editor tests. The sample shop and all other records shown are fictional. These checks do not use a server image, account, real password, system picker or AI provider.
- [Context help](../../apps/desktop/tests/context-help-browser.mjs) exercised 25 states in both browsers, including nested dialogs, a Redis draft, connection and file errors, the external assistant access form, local shortcuts and standalone engine commands. The test checked repeated F1, Escape, return of focus, keeping a search open under help, layouts down to 320 px, explicit launch arguments, a simulated browser failure and recovery. No navigation was requested just by opening help.
- [Screenshot capture](../../apps/desktop/scripts/docs-screenshots.mjs) rendered 91 views in light and dark mode, checked the expected F1 topic on each, and blocked requests outside the local preview. The [site checks](../../scripts/docs/check-site.py) verified both versions of each image, app topic paths and fragments, and links between the 30 guide articles, home and error pages.
- [Browser checks](../../apps/desktop/scripts/docs-browser.mjs) ran in Chromium and WebKit. They covered local search for MongoDB aggregation, an anchored Redis edit link, navigation, enlarged images, keyboard dismissal and both themes under `/datastratum/`. The set includes widths 320, 390, 768, 960, 1100 and 1440 px, with every article checked at 320 px. The checks also open all 61 help destinations at desktop width and revisit the document and key headings at 320 and 960 px to catch text hidden behind sticky navigation. A separate local pass decoded all 91 light and 91 dark screenshots and checked heading visibility at 1440 px in Chromium and 390 px in WebKit. A local version label test used `DOCS_RELEASE=v0.1.2`. It did not publish a GitHub release.
- A separate local axe-core 4.11.1 audit checked home, all articles, the search results, enlarged image and desktop help in light and dark mode. It found nested controls in VitePress navigation and search and low-contrast SQL tokens. After the theme fixes, all 68 checks reported no automated violations under the tested WCAG A and AA rules. This does not substitute for a screen reader walkthrough. The site browser tests exercise Space and Enter on a sidebar group, keyboard search navigation, Escape and the active result announcement.
- The macOS desktop host tests exercised topic rejection and the fixed origin. A development binary with the bundled frontend passed the native startup smoke test in a disposable state directory. The Linux environment filter and Windows helper have platform-specific tests. A WebView boot or a simulated command response alone cannot confirm a particular desktop's default browser opened.
- The macOS CLI built from the same sources printed command help and inspected the checked-in Ecommerce job with an isolated state directory. Its job ID, workspace, reference and exact job definition matched the example files. No job, backup or database query ran in this check.

## Workflows represented

| Surface | Example paths |
| --- | --- |
| First use | Usage statistics, sample shop, connections, profiles, SSH, tabs, search, keyboard shortcuts, appearance and help |
| PostgreSQL | Browse rows, parameters, estimated plans, query builder, history, drafts, schema, diagrams, migration, backup, restore and administration |
| MySQL and MariaDB | Distinct server profiles, identity, catalog, SQL results and typed Table Data |
| SQL Server | Login, test failure, database selection, schema-qualified table and T-SQL batches |
| MongoDB | Field selection in a wide collection, filter, update, insert, delete, aggregation and collection diagram |
| Redis and Valkey | Logical databases, prefix groups, scans, edit a string, add and delete, hash fields, keyspace diagram and missing write receipt |
| SQLite | File picker entry point, temporary sample, cell edit, review, SQL, diagram and structure change |
| DuckDB and Parquet | Preview, writable DuckDB table, file permission error, read-only Parquet, SQL, diagram and cross-file analysis |
| Shared tools | Activity, exports, import, transfer, mapping, comparison, private fixtures, workspaces, schedules, formatters, built-in assistant, external client requests and access choices |

The [engine compatibility record](engine-compatibility.md) and [known limits](limits.md) describe separate database and platform tests. Instructions about operating system prompts, command-line usage and third-party tools remain in text. See [maintaining the guide](../maintaining-the-guide.md) for reproduction steps and the tagged publication check.
