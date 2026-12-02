# Technical POC release qualification

The acceptance unit is one fixture on one identified build, engine and OS. A passing native command test establishes database behavior. Installing the candidate package establishes the additional installer, bundled assets, WebView, path and sidecar behavior exercised in that run. The release engineer compares the checksum in each receipt with the candidate manifest before promotion. [Milestones and acceptance observations](../implementation-plan.md#acceptance-record)

## Ten-scenario evidence and reproduction

Run the named checks from a clean checkout with Python 3.11+, Docker and the contributor tools for the selected fixture. `--list` prints the exact underlying commands and package requirements. Source and utility fixtures need the locked Rust toolchain. The real inference fixture needs a local Ollama server with Qwen 2.5 1.5B already installed. The actual-client fixtures require stock Codex CLI, the native formatter fixture requires Go, and scheduled backups require compatible `pg_dump` and `pg_restore`. Runtime users need the optional tools only for the features that use them. [Fixture setup](../../fixtures/README.md) · [Native utility discovery](postgres-backup-restore.md) · [SDK setup](../plugin-development/README.md)

```sh
python3 scripts/release/qualify.py --list
python3 scripts/release/qualify.py stdio-revocation
python3 scripts/release/qualify.py million-orders --deb /path/to/DataStratum.deb --sha256 "$DEB_SHA256"
python3 scripts/release/qualify.py macos-chart --dmg /path/to/DataStratum.dmg --sha256 "$DMG_SHA256"
```

Each invocation writes a new record to `target/verification/release/<run>/receipt.json`. The record includes the check name, native or package entry point, host, timestamps, exit status, source revision and dirty-worktree fingerprint when applicable. Package runs calculate SHA-256 before and after exercising the supplied artifact. A changed input produces an `inputs-changed` receipt. A crashed invocation leaves a started receipt. Preserve the complete fixture's database and UI checks alongside this run record. [Qualification runner](../../scripts/release/qualify.py)

| Scenario and owner | Prior or current evidence | Repeat on the candidate |
| --- | --- | --- |
| 01 · Unified workbench · driver leads | PostgreSQL, MySQL and MariaDB, SQLite, DuckDB, MongoDB, Redis and Valkey have native browser evidence. The SQL Server adapter has local codec and batch checks. A real verified-TLS SQL Server 2022/2025 run still requires a supported x64 host. [SQL Server conformance](../../crates/sqlserver/README.md) · [MySQL/MariaDB](mysql-mariadb-catalog.md) · [MongoDB](mongo-collections.md) · [Redis/Valkey](redis-valkey-keys.md) | Run the POC-01 catalog checks, provision the dedicated x64 SQL Server fixture and run `sqlserver-tls`. Inspect actual SQL Server discovery, typed output and cancellation in the installed workbench. |
| 02 · Million orders · workbench/QA | Debian AMD64 product `cb3a03b` exported 1,000,000 rows and 56,614,896 bytes during interactive paging and edits. Independent reads verified rollback, commit, related navigation and the full CSV digest. [Measurements](m2-scale.md) | `million-orders` on the exact DEB. Record the candidate installer hash and compare row/byte digests, concurrent input latency and peak memory. |
| 03 · Schema sync · schema engineering | Product `739d1d5` exercised stale approval, reviewed plan application and fresh verification. The installed Debian workflow checked a real PostgreSQL commit; the macOS app reopened real receipts. [Migration checks](postgres-migration-apply.md) | `migration-stale` and `migration-uncertain` on the exact DEB. |
| 04 · Cross-engine transfer · data engineering | Product `73973b1` transferred 100,000 customers in 100 transactions on Debian AMD64. Independent connections reconciled all seven values and the extra destination row. Native macOS tested an acknowledgement lost after a real commit. [Transfer and reconciliation](postgres-mysql-transfer.md) | `transfer-100k` on the candidate, then `transfer-recovery` on the disposable TLS fixture. |
| 05 · Embedded AI · provider/security | macOS ran actual local Qwen inference and PostgreSQL 16.16. The installed Debian workbench exercised review and fresh verification with a scripted provider. The recording commit is `ac2a7e0`. [Model, approval and packages](postgres-ai-index-review.md) | `local-model-index` for inference and `installed-index` for the packaged UI. Check the real index before and after human approval. |
| 06 · External AI · MCP | Stock Codex 0.159.2 discovered granted metadata and compared eight differences against a live PostgreSQL fixture. The packaged Debian companion opened the reviewed plan and enforced revocation. Separate companion-process cases exercised a closed desktop. [Pairing](mcp-pairing-grants.md) · [Comparison](mcp-schema-comparison.md) | `codex-comparison`, `codex-proposal`, `installed-comparison` and `stdio-revocation`. |
| 07 · Authorization · independent QA/security | Stock Codex and a separate database observer saw exactly one approved staging edit. Replayed decisions, changed values, lost acknowledgements, revoked grants and withdrawn writer rights were exercised. Debian's packaged UI drove an actual approved write. [Guarded staging proposal](mcp-postgres-row-proposal.md) · [Disclosure limits](mcp-postgres-row-read.md) | `staging-guards`, `stdio-revocation` and `installed-approval`. Include a denied client, denied operational authority and independent post-write reads. |
| 08 · Local analytics · analytics | Revision `c5ad438` passed 50 actions on each of the Apple Silicon DMG and Debian DEB using DuckDB 1.4.2. Native values, exported Parquet, grouped results, chart and saved definition were checked. [Analytics checks](duckdb-analytics.md) | `debian-chart`, `macos-chart` and `duckdb-native`. Prepare the pinned DuckDB synthetic input files first. |
| 09 · External plugin · plugin engineering | Native revision `0cd181d` installed a separately built Go formatter, passed a retained real PostgreSQL page through the worker protocol and compared its Markdown bytes. The host suite covers incompatible, cancelled and failed workers. [Example and reproduction](../plugin-development/README.md) | `go-formatter` and `plugin-boundaries`. Exercise trust, execution, output selection and recovery through the candidate installer. |
| 10 · Portability · workspace/release | Earlier Apple Silicon and Debian packages opened the same shareable workspace. Windows NSIS extraction established contents and architecture. The macOS native scheduler fixture exercised development-profile trust, three real PostgreSQL 16.16 backup occurrences, cancellation and interrupted output verification. The private journal fixture separately reopens a prior journal and skips a missed due time. [Portable workspace](portable-workspace.md) · [Schedule fixture](../../apps/desktop/src-tauri/src/schedules/acceptance.py) | `macos-workspace`, `debian-workspace`, `scheduled-backup` and `schedule-restart`. Use the same workspace and native credential mapping on Windows, macOS and Linux. Verify the installed CLI's saved query and job and a missed occurrence after an actual desktop exit. |

## Platform release checks

| Target | Available evidence | Remaining candidate check and owner |
| --- | --- | --- |
| Windows 11 x64 | Earlier NSIS payloads were cross-built and extracted as AMD64 PE files. A workflow exists to install and launch on Windows. [Package coverage](portable-workspace.md) · [Native workflow](../../.github/workflows/native.yml) | Windows QA installs the candidate on a clean Windows 11 x64 machine, runs WebView2, native credential/MCP transport, saved query, scheduler and SQL Server fixture, then records the installer hash. |
| macOS Apple Silicon | Mounted DMGs ran on macOS 27.2.1 arm64. Earlier feature records identify their per-package hashes. [DMG evidence](portable-workspace.md) | macOS QA repeats the selected checks against one mounted candidate, including CLI/MCP paths, signing and initial network behavior. |
| macOS Intel | Apple Silicon measurements cover arm64 execution. | macOS QA installs and launches the x86_64 product on Intel hardware, verifies the loaded native engine libraries and repeats the saved workspace and SQL. |
| Debian AMD64 | Earlier DEBs installed under an unprivileged Debian 12 user with actual WebKitGTK and live databases. This host uses x64 emulation on Apple Silicon. [Installed evidence](m2-scale.md) | Linux QA runs the exact DEB in the isolated desktop, records the installer and runtime package versions, then repeats performance work on reference hardware. |
| Ubuntu and Fedora x64 | The earlier portable-workspace DEB launched in a fresh Ubuntu 24.04 x64 userspace with WebKitGTK 2.52.6. The closed-desktop MCP response matched. The disconnected app and its traced children made zero IPv4/IPv6 destination calls during startup and six seconds idle. The Fedora 44 test image is ready. [Platform scope](../foundation.md) · [Native workflow](../../.github/workflows/native.yml) | Linux QA installs the candidate in each clean distribution runtime, checks linked dependencies, launches the workbench, runs bundled CLI and checks default network behavior. Fedora requires a compatible artifact. |

## Performance and release disposition

The reference target is an 8-core, 16 GB SSD machine. The milestone calls for approximately two seconds to readiness, 150 MB idle memory including WebViews, a 50 MB core installer, 50+ lazy documents and 20+ bounded connections. The earlier million-order test measured real first-page, scroll, cancellation and export behavior. Peak summed RSS under active Debian export was 1.08–1.09 GiB on the Apple Silicon host's emulator. Idle and active-export measurements answer different questions. [M7 targets](../implementation-plan.md#m7--validate-a-release-candidate) · [Million-order raw data](m2-scale.json)

`scripts/release/macos_startup.py` launches the exact mounted DMG through Launch Services and waits for the disconnected workbench's accessible control. It starts with fresh application state and then relaunches with the same state. It attributes RSS to the launched process, its process group, descendants and WebKit helpers identified by macOS. `scripts/release/debian_capacity.py` installs the supplied DEB in a disposable x64 desktop, samples the app and its WebKit processes and checks the database's active native sessions from a separate PostgreSQL connection. Both fixtures record installer size and SHA-256. OS disk caches stay under the OS's control. The first launch with new state is a first-process measurement, and an OS-cache-cold launch requires a fresh boot or VM snapshot. [macOS measurement](../../scripts/release/macos_startup.py) · [Debian measurement](../../scripts/release/debian_capacity.py)

### Measured milestone packages

| Exact package and runtime | First launch with fresh state | Relaunch | Median idle RSS after first launch | Occupied SQL slots |
| --- | ---: | ---: | ---: | --- |
| Apple Silicon DMG `13043f8a…`, macOS 27.2.1, 59,641,890 bytes | 3,489 ms | 558 ms | 231,915,520 bytes | Startup-only check. WebContent, Networking and GPU processes were attributed to this application. |
| AMD64 DEB `21bd563f…`, Debian 12, WebKitGTK 2.50.6 under emulation, 51,024,884 bytes | 4,568 ms | 4,305 ms | 838,604 KiB | 20 blank editors occupied 20 backends plus the catalog. All 20 SELECTs returned distinct checked values. Exit closed all 21 sessions. |

These measurements establish the baseline before deferred editor sessions. The two packages exceeded the 150 MB idle target in this run. These are locally mounted or installed milestone builds with explicit package hashes. Repeat the measurements after changes to tab allocation or startup. [Raw measurements and Ubuntu installation receipt](release-platform-evidence.json)

### Repeat clean distribution checks

The small Docker build contexts contain only test harnesses. The two images pin the official x64 base images and install native runtime packages, accessibility and tracing tools. Package installation and launch run offline as separate steps. The recorded Linux userspace runs under AMD64 emulation on the Apple Silicon host; clean native hardware remains a release-engineering task.

```sh
docker build --platform linux/amd64 -f scripts/release/Dockerfile.ubuntu -t datastratum-release-ubuntu:qa scripts/release
docker build --platform linux/amd64 -f scripts/release/Dockerfile.fedora -t datastratum-release-fedora:qa scripts/release
python3 scripts/release/distro.py ubuntu /path/to/DataStratum.deb
python3 scripts/release/distro.py fedora /path/to/DataStratum.rpm
python3 scripts/release/macos_startup.py /path/to/DataStratum.dmg
python3 scripts/release/debian_capacity.py /path/to/DataStratum.deb
```

Promotion requires a checksum-identified build and per-target execution records. Maintainers should record any accepted exception with the failed check, user impact, owner and decision. Open checks include signed/notarized distribution or an explicit POC distribution decision, upgrade/recovery on the candidate, native Windows and Intel Mac, supported-x64 SQL Server and the remaining clean reference-hardware runs. Each older walkthrough above retains its own build identity. [M8 delivery requirements](../implementation-plan.md#m8--package-and-reproduce)
