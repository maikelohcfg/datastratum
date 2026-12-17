# Platforms and performance

This record says which operating systems and packages DataStratum 0.1.0 has run on, how the ten release scenarios were exercised, and what was measured. It describes local candidate builds from 1 to 3 December 2026. Those builds were never published, and later security fixes are not in them, so treat the numbers as a baseline. A release must repeat these checks on the exact installers it publishes; [RELEASING.md](../../RELEASING.md) describes how.

## Platforms

| Target | Package | How it was exercised | Status |
| --- | --- | --- | --- |
| macOS Apple Silicon | DMG, 49.7 MB | Mounted from the disk image on macOS 27.2.1 arm64 and driven through the accessibility API. Later checks used macOS 27.3. | Exercised. Unsigned and not notarized. |
| macOS Intel | DMG, 53.8 MB | Under Rosetta 2 on Apple Silicon: workbench, bundled MCP companion, saved SQL and a reviewed backup. | Needs a physical Intel Mac. |
| Debian 12 x64 | DEB, 60.3 MB | Installed with `dpkg` as an unprivileged user under Xvfb with WebKitGTK 2.50.6, in amd64 containers emulated on Apple Silicon. | Exercised under emulation. |
| Ubuntu 24.04 and Fedora 44 x64 | DEB and RPM, 60.3 MB each | Installed offline in fresh amd64 containers with WebKitGTK 2.52.6 and 2.54.3. Both launched the workbench, CLI and MCP companion. This earlier build attempted no network connection during startup and the six idle seconds that were measured. | Exercised under emulation. |
| Windows 11 x64 | NSIS, 33.4 MB | Cross-built. The archive was extracted and its desktop, CLI, MCP and DuckDB files checked as AMD64 executables with their notices. The CI Windows job is set up to install and launch it; no run of it is recorded. | Not run natively. |

Every package includes the desktop, the `datastratum` CLI, the `datastratum-mcp` companion, the DuckDB runtime and license notices. PostgreSQL backups use the `pg_dump` and `pg_restore` installed on the host.

### Build of 17 December 2026

`scripts/release/candidate.py` built all five installers from one clean revision, `8f9c71a`, on an Apple Silicon Mac with macOS 27.3. The script checked the notices in each one and wrote its checksum. None is signed or published. This build has not repeated the release scenarios or the measurements below.

| Installer | Size | What ran |
| --- | --- | --- |
| macOS Apple Silicon DMG | 58.6 MB | A build from the same sources, made just before a fix to the Linux packaging script, started from its disk image, displayed its page and kept running for 20 seconds. |
| macOS Intel DMG | 63.2 MB | Not started. |
| Windows x64 NSIS | 40.5 MB | Not started. |
| Linux x64 DEB | 70.4 MB | Unpacked and started in the emulated Debian 12 container; the page loaded. |
| Linux x64 RPM | 70.4 MB | Not installed or started. |

## Release scenarios

`scripts/release/qualify.py` runs each scenario against a given package and writes a receipt with the host, timestamps, exit status, source revision and package checksum to `target/verification/release/<run>/receipt.json`.

```sh
python3 scripts/release/qualify.py --list
python3 scripts/release/qualify.py million-orders --deb /path/to/DataStratum.deb --sha256 "$DEB_SHA256"
python3 scripts/release/qualify.py macos-chart --dmg /path/to/DataStratum.dmg --sha256 "$DMG_SHA256"
```

A contributor who had not written the code ran all ten scenarios on the candidate packages. Eight met their criteria; two are partial.

