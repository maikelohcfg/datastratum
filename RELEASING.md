# Releasing DataStratum

A release is a draft that a maintainer starts by hand on GitHub, reviews and publishes. Publishing the GitHub release starts the user guide deployment and, for eligible versions, Microsoft Store packaging. The one-time repository setup, every variable and secret, signing and the Microsoft Store are in [docs/release-setup.md](docs/release-setup.md). The decision record is [ADR-017](docs/adr/0017-local-release.md).

Every installer contains the desktop application, the `datastratum` CLI, the `datastratum-mcp` companion, the DuckDB runtime and the licence files `LICENSE`, `NOTICE`, `THIRD-PARTY-RUST.txt`, `DuckDB-NOTICES.txt`, `third-party-licenses.md`, `monaco-third-party-notices.txt` and `sql-format-worker-licenses.txt`.

## 1. Prepare the version on `main`

1. Set the version in every file that records it, then commit through a pull request:

   ```sh
   python3 scripts/release/version.py bump 0.1.0
   git commit -s -am "Prepare 0.1.0"
   ```

   The script changes `apps/desktop/src-tauri/tauri.conf.json`, the root `Cargo.toml`, the workspace crates in `Cargo.lock`, `package.json` and `apps/desktop/package.json`. Use a plain `MAJOR.MINOR.PATCH` version. The script also accepts `-alpha.N`, `-beta.N`, `-preview.N` and `-rc.N`, but the release workflow refuses them for now: the DEB, RPM, NSIS and MSIX packagers have not been tried with a label, and Debian, for example, could sort `0.1.0-preview.1` after `0.1.0`. Everything below 1.0 is already marked as a prerelease.
2. If a Rust dependency changed, regenerate the licence bundle and commit it. The release fails while it is stale.

   ```sh
   cargo install --locked cargo-about@0.9.3 --features cli
   python3 scripts/release/licenses.py
   ```

3. Run `cargo deny check advisories licenses sources` and read the transitive advisories as described in [deny.toml](deny.toml).
4. Check the PostHog project that receives [usage statistics](docs/usage-statistics.md), because the app cannot enforce these settings itself. In the DataStratum project, **Settings › Project › Privacy › Discard client IP data** must be on, and a filter must drop the city, region, postal code, coordinates and time zone from events, keeping only country and continent. Do not start a release while either is missing: the first-launch and **Privacy** wording promise both. The repository variable `POSTHOG_PROJECT_KEY` must hold that project's key ([release setup](docs/release-setup.md#3-variables-and-secrets)); without it the build sends nothing.
5. Merge, and confirm that [checks.yml](.github/workflows/checks.yml), [native.yml](.github/workflows/native.yml) and [contributor-checks.yml](.github/workflows/contributor-checks.yml) passed on that commit of `main`.

## 2. Start the release

On GitHub, open **Actions › Release draft › Run workflow**, keep the branch at `main`, enter the version (for example `0.1.0`) and leave the Store version blank unless you want a [packaging rehearsal](docs/release-setup.md#microsoft-store). If the `release` environment requires a reviewer, approve the waiting jobs: the builds, then the attestation and the draft.

The [release workflow](.github/workflows/release.yml):

- refuses any branch but `main` (the `release` environment enforces this even for a modified copy of the workflow), a malformed version, a version that differs from the files, and a tag or release that already exists;
- builds the macOS Apple silicon and Intel DMG, the Windows x64 NSIS `.exe`, and the Linux DEB and RPM from that one commit, without caches;
- signs when signing secrets exist; otherwise Windows and Linux are unsigned and the macOS app, CLI, companion and DuckDB framework are signed ad hoc, which the workflow verifies;
- confirms the licence files in every installer, writes a `.sha256` and an SPDX 2.3 inventory per installer and one `SHA256SUMS`;
- records build provenance attestations for every installer once the repository is public;
- creates one **draft** release on the built commit, checks that GitHub holds exactly the verified files (names, sizes and SHA-256 digests) and deletes the draft if not, marked as a prerelease below 1.0, with notes that state per platform what the signing means for the person installing it.

If any platform fails, no release is created. Fix the cause on `main` and run it again with the same version: no tag exists until a draft is published.

## 3. Review and publish

1. Download every file of the draft, then check them:

   ```sh
   shasum -a 256 -c SHA256SUMS
   gh attestation verify DataStratum_0.1.0_aarch64.dmg --repo maikelohcfg/datastratum \
     --signer-workflow maikelohcfg/datastratum/.github/workflows/release.yml --source-ref refs/heads/main
   ```

2. Qualify the downloaded installers with the gates in the [qualification guide](docs/verification/release-candidate.md), using `python3 scripts/release/qualify.py <check> --dmg|--deb PATH --sha256 HASH` so each receipt records the checksum it exercised. Record any accepted exception with the failed check, user impact, owner and decision.
3. Read the notes. Add what this build has and has not been verified on, from the receipts.
4. Publish the draft. GitHub creates the tag `v0.1.0` on the built commit at that moment. To start over instead, delete the draft and run the workflow again.
5. After publishing, update through a pull request the places that name the latest release: the opening notice, **Install and first launch** and **Known limitations** in the README, the opening of the ROADMAP, the notice at the top of the CHANGELOG, [known limits](docs/verification/limits.md), the supported versions in SECURITY.md and the top of [release setup](docs/release-setup.md). In the CHANGELOG, move the entries under **Unreleased** that the built commit contains into a section for the version and its publication date. Say only what has been tried with the downloaded installers, and keep the unsigned-installer guidance until signing exists.

### Check the published user guide

After publishing a release or prerelease, check the [User guide workflow](https://github.com/maikelohcfg/datastratum/actions/workflows/pages.yml). It builds the tagged guide, checks desktop help links and deploys the static site. Open [the guide](https://maikelohcfg.github.io/datastratum/), check the version label and try a screenshot. See [publication and recovery](docs/maintaining-the-guide.md#publish-and-recover) for a failed deployment.

## 4. Microsoft Store

Publishing a numeric tag such as `v0.1.4` starts [Microsoft Store](https://github.com/maikelohcfg/datastratum/actions/workflows/store.yml). Check both the publication run and the run it dispatches on `main`. The latter verifies the public Windows installer, repackages it and tests it on Windows.

By default, **package** leaves a download link and a checksum in the run summary for one day. Submit manually through Partner Center. When a maintainer has configured a Microsoft publishing identity and set `STORE_AUTO_SUBMIT=true`, the workflow instead dispatches **submit** for certification. A successful commit can still fail certification. Check the reported submission ID in Partner Center.

The workflow includes numeric 0.x releases marked as previews. It skips drafts, labelled tags and GitHub prereleases from 1.0 onward. Keep the unsigned MSIX off GitHub Releases. See [Store setup and recovery](docs/release-setup.md#microsoft-store) before retrying any failed submission.

## 5. A local candidate

To build installers on your own Apple silicon Mac, for example to compare with CI or to qualify before starting a release, run `python3 scripts/release/candidate.py --dry-run` and then `python3 scripts/release/candidate.py`. It writes `target/release-candidate/<revision>/` with the installers, their evidence and `SHA256SUMS`. A local candidate has different checksums from the CI build. Qualify the files you publish.
