# DataStratum 0.1.1 verification

The [technical preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.1) comes from [`301f981d`](https://github.com/maikelohcfg/datastratum/commit/301f981d50eba2baa0b15cd4a711f5dc3dd46577) on `main`. The [release run](https://github.com/maikelohcfg/datastratum/actions/runs/51901919090) packaged five GitHub downloads. The Windows Store submission has a separate package identity and version.

For changes to setup and browsing, see [workbench journeys](workbench-journeys.md). For the current limits, see [known limitations](limits.md). Use a disposable database when repeating these tests.

## Which files ran

We downloaded the 16 files from the workflow’s draft archive and matched the combined checksum file against the draft download. We compared every SHA-256 digest to the draft and then again to the published assets. The aggregate and individual SHA-256 files and the installer entries in the SPDX 2.3 inventories agreed. GitHub verified the build attestations against `maikelohcfg/datastratum/.github/workflows/release.yml`, `refs/heads/main` and the full commit above. An attestation identifies a build. A publisher certificate is a separate check.

| Installer | MiB | SHA-256 |
| --- | ---: | --- |
| `DataStratum-0.1.1-1.x86_64.rpm` | 70.8 | `5d2b83b37e9aa3fba62bdefc57a798a15380dcc7d7570982612e0a7782b0aafc` |
| `DataStratum_0.1.1_aarch64.dmg` | 59.0 | `8b91a50a5566672936140e44a7641316246d6b51d8a1fa9029f9a7240f325d80` |
| `DataStratum_0.1.1_amd64.deb` | 70.8 | `b0850d2fa2e8bb8086ec707076cacbc09f1fff5c713639f9c170d6d92119ff2e` |
| `DataStratum_0.1.1_x64-setup.exe` | 40.9 | `19cc74127975b1cc2c1e78e8d639f44d9d66e38c2765597e71f8e2a8e0ddee2c` |
| `DataStratum_0.1.1_x64.dmg` | 64.5 | `108ad7095d3a74e865002c6ee132903e4403c53a1b4843bf3bd301b75c7c3dab` |

To verify one file, change into the directory containing your download and run

```sh
gh attestation verify DataStratum_0.1.1_amd64.deb --repo maikelohcfg/datastratum \
  --signer-workflow maikelohcfg/datastratum/.github/workflows/release.yml \
  --source-ref refs/heads/main --source-digest 301f981d50eba2baa0b15cd4a711f5dc3dd46577
```

## From first connection to editing

The tests used temporary profiles and project fixtures. The tests drove the installed desktop. Separate connections checked what the database received. An earlier [interaction review](workbench-journeys.md) measures the clicks and visible data. These checks focus on what the packaged app sent and saved.

| Task | What we verified |
| --- | --- |
| Set up Redis or Valkey | On Ubuntu the connection tests distinguished an unrelated CA, a rejected password, denied database selection and an out-of-range database. Saving and reopening kept the selected CA and the device credential in a private test keyring. Connecting did no key scan. **Browse keys** started one. **Connection profile** showed the Redis version and identified Valkey as configured when the server denied `INFO`. On macOS the saved session-only profiles retained the CA and required a new password after restart. |
| Find a key and inspect a field | Redis 7.4.12 and Valkey 8.1.3 ran on both platforms. Each key browser completed 18 operations across two sessions. Tests covered binary and empty keys, expiry, an incomplete scan and denied type, value, TTL and scan requests. Hash fields covered binary data, nil, empty and oversized values. The Ubuntu tests also checked field paging, permission changes, the wrong native type and activity records. |
| Add, edit and remove a string | In logical database 1 on Ubuntu, adding a string and editing it from the list with F2 and keyboard review sent two `SET` commands in total. Canceling a deletion sent no `DEL`. Confirming one sent exactly one `DEL`. Another key and the same name in database 0 survived. On Apple silicon, an intervening change blocked an edit to a binary string. Reading again and reviewing the new bytes applied the edit once and preserved the absolute expiry. |
| Work across a wide collection | MongoDB 7.0.48 and 8.0.20 on Ubuntu. Jumped to field 132, changed a string and an Int64 beyond JavaScript’s safe integer range together, canceled, reopened and applied. Canceling and reviewing changed zero documents. Applying changed one. Compared all six BSON documents byte for byte and verified that no cursor remained open. |
| Handle an edit that cannot be confirmed | On both platforms, field edits covered an outdated value, an acknowledged update, a lost reply with an independently observed update and an explicit server denial. The Linux key editor also exercised conflict and lost-reply recovery. Verification shows what is stored now. It cannot establish which client wrote a value when an earlier reply was lost. |
| Page through a large collection | In both MongoDB versions on Ubuntu, a 100,006-document collection opened 25 documents at a time. Opening, going forward and returning requested 26, 26 and 25 results, including lookahead. No exact count ran before **Count matching rows**. The small collection used one initial internal count. Editing an aggregation did not run it. Five explicit pipelines returned 1, 3, 1, 1 and 0 groups. We also saw cancellation (11601) and denied access (13). |
| Open a local file | On Apple silicon, six SQLite 3.54.1 sessions exercised cancellation, invalid files, read-only and writable access, replacement and restart. DuckDB and Parquet tests covered a locked database, invalid Parquet input, file replacement, SQL results including BIGINT and DECIMAL, paging and refusal of a statement before a later statement could run. |
| Execute SQL and recover from conflict | The Apple silicon app opened a PostgreSQL 16.16 workspace over verified TLS. Six statements exercised the editor, selection, scripts and reversible formatting. A stale table deletion rolled back. An explicitly reviewed deletion against fresh data committed. |
| Try the sample without a server | On the Ubuntu guest we followed the Store testing instructions at 800 × 600 and 1280 × 720 using a disposable SQLite shop, the orders table, a query returning five rows and a diagram showing four tables and three foreign keys. |

## Where the programs ran

- **Mac**. macOS 27.3 on Apple silicon, WebKit 22626.1.17.11.6. Both images mounted read-only. Checked the ad hoc signatures and executable architectures, the workbench, CLI, MCP companion and PostgreSQL workspace. The Intel program ran through Rosetta 2. Only the Apple silicon image ran the extended workflows above.
- **Linux**. Ubuntu 24.04.5 LTS with WebKitGTK 2.52.6 and Fedora 44 with WebKitGTK 2.54.3, both x86-64 under emulation on the Mac. The DEB and RPM each launched the workbench, CLI and MCP companion. The two desktop executables differed only in the three-byte DEB or RPM marker. The CLI, companion and DuckDB library matched byte for byte. The extended tests used Ubuntu with Xvfb and AT-SPI. Upgrading the Ubuntu installation from the published 0.1.0 DEB kept the connection, trust, device credential and unsent SQL. PostgreSQL 16.16 accepted the saved connection.
- **Windows**. The Windows Server 2025 Store job installed the release NSIS package. The [native desktop CI job](https://github.com/maikelohcfg/datastratum/actions/runs/51894329129/job/160442870674) installed and exercised a separate build of the same commit. It covered launch, CLI, MCP, file permissions and workspace portability. The two installers have different hashes. The release installer’s desktop, CLI, companion and DuckDB library were inspected as x64 executables.

## Microsoft Store

Partner Center validated the x64 MSIX and accepted it for certification on December 26, 2026. Store version `1.1.1.0` contains app version `0.1.1`. Validation covers the submitted package. A clean Windows 11 Store installation remains untested.

The original Windows release job created two hidden applications for the terminal commands. Microsoft required a headless-app waiver for those entries. An intermediate manifest with two alias extensions on one application passed the XML checks but failed ingestion. The submitted version has one visible workbench and one [execution alias](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/desktop-to-uwp-extensions) for `datastratum-mcp.exe`. The [CLI](../../apps/cli/README.md#using-the-microsoft-store-package) ships alongside the desktop and has no global alias.

The final package uses a revised [manifest generator](../../scripts/release/msix.py) and [Microsoft’s MSIX SDK](https://github.com/microsoft/msix-packaging/tree/25a65f5c1690930813bcc10cdf1d59fa865f2bb1) on Apple silicon. The SHA-256 of the unsigned submission is `239332a35736599ddb79864ddcca02ae44a95d263f0e3c2be18b262e3d2d2d25`. The four binary files, seven license and notice files, and three icons match the original MSIX byte for byte. The 11 installed program and notice files also match the GitHub setup program. We verified the identity, capabilities, icon sizes and all 15 entries in the block map. An independent review checked all 2,923 blocks of the submitted package. Microsoft signs the Store download. Keep the unsigned submission file separate from the GitHub downloads.

## Measurements

| Check | Observation |
| --- | --- |
| First window on Apple silicon | 1,786 ms from a fresh profile and 779 ms on relaunch on the development host. |
| Idle process group | After four seconds to settle, 251 MB resident on first launch and 220 MB on relaunch. The separate physical footprint measurement was 161 MB and 130 MB. |
| PostgreSQL capacity in the Ubuntu guest | 71 open documents, 20 active editor sessions and a separate catalog connection. Releasing a session made the slot available again. No fixture sessions remained after exit. |

These measurements describe one development host. They do not establish performance on the project’s reference hardware.

## Release checks

The [qualification script](../../scripts/release/qualify.py) ran 20 checks against installer hashes, 18 on the Ubuntu DEB and two on the Apple silicon DMG. The table groups the results by the ten release scenarios. An incomplete platform or engine keeps a scenario partial even if every check that ran passed.

| Scenario | Result and scope |
| --- | --- |
| Workbench across engines | Partial. PostgreSQL 16.16, MySQL 8.4.13, MariaDB 11.4.8, MongoDB, Redis, Valkey, SQLite and DuckDB had live fixture coverage. SQL Server used browser fixtures only. |
| Million-row table | Filtered and edited orders, handled a conflict, exercised commit and rollback and exported 1,000,000 orders. |
| Schema sync | A stale plan was rejected. Fresh and uncertain changes were checked independently. |
| Cross-engine transfer | Reconciled 100,000 PostgreSQL customers copied to MySQL. |
| Built-in assistant | Qwen2.5 7B on Ollama 0.12.3 processed two user-reviewed requests. A separate PostgreSQL connection confirmed the approved index and unchanged table contents. |
| External client | Packaged MCP checks covered grants, schema comparison, index review and revocation. Separate source tests used the Codex CLI. |
| Approval | Independently observed the approved staging edit. Source checks included replay, changed values and lost acknowledgements. |
| Local analytics | Joined DuckDB and Parquet data and charted the results on macOS and Ubuntu. |
| Plugin | Exercised a separately built formatter and a retained-page export in the installed app. |
| Portable workspaces | Partial. Passed the macOS and Ubuntu checks. A clean Windows 11 test of the release remains open. |

The 12 source checks and the separately ordered DuckDB fixtures ran against the release tree. These checks also exercised scheduled backup, restart, transfer recovery, plugin boundaries, staging guards and MCP revocation.

### How to interpret repeats

The macOS and Linux accessibility drivers needed updates for the first-launch statistics choice, current button labels, automatic first pages, document reloads and the combined ObjectId label. The Linux guest used Ubuntu instead of Debian 12 to satisfy the binary’s glibc requirement. The checks retained the expected data, command counts and session identities. For example, opening the server tree adds a metadata request before a scan. On a small MongoDB collection the initial count and the user’s aggregation are distinct operations.

The MySQL and MariaDB runners initially stopped before connection because their wait method did not accept a test timeout. Both completed after a correction to the driver. On the Mac, the workspace test used the Home button and the file picker needed more time to recognize a path. The analytics test also needed the two generated files in the second checkout. The local model exceeded the two-minute response deadline on a busy virtual CPU. The exact same model passed using Metal on an Apple M2 Max. The app’s timeout remained unchanged.

The installation receipts record the original commit, local test diff and installer checksum. The adaptations were confined to a separate test checkout. The releases themselves contain none of those adaptations. Repeating these checks from the tag alone may encounter the earlier accessibility assumptions.

## Remaining issues

The project’s maintainers own these follow-ups. These checks remain open for this technical preview. Use sample or disposable data.

| Owner and check | Impact and decision |
| --- | --- |
| Windows maintainers · clean install and upgrade | A fresh Windows 11 desktop, Store installation, credential prompt, permissions, named pipes and CLI access and MCP alias activation over standard input and output still need verification. Keep the Store package distinct from the GitHub download. |
| Engine maintainers · SQL Server | A real SQL Server 2022 or 2025 host on supported hardware was unavailable. Do not infer server compatibility from the browser tests. |
| Desktop maintainers · Intel and downloaded installers | The Intel image ran under translation. Clean machines, quarantine prompts, SmartScreen and Gatekeeper still need testing. Keep the [signature guidance](../release-setup.md#what-users-see). |
| Packaging maintainers · Linux | The binaries depend on glibc 2.39 or newer. Use a compatible distribution. The project should make the test image match the packages. |
| Desktop maintainers · memory and download size | Resident memory exceeded the 150 MB goal. Both DMGs, the RPM and the DEB exceeded 50 MB. Publish the observed values and repeat on reference hardware. |
| Accessibility maintainers · typing and transfer results | In a virtual Ubuntu desktop, Orca 46.1 could capture typed letters and missed the verified transfer heading. Toggling structural navigation or pressing Tab after the receipt appeared helped. See [keyboard and screen reader checks](desktop-usability.md#keyboard-and-screen-reader-checks). VoiceOver, Windows screen readers and first-time user tests remain open. |
| Integration maintainers · pairing focus | Three source checks failed twice with Codex in front on macOS, then passed with an independent foreground window. Check the code input’s focus before typing. Keep a repeat with Codex in the foreground open. |
| Linux dependency maintainers · GLib | The GTK path includes `glib` 0.18.5, affected by [GHSA-wrw7-89jp-8q8g](https://github.com/advisories/GHSA-wrw7-89jp-8q8g). No direct application use of the affected iterator was identified. Transitive exposure remains unverified. Track an upstream-compatible update. |
