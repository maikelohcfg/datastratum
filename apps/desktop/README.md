# <img src="src/brand/datastratum-icon.svg" alt="" width="40" height="40" /> Desktop app source

This folder holds the DataStratum desktop app: a React/TypeScript interface in `src/` over the Rust host in `src-tauri/`. The desktop runs in the operating system's WebView. Rust manages saved profiles, credential references and each open connection's database sessions. [Architecture](../../docs/architecture.md) · [DataStratum brand](../../docs/brand.md)

**Using the app?** Start with [getting started](../../docs/getting-started.md), then the [desktop guide](../../docs/guide/README.md).

## Build locally

Use Node 24.21.0, pnpm 9.15.0 and the toolchain pinned in the repository. Install the system dependencies for the target desktop. Windows requires the C++ desktop build tools and WebView2. macOS requires the Xcode command-line tools. Linux requires WebKitGTK 4.1 and the native development packages for the target distribution. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

Run these commands at the repository root.

```sh
pnpm install --frozen-lockfile
pnpm desktop:build
pnpm tauri dev
```

The Vite development server binds to the loopback address on port 1420. The packaged application reads its bundled assets locally.

The build prepares the checksum-pinned DuckDB 1.4.2 C runtime for the target OS. To prime a build without network access, run `python3 scripts/prepare_duckdb.py` once while connected. For a cross-build, pass the Rust target triple with `--target`. The desktop package includes the runtime and its notices. [Build preparation](../../scripts/prepare_duckdb.py)

## Run against the PostgreSQL fixtures

For a disposable development session, start and seed the repository's local fixtures as described in [CONTRIBUTING](../../CONTRIBUTING.md#use-the-database-fixtures). Build the app with the optional loopback-fixture feature and run it under the fixture's restricted reader.

```sh
pnpm tauri build --ci --no-bundle --features fixtures -- --locked
python3 scripts/fixtures/manage.py exec --target development --role reader -- target/release/datastratum-desktop --fixture
```

Use `target/release/datastratum-desktop.exe` on Windows. To verify that the connected React explorer renders actual database metadata, use the same fixture build with the smoke runner.

```sh
python3 scripts/fixtures/manage.py exec --target development --role reader -- node apps/desktop/scripts/native-smoke.mjs target/release/datastratum-desktop --fixture
```

To open a connection from environment variables instead of a saved profile, see [connect from environment variables](../../docs/guide/connections.md#connect-from-environment-variables).

## Package and launch

Build the format for your host from the repository root. To build every installer with checksums and inventories for a release candidate, follow [RELEASING.md](../../RELEASING.md).

| Host | Build command | Package location |
| --- | --- | --- |
| Windows x64 | `pnpm tauri build --ci --bundles nsis -- --locked` | `target/release/bundle/nsis/*.exe` |
| macOS Apple Silicon or Intel | `pnpm tauri build --ci --bundles app,dmg -- --locked` | `target/release/bundle/dmg/*.dmg` |
| Ubuntu x64 | `pnpm tauri build --ci --bundles deb -- --locked` | `target/release/bundle/deb/*.deb` |

`pnpm desktop:smoke <executable-path>` starts the packaged binary with a hidden window. It waits up to 45 seconds for React to mount and call its Rust command. The host returns the dedicated exit code 42 on that path, which the test runner translates into success. Missing assets, WebView startup or IPC failures produce a failed test. A regular launch stays open until the user closes the application.

On macOS, the following runs the built application bundle.

```sh
pnpm desktop:smoke target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
```

The native workflow is set up to test the package contents. It runs the binary extracted from the Debian package under Xvfb, mounts the macOS disk image and launches its app, and runs the installed Windows binary after a silent NSIS installation. Each package job records its environment and, once every check in that job has passed, uploads the package. The workbench tests in Chromium and the Windows Rust tests run in separate jobs beside it and the upload does not wait for them; their failure fails `Native desktop result`, so use an artifact only from a run where that check passed. These are development artifacts. Release signing, notarization and clean-machine runs are still open; see the [roadmap](../../ROADMAP.md).

The TLS fixture can also launch the normal packaged executable, confirm an actual table rendered for its restricted reader and inspect the private journal afterwards. Run it against the executable inside the mounted macOS DMG or inside the extracted Linux package. For example, a local macOS app bundle can be exercised with the following commands.

```sh
python3 scripts/check-postgres-tls.py --desktop target/release/bundle/macos/DataStratum.app/Contents/MacOS/datastratum-desktop
pnpm --filter @datastratum/desktop exec playwright-core install chromium --only-shell
pnpm desktop:build
pnpm desktop:test
```

The browser suite exercises the bundled React frontend with a test bridge, including profile validation, trust decisions, independent Test and Save actions, active-session editing restrictions, explicit disconnect and pagination. The native TLS fixture exercises the driver against PostgreSQL. Add `--profiles --ssh` to that runner to exercise saved profiles with direct and tunneled database sessions. CI uses disposable fixture databases and builds installable desktop packages. [Result-page IPC benchmark](benchmarks/native-ipc.md)

To exercise the saved-profile workflow in the actual Debian amd64 package, build it and run the accessibility-driven smoke in its disposable desktop.

```sh
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.1_amd64.deb --linux-profile-ui
```

The smoke opens the app normally, creates a profile and enters the disposable reader’s password in the GTK protected control. It verifies Test, Save and Connect, opens the fixture table and runs the SQL workspace through its three execution scopes, formatting and Undo. The session-only run checks that the credential expires after restart. A separate desktop with a fresh GNOME keyring saves a device credential and reconnects after restart. PostgreSQL independently records the authenticated TLS sessions. [Focused Linux checks](../../infrastructure/linux-smoke/README.md)
