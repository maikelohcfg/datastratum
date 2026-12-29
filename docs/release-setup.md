# Release setup

This page lists the one-time GitHub setup for `maikelohcfg/datastratum`, every variable and secret the workflows read, the Microsoft Store submission, and how to add signing later. The release procedure itself is in [RELEASING.md](../RELEASING.md).

GitHub Actions built the [0.1.4 technical preview](https://github.com/maikelohcfg/datastratum/releases/tag/v0.1.4) from `fce131d7` on `main`. The tag `v0.1.4` pins that commit. The five installers each have a checksum, SPDX inventory and build attestation. [Verification results](verification/release-0.1.4.md) describe the downloaded files. The first-launch guidance below includes expected behavior on systems where the warnings have yet to be observed. Publishing the draft also builds and publishes the [user guide](maintaining-the-guide.md#publish-and-recover) from the tag.

## Before you start

You need to be an administrator of the repository: the **Settings** tab appears at the top of the repository page only then. A few words that GitHub uses throughout:

- A **workflow** is one file in `.github/workflows/`. A **run** is one execution of it, listed under the **Actions** tab.
- A workflow has **jobs**. Each job reports a **check**: a green tick or a red cross on the commit or pull request.
- An **environment** (here `release`) is a named gate in **Settings**. Jobs that name it can read its secrets, and only from the branches you allow.
- A **variable** is a plain setting that workflows read. A **secret** is a value GitHub hides in logs, such as a signing certificate.

**Public or private.** Several protections below are free only on a public repository. GitHub's documentation states these limits:

| Setting | Public repository | Private repository on a personal account |
| --- | --- | --- |
| Rulesets for `main` and release tags (items 4–6 of section 1) | Every plan | GitHub Team or Enterprise, according to GitHub's rulesets page. If rules are not enforced, the **Rulesets** page says so. |
| `release` environment: allowed branches and environment secrets | Every plan | GitHub Pro or Team |
| `release` environment: required reviewers | Every plan | Not available on Free, Pro or Team |
| Private vulnerability reporting | Every plan | Not available |
| GitHub secret scanning and push protection | Every plan | Not available without GitHub's paid security products |
| Build provenance attestations | Created by the release workflow | Skipped by the release workflow (see section 4) |

Set the repository up after it becomes public. If you must start while it is private, do steps 1–3 of the order below, but add no signing secrets until the `release` environment can restrict them to `main`. The Gitleaks secret scan in the contributor checks runs either way.

## Order of setup

Do these once, in this order. Each step links to its details.

1. **Push `main`.** Open the **Actions** tab. If GitHub asks whether to enable workflows, enable them. A push to `main` starts three workflows: *Contracts and database conformance*, *Contributor checks* and *Native desktop*.
2. **Wait for the three runs to finish.** Open each run from the **Actions** tab. A red cross means a check failed: open the job, read the failed step and fix the cause on `main` before you go on. A required check in step 5 counts only if it has passed in this repository within the past seven days.
3. **Repository settings**: items 1–3 of [section 1](#1-repository-settings).
4. **The `release` environment**: [section 2](#2-the-release-environment). Add signing secrets only when you have certificates; a release works without them.
5. **Rulesets**: items 4–6 of [section 1](#1-repository-settings). When you add the required checks, type each name and pick it from the list. If a name is not offered, its check has not run on `main` yet: go back to step 2. Save each ruleset with **Create**.
6. **Variables for the Microsoft Store**, only if you submit there: [section 3](#3-variables-and-secrets) and [Microsoft Store](#microsoft-store).
7. **Check the setup with a pull request.** Make a small documentation change on a branch, open a pull request and confirm that `contracts`, `dependencies`, `contribution` and `Native desktop result` appear on it and that it cannot be merged until they pass. Your own pull requests skip the review through the bypass in item 5; someone else's need your approval.
8. **Make the first release** with [RELEASING.md](../RELEASING.md). With required reviewers set, each release run stops twice and shows **Review deployments** at the top of the run page: choose `release`, then **Approve and deploy**. The first stop is before the four builds; the second comes when the attestation, the draft and, if you gave a Store version, the Store package are ready to start.

## 1. Repository settings

In **Settings** (the last tab on the repository page):

1. **General**: keep `main` as the default branch. The release workflow on `main` refuses every other branch. Someone with write access could still dispatch a modified copy from another branch, so the control that holds is the `release` environment's branch policy in section 2: the build, attestation and draft jobs cannot run anywhere but `main`.
2. **Actions › General**:
   - *Actions permissions*: allow actions created by GitHub and these: `EmbarkStudios/cargo-deny-action@*` and `Swatinem/rust-cache@*`. Turn on *Require actions to be pinned to a full-length commit SHA*. Every workflow already pins a SHA, with the version in a comment, and Dependabot proposes updates after a seven-day cooldown.
   - *Fork pull request workflows from outside collaborators*: *Require approval for first-time contributors*, or for all outside collaborators.
   - *Workflow permissions*: *Read repository contents and packages permissions*. Leave *Allow GitHub Actions to create and approve pull requests* off. Each job asks for the little it needs. The draft job can write repository contents, only to create the draft release; the attestation job can write attestations and request an OIDC token for signing them.
3. **Code security**:
   - *Private vulnerability reporting*: **Enable**. [SECURITY.md](../SECURITY.md) and the issue chooser send reporters there.
   - *Dependency graph*, *Dependabot alerts* and *Dependabot security updates*: enable.
   - *Secret scanning* and *Push protection*: enable. The contributor checks also run Gitleaks: on a pull request over its own commits and on `main` over its full history. The scan ignores inline `gitleaks:allow` comments, reads every change in a pull request as text whatever any `.gitattributes` says, and takes `.github/gitleaks.toml` and `.gitleaksignore` only as the base commit has them. That stops an accidental exemption, not a deliberate one: a pull request runs its own copy of the workflow and of the scripts it calls, so it can switch off its own secret scan and DCO check. What holds is your review before merging and the full-history scan on `main` after the merge. `.github/gitleaks.toml` exempts one line, the one in `apps/desktop/src/sqlite-table-workspace.tsx` that sets `keyField` when a table has a single key column, and only from the `generic-api-key` rule, which reads that check as a key; the line is in the published history, which will not be rewritten again. See [What the secret scan cannot see](#what-the-secret-scan-cannot-see).
4. **Rules › Rulesets › New ruleset › New branch ruleset** named `main checks`, enforcement *Active*. Under *Target branches* choose **Add target › Include default branch**. Leave the bypass list **empty**. A bypass skips every rule in its ruleset, so the rules nobody may skip live here. Create it after the first push of `main`, and after any history rewrite, since it blocks force pushes for everyone. Then tick:
   - *Restrict deletions* and *Block force pushes*.
   - *Require status checks to pass*, then **Add checks**: `contracts`, `dependencies`, `contribution` and `Native desktop result`. Do not require the individual `Package and launch on …`, `Workbench tests in Chromium` or `Rust tests on windows-2025` jobs: a change to Markdown only skips them, and `Native desktop result` reports either way.
5. **Rules › Rulesets › New ruleset › New branch ruleset** named `main review`, enforcement *Active*, target **Include default branch**:
   - *Require a pull request before merging* with 1 required approval and *Require review from Code Owners*. GitHub does not let you approve your own pull request, so add yourself (or, if the list offers only roles, *Repository admin*) to this ruleset's bypass list, set to *For pull requests only*, so you can merge your own pull requests but not push to `main` directly. Every outside pull request then needs your review, and your own still need the checks from `main checks`.
   - That review is the real boundary. A pull request runs its own version of the workflows, so it can change what any required check does; the checks guard against mistakes, not against a hostile pull request. Read changes to `.github/`, `scripts/ci/` and `scripts/release/` with particular care. [CODEOWNERS](../.github/CODEOWNERS) lists them.
6. **Rules › Rulesets › New ruleset › New tag ruleset** named `release tags`, enforcement *Active*; under *Target tags* choose **Add target › Include by pattern** and enter `v*`. Tick *Restrict creations*, *Restrict updates*, *Restrict deletions*, with yourself as the only bypass (or the *Repository admin* role if individual users are not offered; check this when you set it up). Publishing a draft creates its tag as you, and the ruleset stops anyone from creating the tag first, which would otherwise win at publish time.

### What the secret scan cannot see

Gitleaks reads `git log -p`, so it sees text changes. Each point below was tried with Gitleaks 8.30.1 and a synthetic token. Read pull requests that touch these places with care; GitHub secret scanning and push protection, enabled above, are a second layer.

- **Paths that Gitleaks' default rules skip, whatever the file holds.** These include images (`.png`, `.jpg`, `.gif`, `.svg`, …), fonts, Office documents, PDF, `.exe`, `.dll` and `.bin` files, lockfiles such as `pnpm-lock.yaml`, and anything under `node_modules/` or `vendor/`. Removing them would mean keeping a copy of the whole default configuration.
- **Gitleaks' own configuration:** the default rules also skip every path that contains `gitleaks.toml`, so a secret in `.github/gitleaks.toml` is not found, nor one in a file such as `docs/gitleaks.toml.md` or anywhere under a folder named `gitleaks.toml`. [CODEOWNERS](../.github/CODEOWNERS) gives every path, `.github/` included, to the maintainer, so with *Require review from Code Owners* set as above, such a change needs the maintainer's review.
- **Encoded or packed content:** UTF-16 text, compressed files and archives. Gitleaks does decode base64, hex and percent-encoding.
- **Content kept outside the repository:** a submodule's files and Git LFS objects. The scan sees only the pointer. The repository uses neither today.
- **On `main` only:** file types that `main`'s root `.gitattributes` marks binary (`.png`, `.ico`, `.icns`). Pull requests are scanned without that list, so these changes were scanned when they were proposed.
- **Very large files are scanned, but slowly.** A 57 MB text file took three minutes on a laptop. A scan that runs past the job's 15-minute limit fails the check rather than passing it.

These do not hide a secret: NUL bytes (git's own binary detection is overridden), `working-tree-encoding` (the commit stores UTF-8), `.mailmap` (it changes only author names), a `.gitattributes` in the pull request, and inline `gitleaks:allow` comments.

## 2. The `release` environment

**Settings › Environments › New environment**, name `release`:

- *Deployment branches and tags*: choose *Selected branches and tags*, then **Add deployment branch or tag rule**, type `main` and add it. Only `main` can then use the environment or its secrets.
- *Required reviewers*: optional, and only on a public repository. With yourself as reviewer, every release run waits for your approval before the four builds, and again before the attestation, the draft and the Store package, which reach the environment at about the same time. Leave *Prevent self-review* off, or you cannot approve your own runs. Choose **Save protection rules**.
- *Environment secrets*: the signing secrets below, when you have them. Keep them here, not as repository secrets, so only the release jobs on `main` can read them.

## 3. Variables and secrets

GitHub installers can be built without any of these settings. The [Store workflow](#microsoft-store) requires the three MSIX variables to package the app. Automated submission also needs a Microsoft identity and an explicit opt-in.

**Repository variables**: *Settings › Secrets and variables › Actions*, tab *Variables*, **New repository variable**. Enter the name exactly as below.

| Name | Value | Where it comes from |
| --- | --- | --- |
| `MSIX_IDENTITY_NAME` | for example `12345Example.DataStratum` | Partner Center › your app › *Product management › Product identity* › `Package/Identity/Name` |
| `MSIX_PUBLISHER` | `CN=` followed by a GUID | Same page, `Package/Identity/Publisher`. The workflow accepts only `CN=<GUID>`. |
| `MSIX_PUBLISHER_DISPLAY_NAME` | your publisher name | Same page, `Package/Properties/PublisherDisplayName` |
| `POSTHOG_PROJECT_KEY` | a PostHog project token, `phc_` followed by letters and digits | PostHog › the DataStratum project › *Settings › Project › General › Project token*. It is write-only and public by design. Without it, release builds send no [usage statistics](usage-statistics.md) and never ask. Check the project's privacy settings in [RELEASING.md](../RELEASING.md) before each release. |
| `WINDOWS_TIMESTAMP_URL` | an RFC 3161 timestamp server | Your code-signing certificate's issuer. Defaults to `http://timestamp.digicert.com`. Used only when Windows signing is configured. |

**Environment secrets** of `release`: *Settings › Environments › release*, under *Environment secrets*, **Add environment secret**. Do not add them under *Secrets and variables › Actions*, where every workflow could read them.

| Name | Value | Where it comes from |
| --- | --- | --- |
| `APPLE_CERTIFICATE` | base64 of a password-protected `.p12` | A **Developer ID Application** certificate exported from Keychain Access, then `base64 -i certificate.p12 \| pbcopy` |
| `APPLE_CERTIFICATE_PASSWORD` | the `.p12` export password | Chosen when you export it |
| `APPLE_SIGNING_IDENTITY` | `Developer ID Application: NAME (TEAMID)` | `security find-identity -v -p codesigning` |
| `APPLE_ID` | your Apple Account email | For notarization |
| `APPLE_PASSWORD` | an app-specific password | [account.apple.com](https://account.apple.com) › *Sign-In and Security › App-Specific Passwords* |
| `APPLE_TEAM_ID` | the ten-character team ID | [developer.apple.com/account](https://developer.apple.com/account) › *Membership details* |
| `WINDOWS_CERTIFICATE` | base64 of a password-protected `.pfx` | An OV or EV code-signing certificate that can be exported as `.pfx` |
| `WINDOWS_CERTIFICATE_PASSWORD` | the `.pfx` password | Chosen when you export it |

macOS signs only when the first three Apple secrets all exist, and notarizes only when the last three exist as well. A partial set is ignored, and the build falls back to ad hoc signing. The signing status of each platform appears in the release notes.

No secret reaches pull requests: `checks.yml`, `native.yml` and `contributor-checks.yml` use none, run with a read-only token, and never use `pull_request_target`.

The build steps that hold signing material also run the project's build scripts and their dependencies: on macOS the `APPLE_*` values are in the environment of `pnpm tauri build`, and on Windows the certificate is imported into the runner's user store before the build. This is how Tauri signs. Once there is a certificate, prefer one held in a cloud HSM with a `signCommand`, so the key never reaches the runner.

**Dependabot and the DCO.** The sign-off check skips pull requests opened by `dependabot[bot]`: they are automated dependency updates, and GitHub sets the pull request author, so a commit cannot claim it. Merge commits, such as those from *Update branch*, are skipped as well. Every other commit needs a `Signed-off-by` with its author's or committer's email address.

## 4. Attestations

Once the repository is public, every release run records a [build provenance attestation](https://docs.github.com/en/actions/security-for-github-actions/using-artifact-attestations/using-artifact-attestations-to-establish-provenance-for-builds) for each installer, and the notes show how to check one:

```sh
gh attestation verify FILE --repo maikelohcfg/datastratum \
  --signer-workflow maikelohcfg/datastratum/.github/workflows/release.yml --source-ref refs/heads/main
```

The two last options matter: without them, an attestation from any workflow or branch of the repository would pass. The attestation job runs in the `release` environment, so only `main` can create one. Attestations do not depend on the release being published. While the repository is private, the job is skipped: GitHub offers attestations for private repositories only on Enterprise Cloud.

## What users see

| Platform | Without signing secrets | What the person installing does |
| --- | --- | --- |
| macOS (Apple silicon and Intel) | The bundle has an ad hoc signature and lacks notarization. | Gatekeeper may block a download. Check its hash and build attestation first. Follow [Apple’s guidance](https://support.apple.com/en-us/102445) if you decide to trust the app. |
| Windows x64 | The GitHub installer and application are unsigned. | [SmartScreen](https://learn.microsoft.com/en-us/windows/security/operating-system-security/virus-and-threat-protection/microsoft-defender-smartscreen/) may warn about the download. Verify the checksums and provenance before running it. |
| Linux x64 | DEB and RPM are not signed. | Compare the SHA-256 with `SHA256SUMS`, then install with `apt` or `dnf`. |

Both disk images ran on a development Mac. The release workflow signs the app, CLI, MCP companion and DuckDB framework ad hoc and checks the bundle with [macos_signature.py](../scripts/release/macos_signature.py). The hardened runtime stays off for these builds because library validation would reject the ad hoc DuckDB framework. First launch with browser quarantine on a clean Mac and the Windows SmartScreen prompt still need verification.

## Microsoft Store

> [!WARNING]
> **Do not reuse the 1.1.1.0 package.** Partner Center accepted the [corrected manifest](verification/release-0.1.1.md#microsoft-store) for ingestion, then denied `unvirtualizedResources` under policy 10.6.3 on December 28, 2026. Use the current packager to build a higher version. Verify the certified package on clean Windows 11 x64 before announcing availability.

The [Store listing](https://apps.microsoft.com/detail/9P0C4X1LM21P) uses product `9P0C4X1LM21P`. The approved 0.1.3 package uses version `1.1.3.0`, standard virtualization and only `runFullTrust`. Microsoft signs the Store package.

### Default setup without a Microsoft publishing identity

With the repository variable `STORE_AUTO_SUBMIT` absent or set to `false`, publication dispatches **package**. GitHub builds and tests the MSIX without running the Microsoft sign-in job. No billing profile or payment method is needed for this workflow. Download the ZIP in the run summary within one day and extract it. Compare the SHA-256 of the MSIX to the summary. Only submit a newer package when there is no open submission. In Partner Center open DataStratum, start an update, replace the x64 MSIX, check that only `runFullTrust` is requested, review the listing and submit for certification.

### Enable automated submission

[Microsoft’s work account setup](https://learn.microsoft.com/en-us/partner-center/enroll/create-work-account) may require a billing account and card even for [Entra ID Free](https://learn.microsoft.com/azure/cost-management-billing/manage/microsoft-entra-id-free). Leave the switch off if you have no suitable tenant.

1. Keep the three repository variables above in sync with **Partner Center › Product management › Product identity**. The [submission API](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-app-submissions) requires an existing published submission. Check that the app remains free and uses immediate publication after certification.
2. In **Settings › Environments** create `microsoft-store`. Under **Deployment branches and tags** choose **Selected branches and tags**. Allow only the branch `main`, without a tag rule. Protect changes to workflows and release scripts on main. An environment identity is available to any permitted job targeting that environment with OIDC enabled.
3. Associate a dedicated Microsoft Entra tenant with the publisher in Partner Center. Register a single-tenant app for DataStratum publishing. Add the app in Partner Center user management with the required Manager role. This role has publisher-wide reach. Use the app only for this workflow. No Azure subscription, paid trial, certificate or client secret is used by the code.
4. Add a federated identity credential to the app with issuer `https://token.actions.githubusercontent.com`, audience `api://AzureADTokenExchange` and exact subject `repo:maikelohcfg@939605/datastratum@1500111185:environment:microsoft-store`. Use a custom issuer entry if the portal template omits the [immutable repository IDs](https://docs.github.com/en/actions/reference/security/oidc#immutable-subject-claims). Verify the subject again after any repository rename, transfer or OIDC policy change.
5. Set `STORE_TENANT_ID` and `STORE_CLIENT_ID` in **microsoft-store › Environment variables** to the directory ID and application (client) ID respectively. Run **Actions › Microsoft Store › Run workflow** on `main` with an already published tag and mode `check`. Confirm the reported live version matches Partner Center. This mode reads Microsoft data without creating a submission.
6. Only after a successful check, set the **repository** variable `STORE_AUTO_SUBMIT` to `true` to submit future eligible releases. Remove the variable to return future releases to package-only mode. This does not cancel runs already dispatched or disable a maintainer’s manual `submit` option.

### Publish and recover

- Publish a reviewed draft through GitHub. The [Store workflow](../.github/workflows/store.yml) listens for publication in the public upstream repository. Numeric 0.x tags qualify even with GitHub’s prerelease flag, as set by the [release script](../scripts/release/version.py). Labelled tags and prereleases from 1.0 onward are excluded. GitHub suppresses release events from the repository workflow token. If automation ever replaces manual publication, dispatch this workflow explicitly from that publisher.
- The publication run dispatches on `main` with the tag, release ID and source commit. Windows checks the tag against main, app version, public release digest, checksum and GitHub build attestation. It installs the published NSIS, packs its files using the Windows SDK, unpacks and compares them, then runs desktop and companion smoke checks. The MSIX version is `(major + 1).minor.patch.0`. Thus 0.1.4 becomes 1.1.4.0 and 1.0.0 becomes 2.0.0.0. The optional Store version in **Release draft** only produces a rehearsal artifact.
- In `check` or `submit` mode, a separate job checks the installer digest again and verifies the tested MSIX hash, identity and exact unsigned manifest before requesting short-lived Microsoft access. Only `submit` clones the last published submission, replaces the x64 package, updates US release notes and certification instructions, uploads the ZIP and checks the draft again before commit. Check certification separately. Never add the unsigned MSIX to a public release.
- For a rehearsal run `package` on a published tag. It has no Microsoft access and retains the package for one day. To recover a missed event, inspect the published release and Partner Center, then run `submit` on main with the tag. Leave the optional event fields blank for a manual run. A matching live version or matching processing submission needs no further submission. Older versions and unrelated pending work stop the run.
- On a timeout or failed commit, check the submission ID and status in Partner Center before any retry. No automatic retries or deletions are made. Avoid editing API-created drafts in the dashboard. Resolve a conflicting draft or failed certification deliberately before resuming. Disable **Microsoft Store** in Actions to pause future submissions. Remove the app’s federated credential to revoke its ability to sign in.
- Keep the listing’s WebView2 requirement, privacy disclosures, ratings and distribution current. Review any changes to capabilities, listing requirements or package layout separately. Test the certified app on clean Windows 11 x64.

### What the manifest does and what is still open

- **Visual C++ desktop runtime.** DuckDB imports `VCRUNTIME140_1.dll` before the workbench opens. The Store resolves [the desktop framework dependency](https://learn.microsoft.com/en-us/troubleshoot/developer/visualstudio/cpp/libraries/c-runtime-packages-desktop-bridge) for the x64 package. From 0.1.4 the workflow signs a disposable copy, registers it with the Microsoft framework on a hosted Windows runner and checks the runtime actually loaded by the desktop. The unsigned Store upload stays untouched. The [GitHub installer may need the separate x64 runtime](guide/install.md#windows-reports-a-missing-visual-c-dll).

- **Full trust.** Every entry point is `Windows.FullTrustApplication` and the package declares the restricted capability `runFullTrust`.
- **Execution alias.** Only the workbench appears in Start. Its [app execution alias](https://learn.microsoft.com/en-us/windows/apps/desktop/modernize/desktop-to-uwp-extensions) targets `datastratum-mcp.exe` so assistant configurations can survive Store updates. Partner Center required a headless-app waiver for the old hidden entries and rejected a manifest with two alias extensions on the workbench. Test `Get-Command datastratum-mcp.exe` in a new PowerShell window. Check that an MCP client can start the companion with standard input and output attached. The [CLI ships in the package](../apps/cli/README.md#using-the-microsoft-store-package) without a global command.
- **Four-part version.** See step 1 above.
- **App data.** Keep [standard MSIX virtualization](https://learn.microsoft.com/en-us/windows/msix/desktop/desktop-to-uwp-behind-the-scenes). Windows may redirect new files under `%LOCALAPPDATA%\org.datastratum.desktop` into package storage and remove them on uninstall. Existing files can behave differently. Back up important settings before uninstalling. Do not assume a separately installed CLI shares the packaged desktop's history. Test a fresh profile and a profile with existing installer state using disposable connections. Check saved connections and credential retrieval after restart, CLI history in both directions and whether an external assistant can read its configuration.
- **Profile and sample checks.** On a disposable Windows account, launch the installed package from Start. Save a test connection without a password. Quit, relaunch and confirm it appears in Explorer. Choose **Home → Try a sample database**, open **orders**, check for six rows, disconnect and repeat. A successful WebView2 startup alone leaves these private storage paths untested.
- **The companion's pipe is not affected.** On Windows the companion derives its named pipe from the state directory path and the user's SID only. Named pipes are not virtualized, so it reaches the desktop either way.
- **Assistant configuration after Store updates.** When the desktop has a package identity (`GetCurrentPackageFamilyName` succeeds), the companion path it shows to copy and writes into an assistant's configuration is the execution alias, never `current_exe()`'s versioned folder under `C:\Program Files\WindowsApps`. It gives `%LOCALAPPDATA%\Microsoft\WindowsApps\<package family name>\datastratum-mcp.exe` if present, otherwise `%LOCALAPPDATA%\Microsoft\WindowsApps\datastratum-mcp.exe`. The family name does not contain the version, so both paths survive updates. Presence is read without following the alias (`symlink_metadata`), because an alias is a reparse point that opening cannot follow. This is expected to report the alias as a file. In the Rust 1.96.1 standard library, `symlink_metadata` opens the path with `FILE_FLAG_OPEN_REPARSE_POINT`. A reparse point counts as a symlink only if its tag has the name-surrogate bit, and the alias tag `IO_REPARSE_TAG_APPEXECLINK` does not. This has not been checked on a real install. If neither alias is present, for example after the companion's alias is turned off under *Settings › Apps › Advanced app settings › App execution aliases*, AI integrations says "The installed MCP companion executable could not be found." and offers no configuration. An entry written earlier keeps the alias path and is expected to work again when the alias is turned back on; this has not been tried. The NSIS install, macOS and Linux still give the companion beside the desktop.
- **Moving between the installer and the Store package.** The installer from the Releases page writes the companion beside `datastratum-desktop.exe`, and the Store package writes the alias. So on a computer that switches from one to the other, the assistant's existing `datastratum` entry names the other install's companion. **Preview install** and **Preview removal** in AI integrations both report "A different entry already uses the name datastratum. Review it in your assistant’s settings." and offer no **Install configuration** or **Remove configuration** button. Edit or delete that entry by hand in the assistant's configuration file, then install it again from AI integrations. The guide says the same in [External MCP clients](guide/mcp-clients.md#if-it-does-not-work).
- **Where the code is.** The companion path is chosen in `apps/desktop/src-tauri/src/mcp_clients/companion.rs` and `crates/desktop-native/src/package.rs`.
- **WebView2.** Not declared as a package dependency. Windows 11 includes the Evergreen runtime. On a Windows 10 device without it, the app cannot start, and the Store listing must say so.
- **Store installation checks.** Verify WebView2 startup and the Windows credential prompt. Open *Tools › AI integrations*, confirm that the copied configuration names an alias path, install it for one assistant, call a tool, update the package to a higher Store version and call a tool again. Then turn the companion's alias off, reopen AI integrations, turn the alias on again and call a tool.

To check a manifest locally, generate one and validate it against Microsoft's published schemas (from the [msix-packaging](https://github.com/microsoft/msix-packaging) repository, `resources/AppxPackaging/Manifest/Schema`). That validator cannot check eight non-standard pattern facets or the names of restricted capabilities. `makeappx` in the workflow is the authoritative check.

```sh
python3 scripts/release/msix.py manifest --store-version 1.1.0.0 --identity-name Example.DataStratum \
  --publisher CN=00000000-0000-0000-0000-000000000000 --publisher-display-name Example --output AppxManifest.xml
python3 -m pip install xmlschema   # in a virtual environment
python3 scripts/release/msix.py validate AppxManifest.xml --schemas PATH/TO/Manifest/Schema
```

## Adding Apple signing later

1. Join the [Apple Developer Program](https://developer.apple.com/programs/) as an individual or organization.
2. In Xcode › *Settings › Accounts › Manage Certificates*, or at [developer.apple.com/account/resources/certificates](https://developer.apple.com/account/resources/certificates/list), create a **Developer ID Application** certificate. Export it with its private key from Keychain Access as a `.p12` with a strong password.
3. Create an app-specific password for notarization and look up the team ID.
4. Add the six `APPLE_*` environment secrets to `release` as in the table above. Delete the local `.p12` once it is stored.
5. Run a release. The macOS builds then sign with the Developer ID and the hardened runtime, Tauri submits the app for notarization and staples the ticket, and `macos_signature.py` expects `signed-notarized`. The notes change to match. The *Open Anyway* step disappears for users.
6. Qualify the signed build: signing changes the installers. On a Mac, run `spctl --assess --type execute -v` on the app inside the DMG and `xcrun stapler validate` on the app.

## Adding Windows signing later

The workflow can sign with an exportable `.pfx` through the `WINDOWS_CERTIFICATE` secrets. Most new OV and EV certificates live on hardware tokens or in cloud HSMs and cannot be exported. For those, for example Azure Artifact Signing, Tauri needs a custom `signCommand` in `bundle.windows`, which the workflow does not set up yet. With a certificate, the workflow installs the build on the runner and records `signed` only if `Get-AuthenticodeSignature` reports a valid signature on the installer, `datastratum-desktop.exe`, `datastratum.exe` and `datastratum-mcp.exe`. Whether Tauri signs the two companion executables has not been tried; if it does not, the first signed run fails here instead of publishing them unsigned. Signing does not remove SmartScreen warnings at once: the certificate has to build reputation first. The Store package is signed by Microsoft either way.

## Checking workflow changes locally

The `contribution` check runs `actionlint` 1.7.12 and `zizmor` 1.33.1 (offline audits, default persona) on every pull request, both pinned by checksum. Run the same before you push:

```sh
actionlint                                  # syntax, expressions and shellcheck on run: scripts
zizmor --offline .github/workflows/         # injection, permissions and pinning audits
bash scripts/ci/test-release-scripts.sh     # release scripts with synthetic inputs
```
