# Releasing DataStratum

DataStratum 0.1.0 is a technical preview. Its installers are **not code-signed and not notarized**. This file is the release procedure: how to build a candidate, which gates it must pass, what a technical preview does and does not promise, and what signing will need later. The decision record is [ADR-017](docs/adr/0017-local-release.md). The per-scenario evidence lives in the [qualification guide](docs/verification/release-candidate.md).

Every installer contains the desktop application, the `datastratum` CLI, the `datastratum-mcp` companion and the DuckDB runtime, together with these licence files: `LICENSE`, `NOTICE`, `THIRD-PARTY-RUST.txt`, `DuckDB-NOTICES.txt`, `third-party-licenses.md`, `monaco-third-party-notices.txt` and `sql-format-worker-licenses.txt`.

## 1. Prepare the revision

1. Merge everything for the release into `main` and confirm the checks in [checks.yml](.github/workflows/checks.yml) and [native.yml](.github/workflows/native.yml) passed on that commit. Use the run receipts, not memory. A configured job counts as platform evidence only once it has run successfully.
2. Confirm the version in `apps/desktop/src-tauri/tauri.conf.json`, the root `Cargo.toml` and both `package.json` files is the one you will tag.
3. If any Rust dependency changed, regenerate the Rust licence bundle and commit it:

   ```sh
   cargo install --locked cargo-about@0.9.3 --features cli
   python3 scripts/release/licenses.py
   ```

   `python3 scripts/release/licenses.py --check` fails when `licenses/THIRD-PARTY-RUST.txt` no longer matches `Cargo.lock`. CI runs it in the dependencies job. It also fails if a workspace crate lacks `publish.workspace = true`, because that crate would be listed as third-party code and could be published by accident.
4. Review dependency advisories:

   ```sh
   cargo deny check advisories licenses sources
   ```

   Vulnerabilities fail for every crate. Unmaintained and unsound advisories fail for direct dependencies. Each exception in [deny.toml](deny.toml) states why it cannot reach the shipped binaries and what removes it. Before each release, also read the transitive advisories with `unmaintained = "all"` and `unsound = "all"` set temporarily. On 2 December 2026 they were: `proc-macro-error` (RUSTSEC-2024-0370) and the `glib` 0.18 iterator unsoundness (RUSTSEC-2024-0429) through Tauri's GTK 0.18 stack on Linux; `zvariant`, `zvariant_derive` and `zbus_names` (RUSTSEC-2026-0370 to 0372) through zbus; and `unsafe-libyaml` (RUSTSEC-2024-0449) through the deprecated `serde_yaml` used by `datastratum-workspace`. `pin-project-lite` 0.2.18 and `sha2` 0.11.2 in `Cargo.lock` are yanked; `cargo update -p pin-project-lite -p sha2@0.11.2` moves them to 0.2.19 and 0.11.3.

## 2. Build a local candidate on an Apple Silicon Mac

One command builds every installer this host can produce from one clean commit and writes the evidence next to them:

```sh
python3 scripts/release/candidate.py --dry-run   # preflight: tools, Rust targets, clean checkout
python3 scripts/release/candidate.py
```

| Folder in `target/release-candidate/<revision>/` | Installer | How it is built |
| --- | --- | --- |
| `macos-arm64/` | Apple Silicon DMG | Native `pnpm tauri build --target aarch64-apple-darwin` |
| `macos-x64/` | Intel DMG | Cross-compiled for `x86_64-apple-darwin`; it runs natively only on Intel hardware and otherwise under Rosetta 2 |
| `windows-x64/` | NSIS installer | Cross-compiled with `cargo-xwin`, LLVM (`clang-cl`, `lld-link`, `llvm-rc`) and `makensis` |
| `linux-x64/` | DEB and RPM | `infrastructure/linux-smoke/check.py --arch amd64`: the pinned Debian 12 image under Docker's amd64 emulation, which also launches the DEB payload |

For each installer the script runs [scripts/package-evidence.py](scripts/package-evidence.py) to write `<installer>.sha256` and an SPDX 2.3 inventory `<installer>.spdx.json`, and [scripts/release/notices.py](scripts/release/notices.py) to confirm every licence file is inside the package. It then writes one `SHA256SUMS` for all installers, `candidate.json` (revision, host, toolchain versions and how each installer was built) and `build.log`. Check the result with:

```sh
cd target/release-candidate/<revision> && shasum -a 256 -c SHA256SUMS
```

The script refuses a dirty checkout, because the Linux build also snapshots untracked files, and it refuses to overwrite an earlier candidate folder. Keep earlier candidates for comparison. `--targets macos-arm64,linux-x64` builds a subset. `--installer TARGET=PATH` reuses an installer that was already built from the same revision. `--allow-dirty` produces a `<revision>-dirty` rehearsal, which is not a candidate.

The emulated Linux build is the longest part. Build each package once, after the shared code has settled.

## 3. Qualify the candidate

The gates are in the [qualification guide](docs/verification/release-candidate.md). In short:

- **Ten POC scenarios.** Run the named checks with `python3 scripts/release/qualify.py <check> --dmg|--deb PATH --sha256 HASH` against the exact installers, so each receipt records the checksum it exercised. POC-01 needs a live SQL Server 2022/2025 fixture on supported x64. POC-10 needs the Windows workspace walkthrough.
- **Platform checks.** Windows 11 x64 installation with WebView2 and the native credential dialog, Intel macOS on Intel hardware, Debian, Ubuntu and Fedora installs (`scripts/release/distro.py`), startup and idle memory (`scripts/release/macos_startup.py`, `scripts/release/debian_capacity.py`) and the Debian upgrade (`scripts/release/debian_upgrade.py`).
- **Promotion.** Compare the checksum in every receipt with `SHA256SUMS`. Record any accepted exception with the failed check, user impact, owner and maintainer decision.