| Scenario | Outcome on the candidate |
| --- | --- |
| 1 · One workbench for every engine | Partial. PostgreSQL, MySQL, MariaDB, SQLite, DuckDB, MongoDB, Redis and Valkey passed. SQL Server needs a live 2022 or 2025 server on supported x64 hardware. |
| 2 · Million-row table | Passed on Debian: browsing, filtering, related rows, edits with conflict, commit and rollback while exporting 1,000,000 orders. |
| 3 · Schema sync | Passed: a stale plan was refused, a fresh plan applied and verified, including after an uncertain commit. |
| 4 · Cross-engine transfer | Passed: 100,000 customers from PostgreSQL to MySQL, reconciled through independent connections. |
| 5 · Built-in assistant | Passed with Qwen 2.5 7B on Ollama: context disclosure matched what was reviewed, and an index proposal was applied only after approval and verified on a fresh connection. |
| 6 · External MCP client | Passed with the Codex CLI: granted metadata, schema comparison, opening a reviewed plan and revocation. |
| 7 · Authorization | Passed: an independent observer saw exactly one approved staging edit. Replayed decisions, changed values, lost acknowledgements, revoked grants and withdrawn write rights were refused or reported. |
| 8 · Local analytics | Passed on Debian and Apple Silicon: a Parquet file joined with a DuckDB table and charted. |
| 9 · External plugin | Passed on Debian: a separately built formatter was loaded, disabled and re-enabled, exported a retained result page and was removed. |
| 10 · Portable workspace | Partial. Passed on macOS and Debian. Needs a native Windows 11 run of the same workspace. |

## Performance

Targets on an 8-core, 16 GB, SSD reference machine: about 2 seconds to a usable window, 150 MB idle memory including WebView processes, a 50 MB installer, 50 open documents and 20 connections. The reference machine has not been used yet. The numbers below come from an Apple M2 Max (12 cores, 32 GB) running macOS natively and Debian under amd64 emulation.

| Measurement | Result |
| --- | --- |
| Startup, Apple Silicon DMG | 1.5 s with fresh state, 0.6 s on relaunch (warm OS caches). |
| Idle memory, Apple Silicon | 244 MB resident for the whole process group; 117 MB physical footprint. Target missed. |
| Startup and idle memory, Debian (emulated) | 4.4 s; about 500 MB proportional memory. Emulation inflates both. |
| Installer size (17 December) | Windows NSIS under 50 MB. Both DMGs, DEB and RPM above. |
| Capacity, Debian | 71 open documents and 20 concurrent editor sessions plus one catalog connection; refusal at capacity and reuse of freed slots. |
| Million-order table, Debian (emulated) | Next page 0.4 to 0.9 s, filter 1.2 s, sort 0.6 s, cancel 1.1 to 1.6 s. Exporting 1,000,000 rows (56.6 MB of CSV) took 20.6 s while browsing. Peak memory about 1.1 GB for the whole container. |
| Million-row export, macOS native | 1,000,000 rows of CSV in 1.3 s; cancellation in under 1 s. |
| Transfer of 64 tables, Linux x64 | 16,447 rows and 67 MB reviewed in 13.8 s and written in 50.5 s with batched writes. |
| Accessibility, Linux x64 (11 December) | Orca 48.1 with AT-SPI 2.56.2 announced the sample shop keyboard route in WebKitGTK with a simulated desktop bridge, and the close prompt and a 20-table SQLite transfer review in the Debian payload. Chromium keyboard routes passed in light, dark and forced colors at 760 × 500, with no axe-core violations in the scanned states. VoiceOver and Windows screen readers were not tried. [Details](desktop-usability.md#keyboard-and-screen-reader-checks) |

## Repeat the checks

```sh
python3 scripts/release/macos_startup.py /path/to/DataStratum.dmg
python3 scripts/release/debian_capacity.py /path/to/DataStratum.deb --metadata-completion
python3 scripts/release/distro.py ubuntu /path/to/DataStratum.deb
python3 scripts/release/distro.py fedora /path/to/DataStratum.rpm
python3 scripts/release/debian_upgrade.py /path/to/earlier.deb /path/to/DataStratum.deb
python3 scripts/inspect-windows-package.py /path/to/DataStratum-setup.exe
```

Open before a public release: signing and notarization, native Windows 11, a physical Intel Mac, native Linux hardware, the reference machine, SQL Server 2022 and 2025 on x64, and a screen-reader pass.
