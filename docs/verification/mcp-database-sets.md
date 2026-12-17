# MCP database set verification

December 16, 2026 · macOS 27.3 arm64 · Rust 1.96.1 · Node 24.21.0 · pnpm 9.15.0. The local checkout is based on `475aeb62`. This extends the [single-database verification](ai-integrations.md). See [choosing database access](../ai-integrations.md#choose-database-access) for operator instructions and the [architecture decision](../adr/0024-ai-integrations.md#server-database-sets) for authority and expiry rules.

## User workflows

The production frontend passed all 79 browser groups on Chromium 149.0.7827.55. The desktop bridge was simulated. The database set group started with disconnected profiles, searched 182 database entries in a narrow window, preserved choices across a failed and a successful refresh, reviewed only overrides, and checked the full grant. It also exercised a second server, a future set with zero current members, the MariaDB SQL warning and separate approval of results, and revocation of a database while its unsent draft was opening.

The installed Codex CLI 0.159.2 used a temporary home, the STDIO companion, a loopback model endpoint and an isolated PostgreSQL TLS fixture. It exercised empty discovery, a declined request, a selected pair of databases, one-item context pages, the sibling database's catalog, revocation and the original column grant workflow. Both PostgreSQL source hashes matched before and after. No remote model was used.

The packaged macOS debug application used **Add another connection** to share two saved MariaDB 11.4.8 profiles with the same paired Codex session. Each server had two databases with the same names. A column found only on the second server verified which server answered for each of four distinct handles. Removing the first set invalidated its two handles while the second set retained its original handles and catalog access. The test revoked the remaining grants and removed the isolated client entry.

Three more workflows passed in the same app bundle. Manual pairing disclosed no database metadata. Guided installation verified a fresh session with no grants, then revoked access and removed the temporary Codex entry while preserving unrelated settings. The SQLite workflow shared one schema object, refused the other and rejected the old handle after revocation. The file was byte-for-byte unchanged and no sidecar files remained.

## Disposable server tests

The server checks invoked desktop commands and paired two local clients with the desktop host. Only the server workspace was open at grant time. Each run covered duplicate selection, omitted consent, a different client trying to use a review or handle, replay of an accepted review, per-database permissions, stale discovery cursors, explicit refresh, revocation and disconnect. The clients independently exercised a fixed set and a future set on the same connection. The original one-database flow passed on all six engines below.

On each engine the client requested a diagram for a sibling database. After local approval the desktop refused to send the request to the original server workspace. It accepted a fresh approval for the exact database workspace once. Replaying the approval, changing its digest or revoking the set between approval and delivery each prevented the handoff. The test also checked the original workspace when its active database was itself a reviewed member.

| Engine | Additional coverage for database sets |
| --- | --- |
| PostgreSQL 16.16 | A reviewed SQL result came from the intended sibling. A new database appeared only in the future set. Templates were excluded from both bulk modes and a template was shared explicitly. A same-name replacement lost its future grant and the old fixed grant could not read it. An empty future set provided guidance only to its owner. |
| MySQL 8.4.13 and MariaDB 11.4.8 | A newly visible database inherited SQL access. Its result stayed private until review, then matched the intended database. Revoking SQL on a different member left its schema access intact through refresh. |
| MongoDB 8.0.20 | Authenticated and unauthenticated fixtures both discovered the added database with the original expiry and preserved the exclusion of a revoked member. |
| Redis 7.4.12 | Both clients covered all 256 logical databases. Session context pages and database discovery returned exactly the same names and handles, with no duplicate entries. The test exercised zero remaining capacity and a revoked index. |
| Valkey 8.1.3 | Verified the full range of 16 logical databases and kept a revoked index out of subsequent discovery. |

Separate driver metadata checks passed on PostgreSQL 16.16, MySQL 8.4.13 and MariaDB 11.6.2. The server tests used isolated loopback connections with plain transport. The Codex PostgreSQL check used TLS.

The 256-database case first failed on the default macOS Unix socket buffer. The native listener now reserves a 64 KiB send buffer for a verified local peer. A regression test handed off two 32 KiB payloads in sequence, each in a single write with the reader idle, and verified both after draining. The maximum response size and refusal of partial handoffs are unchanged. The original Redis case passed on rerun.

## Build and test results

Rust formatting, the required non-desktop Clippy check with warnings denied, both generated contract checks and the production frontend build passed. The macOS debug bundle built successfully.

| Rust test configuration | Passed | Failed | Ignored |
| --- | ---: | ---: | ---: |
| Workspace excluding the desktop | 408 | 0 | 159 |
| Desktop | 217 | 0 | 50 |
| Desktop with fixture support | 220 | 0 | 131 |

The counts overlap across build configurations. The live fixture checks above ran separately from ordinary unit tests. An additional desktop Clippy run with fixture support reported the same four warnings as the [earlier desktop check](ai-integrations.md#build-and-coverage-limits) in data movement, profiles, the SQL Server grid and table commands. None of those files changed in this implementation.

## Reproduce

Use the [development prerequisites](../../CONTRIBUTING.md#run-the-checks) and [project-owned fixtures](../../fixtures/README.md). These checks create temporary state. The membership test changes only its own disposable Docker instances. For a single engine add `--engine postgresql`, for example. To reuse a compiled desktop test binary, pass `--test-binary` with its path to either server test or the Codex acceptance script.

```sh
cargo test --locked --workspace --exclude datastratum-desktop
cargo test --locked -p datastratum-desktop --bin datastratum-desktop -- --test-threads=2
cargo test --locked -p datastratum-desktop --features fixtures --bin datastratum-desktop -- --test-threads=2
pnpm desktop:build
pnpm desktop:test ai-database-sets ai-access ai-native-choices assistant-inbox assistant-engines
pnpm desktop:test
python3 scripts/check-server-explorer.py --ai-sets
python3 scripts/check-server-explorer.py --ai
python3 scripts/check-ai-catalog.py
python3 scripts/mcp_codex_acceptance.py
```

The macOS checks require Codex, a local GUI session and accessibility permission for the test harness. They use their own temporary client configuration.

```sh
pnpm tauri build --debug --bundles app --ci -- --locked --offline
app=target/debug/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
python3 scripts/macos_mcp_desktop.py "$app"
python3 scripts/macos_mcp_desktop.py "$app" --server-codex
python3 scripts/macos_mcp_desktop.py "$app" --sqlite-codex
python3 scripts/macos_mcp_desktop.py "$app" --guided-codex
```

## Dependency checks and platform limits

The frontend license check covered 18 runtime packages. Cargo Deny passed licenses and sources. With a refreshed advisory database, Cargo Deny failed for `serde_json` 1.0.154 (RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659). It also warned that version 1.0.229 of `serde`, `serde_core` and `serde_derive` had been yanked.

The npm registry audit via `pnpm audit --audit-level high` reported one critical, one high and one moderate advisory. The blocking findings were Vite 8.1.6 and DOMPurify 3.4.17 through Monaco 0.58.0. These Rust and frontend versions were already present at the base revision. Database set support did not change either lockfile.

SQL Server coverage is limited to compiled Rust checks and the synthetic UI. The x64 live fixture was not run. No Windows, Linux, Intel macOS, remote model or production deployment is covered by this report.
