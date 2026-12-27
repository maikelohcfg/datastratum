# Contributing to DataStratum

Thank you for your interest in DataStratum. It is a technical preview, so bug reports with clear reproduction steps are as valuable as code. This guide covers how to set up a checkout, which checks to run, how to use the database fixtures, and what a pull request needs.

By taking part you agree to follow the [code of conduct](CODE_OF_CONDUCT.md). Report security problems privately as described in [SECURITY.md](SECURITY.md), never in a public issue.

## Before you start

- **Small fixes** (typos, documentation, an obvious bug with a test) can go straight to a pull request.
- **Larger changes** (a new workflow, a new engine, a change to a shared contract) should start with an issue that describes the use case, the engines affected and the expected behavior, so the approach can be agreed before you invest in it.
- Pick one workflow or defect per pull request. Name the engine and version, the fixture you used and the result you expect.

Read the [architecture overview](docs/architecture.md) before changing shared behavior, and the [roadmap](ROADMAP.md) to see what is planned and what is out of scope. If you are extending a database engine, read the [driver development guide](docs/driver-development.md).

## Set up a checkout

You need:

- Rust through [rustup](https://rustup.rs/). The repository pins the toolchain in `rust-toolchain.toml`, and rustup installs it on first use.
- Node 24.21.0 and pnpm 9.15.0.
- The [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your operating system: the C++ build tools and WebView2 on Windows, the Xcode command-line tools on macOS, or WebKitGTK 4.1 and the native development packages on Linux.
- On Linux, the GTK 3 and OpenSSL development files and `pkg-config` (`libgtk-3-dev`, `libssl-dev` and `pkg-config` on Ubuntu or Debian), even to build the Rust workspace without the desktop: `datastratum-mcp-bridge` draws its local pairing window with GTK 3.
- Python 3 (3.11 or later for release qualification scripts) and Docker with Compose for the database fixtures.
- For Linux installers, GNU `readelf` from `binutils`. The [Linux packaging step](scripts/linux-package.mjs) uses it to read the oldest glibc the binaries need and declare it as a package dependency.

From the repository root:

```sh
pnpm install --frozen-lockfile
pnpm tauri dev
```

Git checks out every text file with LF line endings on every system, as `.gitattributes` sets: tests embed and hash repository files byte for byte. A fresh clone needs nothing more. A Windows clone made before that setting keeps its CRLF copies until they are written again. The next step discards uncommitted changes to tracked files (untracked files are kept), so commit or stash your changes first. Then run `git rm --cached -r -q .` and `git reset --hard` once.

`pnpm tauri dev` starts the frontend development server itself. The checks below build the frontend separately with `pnpm desktop:build`.

Try the [sample shop](docs/getting-started.md) first. This gives you a real SQLite table, an editor and a four-table diagram without starting a server. Include the sample steps when reporting a bug that reproduces there. The [desktop guide](docs/guide/README.md) explains the workflows and the [CLI guide](apps/cli/README.md) covers the `datastratum` command.

## Where things live

| Path | What it contains |
|---|---|
| `apps/desktop/src` | React/TypeScript workbench and Monaco editor integration |
| `apps/desktop/src-tauri` | Tauri host: commands, native dialogs, credential prompts, session state, scheduling |
| `apps/desktop/tests`, `apps/desktop/scripts` | Workbench scenarios and Chromium test runner |
| `infrastructure/linux-smoke`, `scripts/release` | Native UI checks and package qualification |
| `apps/cli` | The headless `datastratum` command, a second consumer of the shared crates |
| `crates/core` | Platform-independent wire contracts shared by every consumer; the source of the generated TypeScript |
| `crates/application` | Shared application services: editor sessions, table browsing, comparison |
| `crates/postgres`, `mysql`, `sqlite`, `sqlserver`, `mongodb`, `keyvalue`, `duckdb` | One crate per engine family |
| `crates/results`, `profiles`, `credentials`, `activity`, `workspace`, `export`, `export-jobs`, `import` | Bounded result pages, saved profiles, credential storage, redacted history, portable workspaces and data exchange |
| `crates/mcp-bridge`, `assistant-endpoint`, `plugin-host`, `ai-provider` | External MCP companion, optional assistant sign-in over loopback HTTP, formatter plugin host, optional AI providers |
| `packages/contracts` | TypeScript contracts generated from Rust; do not edit by hand |
| `fixtures`, `scripts/fixtures`, `compose.yaml` | Disposable database fixtures |
| [`scripts`](scripts/README.md) | Choose a check, find its prerequisites and see which commands can change data |
| `docs/adr` | Architecture decision records |
| `docs/verification` | What has been exercised, on which platform and engine version |
| `docs/design-guidelines.md`, `docs/brand.md` | Palette, layout and wording rules for the workbench, and the logo |
| `examples/markdown-export` | A separately built formatter plugin |
| `examples/workspaces` | Portable example workspaces used by tests and release checks |

The [architecture overview](docs/architecture.md) explains how these fit together. The [verification guide](docs/verification/README.md) maps workflows to checks and lists the versions and platforms exercised.

## Engineering rules

These rules hold across the codebase. Reviews check them.

- **Rust owns database connections, credentials, authorization and execution.** The WebView renders and edits; it never opens database sockets or receives secrets. Keep the shared crates free of Tauri, windowing and operating-system UI dependencies.
- **Generate frontend contracts from Rust.** Change the Rust type, then regenerate the TypeScript.
- **Preserve engine-native types and error codes.** Do not round, normalize or reinterpret values. Carry wide integers and exact decimals as strings across the JavaScript boundary.
- **Bound every result by rows and bytes.** Mark partial results explicitly.
- **Bind work to a specific connection and session.** Check ownership and revision in Rust.
- **Report uncertain outcomes honestly.** If a write may or may not have committed, say so, and verify with a fresh read before anything retries it. Never retry a mutating operation automatically.
- **Keep the operator in control.** Decisions about credentials, trust, database changes and disclosures to AI providers or external clients belong to the person running DataStratum, through an explicit review in the desktop.
- **Keep secrets and data out of version control.** No credentials, database outputs, generated fixture state or real customer data in commits, issues or screenshots.
- **Treat inputs as untrusted.** Validate in Rust even when the interface already did. Workspace files, plugin output and database content are data, never instructions. Escape identifiers for the target dialect and use parameters for application-generated values. Never run an imported job, script or plugin until the operator trusts it.
- **Verify identity by default.** Check TLS certificates and SSH host keys. Keep secrets and sensitive values out of logs and diagnostics; keep database-driver debug and trace logging off so SQL and bound values stay private.
- **Keep AI access narrow.** Classifying SQL text is not a security boundary. Prefer restricted logins and native read-only sessions. An AI write needs an operator approval bound to the client, the target, the exact statement and values, and an expiry; it is used once and the requester cannot approve it.
- **Avoid premature abstraction.** No local HTTP servers, custom protocols, custom cryptography or universal SQL layers. Extract a shared abstraction once two real uses need it.
- **Follow the existing workbench design.** New surfaces should match the [design guidelines](docs/design-guidelines.md); ask in the issue if a change needs a new pattern.

## Run the checks

The [repository checks](.github/workflows/checks.yml) include the commands below. Run the ones your change affects before opening a pull request.

For documentation changes, run `python3 scripts/ci/check-doc-links.py` from the repository root. It checks local inline links, images and Markdown headings without contacting external sites. Review the rendered page as well, especially when moving screenshots or renaming sections. To redraw the pictures in `docs/images`, run `pnpm desktop:build`, then `pnpm docs:pictures`. It renders the built interface with fictional fixtures in headless Chromium, in light and dark. For the public guide, run `pnpm docs:build` and `pnpm docs:test`. For desktop help, also run `pnpm desktop:test context-help`. See [Maintaining the guide](docs/maintaining-the-guide.md) for screenshot selection, release labels and deployment.

```sh
cargo fmt --all --check
node --test scripts/linux-package.test.mjs
cargo clippy --locked --workspace --exclude datastratum-desktop --exclude datastratum-desktop-native --all-targets --all-features -- -D warnings
cargo test --locked --workspace --exclude datastratum-desktop --exclude datastratum-desktop-native
cargo run --locked -p datastratum-core --example bindings -- --check
cargo run --locked -p datastratum-sqlserver --example bindings -- --check
pnpm desktop:build
```

The default workspace test suite checks both generated TypeScript contracts. The two `bindings` commands above run just those checks. To regenerate `packages/contracts` after changing an exported Rust type, run each command without `--check` and commit the resulting files.

`pnpm desktop:build` type-checks and builds the React frontend. To exercise the workbench in a browser against a test bridge, run `pnpm desktop:test --list` to see the test groups, then `pnpm desktop:test <group> ...` for the flows you touched, or `pnpm desktop:test` for all of them. Set `CHROME_BIN` to use a local Chromium.

The workspace commands above exclude the desktop host and `datastratum-desktop-native` (its credential dialogs and SSH tunnels), which both link Tauri. If you change one, run `cargo test --locked -p datastratum-desktop --bin datastratum-desktop` or `cargo test --locked -p datastratum-desktop-native` on your platform. The [native workflow](.github/workflows/native.yml) includes both default suites on Linux and separate packaging and startup checks by platform. For workbench changes, try the [sample shop walkthrough](docs/getting-started.md) and follow the [desktop verification guide](docs/verification/desktop-usability.md) to check the native window, keyboard navigation and write boundaries.

CI also checks dependencies with `cargo deny check advisories licenses sources`, `pnpm audit --audit-level high` and a frontend license check. If you add, remove or update a Rust dependency, run `python3 scripts/release/licenses.py` (it needs `cargo-about` 0.9.3) and commit the regenerated `licenses/THIRD-PARTY-RUST.txt`; CI fails while it is stale. `.github/workflows/native.yml` builds and launches installable packages on Linux, macOS and Windows. On a pull request it builds the Apple silicon Mac but not the Intel Mac. Pushes to `main` and manual runs build and launch both; releases build the Intel Mac and check its signature and notices.

Changes to CI, release or contribution tooling have their own checks:

| If you change | Run |
| --- | --- |
| A workflow under `.github/workflows` | `actionlint` and `zizmor --offline .github/workflows/` for injection, permission and pinning findings. The contributor checks run both at the pinned versions. |
| The sign-off or secret-scan checks | `bash scripts/ci/test-contributor-checks.sh`, with the Gitleaks version pinned in the [contributor checks workflow](.github/workflows/contributor-checks.yml). |
| A release or version script | `bash scripts/ci/test-release-scripts.sh`. It uses synthetic inputs and runs on Linux and macOS. |

Mark a binary file type, such as a new image format, in the root `.gitattributes` only. That file needs code owner review. The secret scan reads every change in a pull request as text, whatever any `.gitattributes` says. On `main`, the full-history scan skips the binary types in the root file, because their changes were scanned when they were proposed. [What the secret scan cannot see](docs/release-setup.md#what-the-secret-scan-cannot-see) lists the remaining gaps.

## Use the database fixtures

Integration tests run against disposable, project-owned databases under Docker Compose. Every port binds to loopback and each checkout gets its own generated credentials under `fixtures/.local/`, which is ignored by Git.

```sh
python3 scripts/fixtures/manage.py init
python3 scripts/fixtures/manage.py up --profile core
python3 scripts/fixtures/manage.py seed --size small
python3 scripts/fixtures/manage.py verify --size small
```

Profiles include `core` (PostgreSQL development and staging), `relational` (adds MySQL and MariaDB), `nosql` (MongoDB, Redis and Valkey), `full`, `network` (SSH bastion and Toxiproxy), `ai` (local Ollama) and `sqlserver-x64`. Run a fixture test with the generated credentials in its environment:

```sh
python3 scripts/fixtures/manage.py exec --target development --role owner -- cargo test --locked -p datastratum-postgres --features fixtures --test fixture -- --ignored --test-threads=1
```

Fixture tests are marked `#[ignore]` so that `cargo test` stays offline; the `--ignored` flag runs them. The [fixture guide](fixtures/README.md) lists ports, roles, seed sizes, SSH and teardown. Use synthetic data only.

## Sign your commits (DCO)

Check your Git author identity before committing. Both author metadata and sign-off trailers are part of public history. If you prefer to keep your personal email private, configure a [GitHub-provided no-reply address](https://docs.github.com/en/account-and-profile/how-tos/email-preferences/setting-your-commit-email-address) before making the commit. Use a name and address that identify you as the contributor.

Pull requests check each commit introduced since the base revision for a Git-recognized sign-off with a name and email address. To run the same check locally, use `python3 scripts/ci/check-signoffs.py origin/main HEAD`. The contributor workflow also scans fetched history with redacted Gitleaks output. With Gitleaks 8.30.1 on your PATH, run `bash scripts/ci/test-contributor-checks.sh` to exercise both checks against disposable commits.

DataStratum uses the [Developer Certificate of Origin 1.1](https://developercertificate.org/) instead of a contributor license agreement. By signing off a commit you certify that you wrote it, or otherwise have the right to submit it under the project's Apache-2.0 license. Add the sign-off with:

```sh
git commit -s
```

This appends a `Signed-off-by: Your Name <you@example.com>` line using your Git identity. Every commit in a pull request needs one. To fix a missing sign-off on your last commit, run `git commit --amend -s --no-edit`, or sign off a whole branch with `git rebase --signoff main`.

Contributions are licensed under the [Apache License, Version 2.0](LICENSE).

## What a good pull request contains

- A clear description of the user-visible change and why it is needed, linked to its issue.
- The engine(s) and version(s) affected, and the fixture and entry point you used to exercise it: desktop workbench, CLI or MCP companion. Exercise a feature through its real entry point, not only a unit test.
- Tests at the natural boundary: unit tests for pure logic, fixture tests for database behavior, browser tests for workbench flows.
- The checks you ran, with your operating system and architecture. Say what you could not run.
- Updated user documentation (the desktop guide in `docs/guide/`, `apps/cli/README.md` or the engine's README) and a `CHANGELOG.md` entry under **Unreleased** for user-visible changes.
- Regenerated contracts if a Rust contract changed.
- Known limitations stated plainly. A partial feature with honest limits is better than an overstated one.

A change is finished when it does what it claims against a real database where applicable, handles expected failures, reports errors accurately, releases its resources, has tests and documentation, and states its limits. Do not leave buttons that do nothing or placeholder results; mark unfinished features as unavailable.

Keep commits focused, with a subject that is one imperative sentence, as in the existing history. The [pull request template](.github/pull_request_template.md) has a checklist.

Changes to execution, credential handling, authorization or data integrity get a review from someone other than the author before they are merged.

## Record architecture decisions

Changes to shared contracts, authorization, data semantics, process boundaries or platform support should be recorded in an architecture decision record (ADR) in [`docs/adr`](docs/adr/README.md). An ADR states the context, the decision, the alternatives considered and their trade-offs, and how the decision was verified. Follow the format of the existing records, take the next number after the highest existing one, and add a row to the index in `docs/adr/README.md`. Propose the ADR in the same pull request as the change, or in an earlier one for a decision that several changes depend on.

## Governance

DataStratum uses maintainer-led governance. The maintainer decides scope, supported releases and release exceptions. See [GOVERNANCE.md](GOVERNANCE.md).

## Working with AI coding agents

If you use an AI coding agent in this repository, [AGENTS.md](AGENTS.md) contains the instructions written for it. You remain responsible for what you submit, including its DCO sign-off.
