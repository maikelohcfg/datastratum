# Workspace jobs, CLI and formatter plugins

On December 2, 2026, macOS 27.2.1 arm64 ran the Rust host, the compiled renderer and native CLI against disposable PostgreSQL 16.16 over verified TLS.

| Entry point | Observation |
|---|---|
| Tauri schedule commands | A reviewed profile and private output directory produced a portable schema snapshot and a custom archive. Matching pg_restore 16.16 found the expected table data entry. The fixture exercised three occurrences, cancellation, uncertain shutdown, recovery and revocation. |
| SQL Results → formatter | A separately built Go process negotiated the formatter protocol, received the cached page once and wrote the reviewed Markdown output. Checks preserved decimal precision, SQL NULL, empty text, binary data and Markdown escaping. Duplicate Start returned the original run. |
| Native plugin host | Tests covered signature verification, changed package bytes, a different target, disabled or removed installation, worker crash, cancellation and publication to an unused path. |
| CLI | One fixture captured two real schemas before and after adding a column, observed that difference offline, exported the same table as CSV, JSON and Parquet and ran the reviewed snapshot → dump → archive verification job. The scheduled and CLI snapshots use the same versioned content encoding. |
| Compiled renderer | Chrome exercised activation, historical definitions, cancellation, shutdown, plugin installation and cached-page export. The wide SQL result test mounted fewer than 400 of 6,912 cells and reached the last row and column using the keyboard. |

The source fixtures and independent release qualification record identify which checks require databases, a compiler or an installed package. Use the fixtures' disposable state and a matching PostgreSQL utility directory. The local scheduling example contains no endpoint or credential.

[CLI fixture](../../apps/cli/tests/workspace_workflow.py) · [Example workspace](../design/workspace-schedules-v1/example/datastratum.yaml) · [Scheduler](../../apps/desktop/src-tauri/src/schedules.rs) · [Plugin host](../../crates/plugin-host/src/lib.rs) · [Compiled workbench test](../../apps/desktop/tests/m6-extensions-browser.mjs) · [Release candidate record](release-candidate.md)