The Windows CI job installs the NSIS silently and runs [scripts/release/windows_portability.py](scripts/release/windows_portability.py): it opens the shared example workspace with the installed CLI, runs its saved query against a disposable TLS PostgreSQL, exports into a folder whose inherited ACL grants `Users` read, and checks that every created file has a protected, owner-only DACL. That step does not fail the job until it has passed once on a Windows runner.

## 4. Tag and publish the draft

The [release workflow](.github/workflows/release.yml) runs when a maintainer pushes a tag that names the application version, such as `v0.1.0` or `v0.1.0-preview.1`:

```sh
git tag -s v0.1.0 -m "DataStratum 0.1.0 technical preview"
git push origin v0.1.0
```

It checks that the tag matches the version and that the licence bundle is current, builds the five installers on GitHub-hosted runners (Ubuntu 24.04, macOS 15 arm64, macOS 15 Intel, Windows Server 2025) with the same pinned actions as `native.yml`, confirms the licence files in every installer, writes the `.sha256` and `.spdx.json` files and one `SHA256SUMS`, and creates a **draft prerelease** whose notes carry the warning below. It never publishes. Download the draft's installers, compare them with `SHA256SUMS`, check the notes, then publish the draft by hand on GitHub.

The CI installers are built separately from a local candidate and have different checksums. Qualify the installers you publish.

Permissions are least-privilege: the build jobs read the repository; only the final job can write, and only to create the draft release. Fork pull requests never run this workflow.

## 5. What a technical preview does and does not promise

The left column summarizes evidence recorded for the earlier candidate `73d7f38`, which predates the latest security fixes. Before publishing, replace the table with the state recorded for the exact candidate.

| Verified for 0.1.0 | Not verified for 0.1.0 |
| --- | --- |
| Each installer's SHA-256, SPDX build inventory and licence files | Code signing on any platform; Apple notarization |
| Apple Silicon DMG on macOS 27.2 arm64, including the scenario fixtures listed in the qualification guide | The Intel DMG on Intel hardware (Rosetta 2 only) |
| DEB and RPM installed and launched in clean Debian 12, Ubuntu 24.04 and Fedora 44 x64 userspaces under emulation | Native x64 Linux hardware and the reference-hardware performance targets |
| NSIS contents and architecture by extraction; install, launch and credential dialog in the Windows CI job when it has passed | The Windows 11 POC-10 walkthrough on a clean machine |
| SQL Server driver codecs and batches locally | Live SQL Server 2022/2025 over verified TLS on supported x64 |
| Manual upgrade of the Debian package | Automatic updates: there is no update channel |

## 6. Release-note warning

Reuse this text for every unsigned release. The release workflow inserts it automatically.

> **Unsigned technical preview.** Installers marked unsigned are not code-signed, and the macOS application is not notarized by Apple unless the table says so. macOS Gatekeeper and Windows SmartScreen will warn that the publisher cannot be verified. Install only if you accept that risk. Before opening a download, compare its SHA-256 with `SHA256SUMS` from this release, and build from source if you need a verified chain from the code to the binary. This preview has no automatic updates.

On macOS, an unsigned app downloaded from the internet is blocked on first launch. Users open it from System Settings › Privacy & Security › Open Anyway, or remove the quarantine attribute after checking the checksum. On Windows, SmartScreen shows "Windows protected your PC"; users choose More info › Run anyway.

## 7. Signing and notarization later

ADR-017 requires a maintainer-controlled signing identity for public distribution and notarization for the macOS public channel. The release workflow already has optional steps that run only when their secrets exist; without them it builds unsigned packages.

| Platform | What the maintainer must obtain | Repository secrets the workflow reads |
| --- | --- | --- |
| macOS | An Apple Developer Program membership, a **Developer ID Application** certificate exported as a password-protected `.p12`, and notarization credentials (an Apple ID with an app-specific password, and the team ID) | `APPLE_CERTIFICATE` (base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`; for notarization also `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`. Tauri signs, enables the hardened runtime, submits to notarization and staples the ticket. |
| Windows | An OV or EV code-signing certificate from a trusted CA. EV and most new OV certificates live on hardware tokens or cloud HSMs, which need a custom `signCommand` (for example Azure Trusted Signing) instead of the `.pfx` path below | `WINDOWS_CERTIFICATE` (base64 `.pfx`), `WINDOWS_CERTIFICATE_PASSWORD`; optional variable `WINDOWS_TIMESTAMP_URL` |
| Linux | A project GPG key to sign the DEB/RPM or the repository metadata that distributes them | Not yet wired into the workflow |
| Updates | An updater signing key held offline and a hosted, signed update channel, verified independently before release | Not yet wired; the preview has manual upgrades only |

Store signing secrets in a protected GitHub environment that requires maintainer approval, and restrict it to version tags. Signing changes the installers, so qualify the signed packages, not unsigned ones built from the same revision. Re-run `scripts/release/macos_bundle.py`, which records `codesign` verification, then run `xcrun stapler validate` and `spctl --assess --type execute -v` on the application inside the DMG.
