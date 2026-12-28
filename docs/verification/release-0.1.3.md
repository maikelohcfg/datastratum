# DataStratum 0.1.3 verification

The [0.1.3 technical preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.3) came from [`f7469832`](https://github.com/maikelohcfg/datastratum/commit/f7469832500b9b8b50cca6dd2bdfcfa3325dbddb) on `main`. The [release workflow](https://github.com/maikelohcfg/datastratum/actions/runs/52155504314) produced five installers. This record covers the GitHub downloads. The Microsoft Store package follows a separate process.

## Files and provenance

We downloaded the release workflow’s draft archive, checked its digest, matched the 16 files to the GitHub draft and compared them again after publication. The SHA-256 manifests and installer entries in the SPDX 2.3 inventories agreed. GitHub verified all five build attestations against the release workflow, the `main` source ref and the full commit. The downloads lack publisher signatures and the Mac images are not notarized.

| Installer | MiB | SHA-256 |
| --- | ---: | --- |
| `DataStratum-0.1.3-1.x86_64.rpm` | 70.9 | `1bb4207d9465237cd3cb863b9e1b7db53ad42dd3b4edd78ce25722f442383ec6` |
| `DataStratum_0.1.3_amd64.deb` | 70.9 | `ff4ccb967951e6e50d423114e4238f27974e47ec7805e10b67e7c3729bc18203` |
| `DataStratum_0.1.3_aarch64.dmg` | 59.1 | `6d423324ecfe78bb7c337f35c77031675de1fbedc06f623303d0b71a2bf11125` |
| `DataStratum_0.1.3_x64.dmg` | 64.5 | `c4c4fa42015d14f3e88ea585b1b60681c17b48701c8d6bac0f6e7a09e79138c9` |
| `DataStratum_0.1.3_x64-setup.exe` | 41.0 | `ac445f7df6ac728a5dd6d3e70dbed30471332336fbe935aa6bfaa26e96fc2baa` |

To verify the DEB in the download directory, run

```sh
gh attestation verify DataStratum_0.1.3_amd64.deb --repo maikelohcfg/datastratum \
  --signer-workflow maikelohcfg/datastratum/.github/workflows/release.yml \
  --source-ref refs/heads/main --source-digest f7469832500b9b8b50cca6dd2bdfcfa3325dbddb
```

## Contextual help and published guide

The desktop shows local instructions for the active view. The user can choose to open the corresponding section of the [illustrated guide](https://maikelohcfg.github.io/datastratum/).

- On macOS 27.3 arm64, the workbench checks used Chromium 149 and WebKit 26.5. Both exercised 25 help journeys. The native Rust test checked the compiled topic list. The guide checks covered search, navigation and layouts from 320 to 1440 CSS pixels. We rendered the 61 help destinations and all 91 illustrated examples. The automated accessibility scan covered 68 states. Manual screen reader coverage remains limited.
- On both downloaded Mac images we checked offline instructions and the destination handed to the browser for 14 topics, including the first launch choice, Home, the connection picker, all ten database and file options and the SQLite sample table. In each Linux guest we captured 16 browser requests with external networking disabled and checked that the first launch preference survived a restart. On Ubuntu, Orca 46.1 and AT-SPI exercised the local help on Home and the sample table.
- Publication triggered the [User guide workflow](https://github.com/maikelohcfg/datastratum/actions/runs/52171063828) on the release tag. We checked all 32 HTML files, the version label on each article, all 61 desktop destinations, navigation targets, the release archive links and every one of the 182 light and dark screenshot files against the tagged source. On the live site we opened the sample shop screenshot, checked its full-size image and confirmed that closing it restored keyboard focus.

## Installer checks

All data came from project fixtures. Database and desktop state was temporary. The Linux tests used separate x86-64 guests on an Apple silicon Mac running macOS 27.3. The DEB ran in Ubuntu 24.04.5 with glibc 2.39 and WebKitGTK 2.52.6. The RPM ran in Fedora 44. Both used a virtual display. The Intel Mac binary ran under Rosetta 2 on an M2 Max.

- Both read-only Mac images passed bundle and ad hoc signature checks. We opened the installed workbench, exercised workspace and profile controls and checked the bundled command-line tools. We also exercised the PostgreSQL utilities.
- The Linux packages ran desktop, CLI and MCP checks. Upgrading the Ubuntu installation from 0.1.2 preserved a private SQL draft, workspace trust and mapping, and a device credential that the upgraded app used to reconnect.
- On Apple silicon, first launch and relaunch took 2,290 and 968 ms. The corresponding memory samples were 242,393,088 and 233,652,224 attributed bytes. Under Rosetta they were 5,645 and 1,230 ms with 212,815,872 and 211,978,240 attributed bytes. These single launch samples do not measure steady-state memory.
- For Windows we inspected the download for the x64 desktop, CLI, MCP companion, DuckDB and notices. The separate Windows Server 2025 CI job built and exercised its own package. The later Store checks below used the published GitHub installer on Windows Server.

### Microsoft Store package

On December 28, 2026 we resubmitted DataStratum 0.1.3 as Store version `1.1.3.0` for Windows x64. The package uses standard MSIX virtualization and declares only `runFullTrust`. It replaces the rejected `1.1.1.0` package. Submission does not establish certification or availability.

- The [Windows packaging run](https://github.com/maikelohcfg/datastratum/actions/runs/52329307994) verified and installed the published NSIS file above. The Windows SDK packed and unpacked the unsigned MSIX with SHA-256 `b283f758ab36e2980b979708993384dec4be8ce82a180492c2701bbc82f7a94b`. All 11 installed program and notice files matched. A second check on macOS arm64 verified the manifest, three icons, every block in the 15 block-map entries and the original installer payload.
- On Windows Server 2025 x64, the unpacked desktop reached WebView2 readiness. CLI, closed-desktop MCP, disposable PostgreSQL, file permission and export checks passed. The run then reported a failure because Windows denied a direct external launch of the installed CLI. PowerShell reproduced the denial. Use the [GitHub installer for CLI work](../../apps/cli/README.md#using-the-microsoft-store-package).
- The [installed-package check](https://github.com/maikelohcfg/datastratum/actions/runs/52330335399) verified the same MSIX hash and signed a **test copy** on a disposable runner. Both launches through the registered application ID returned the expected readiness code 42. The MCP alias answered over standard input and output and refused a protected tool with the desktop closed. The CLI reported 0.1.3 and inspected the example job inside the package context.
- New synthetic files created in the package context under local workbench data and roaming Claude data appeared only in package storage. This was a file visibility check. A clean Windows 11 Store installation, upgrades, credential prompts, profile and history continuity, live assistant pairing and changes to existing assistant files still need testing.

### Fixture journeys

- We exercised PostgreSQL 16.16 including a million-row orders table, editing conflicts, exports, schema comparison and stale or uncertain migration outcomes. We checked MySQL and MariaDB catalog workflows, SQLite, a 100,000-row PostgreSQL to MySQL transfer and recovery checks.
- In the Redis 7.4.12 and Valkey 8.1.3 fixtures we reopened saved profiles on database 1 and exercised strings and hashes. MongoDB 8.0.20 checks covered the catalog, BSON edits, permission failures and edit conflicts.
- The 52-step analytics journey on the ARM Mac and Ubuntu covered a Parquet join, chart creation, save, reopen and access to portable sources. An Ubuntu capacity check opened 71 documents, including 20 query tabs, and checked that the connection closed after exit.
- Other installed checks covered scheduled work, an export plugin, a local MCP companion, simulated AI index recommendations and staged approval.

Some initial runs stopped at the statistics question, changed labels or an accessibility timeout on a wide MySQL table. We updated temporary test drivers to decline statistics in disposable profiles, locate the current controls and allow the wide table to load. We used a compatible Ubuntu test image. The reruns passed against the same installer bytes. These local harness adjustments are separate from the release.

## Checks from source

[Database conformance and contracts](https://github.com/maikelohcfg/datastratum/actions/runs/52147086866), [native desktop](https://github.com/maikelohcfg/datastratum/actions/runs/52147086899) and [contributor checks](https://github.com/maikelohcfg/datastratum/actions/runs/52147086889) passed on the release commit. The native CI jobs built their own binaries.

On the Mac, the separate source tests covered Redis 7.4.12 and 8.2.11, Valkey 8.1.3 and 9.2.1, PostgreSQL proposal guards, transfer recovery, MCP revocation, plugin boundaries, a Go formatter and scheduled backup and restart. For DuckDB we supplied the file fixtures and ran 55 adapter tests, then used the large fixture script for the three separate creation, browsing and analytics tests with 10 million rows per table and file. These checks used the release sources.

## Open preview limits

The release maintainers selected a technical preview for disposable data. These checks remain open.

| Owner | What remains |
| --- | --- |
| Desktop | A PostgreSQL table’s cell menu can cover the relationship arrow on hover. Select the foreign-key cell and press Enter. After discarding a conflict, read the row again to see the latest database values. |
| Packaging | Test clean Windows 11 installation and upgrade, Store delivery, SmartScreen, Gatekeeper, native Intel Macs and Linux hardware. The Mac and Linux downloads exceed the 50 MB goal. Repeat startup and memory measurements on reference hardware. |
| Engine and integration | The SQL Server connection controls ran without a supported x64 SQL Server 2022 or 2025 instance. Live AI services and external Codex synchronization were outside these checks. |
| Accessibility | Verify other journeys with VoiceOver, Windows readers, Orca and first-time users. The help tests cover a subset of the interface. |
| Linux | Track an upstream-compatible fix for [the GLib iterator advisory](https://github.com/advisories/GHSA-wrw7-89jp-8q8g) on the GTK dependency path. The scope of transitive exposure remains unverified. |

See [known limits](limits.md) for the other restrictions and [release instructions](../../RELEASING.md) for the next qualification run.
