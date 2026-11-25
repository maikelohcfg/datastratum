# Native desktop workbench

The desktop opens the approved Cobalt workbench inside the operating system’s WebView. Rust manages saved profiles, credential references and the active database session. The default launch starts disconnected. [Approved Cobalt concept](../../docs/design/workbench-shell-v2/review.md)

## Build locally

Use Node 24.21.0, pnpm 9.15.0 and the toolchain pinned in the repository. Install the system dependencies for the target desktop. Windows requires the C++ desktop build tools and WebView2. macOS requires the Xcode command-line tools. Linux requires WebKitGTK 4.1 and the native development packages for the target distribution. [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/)

Run these commands at the repository root.

```sh
pnpm install --frozen-lockfile
pnpm desktop:build
pnpm tauri dev
```

The Vite development server binds to the loopback address on port 1420. The packaged application reads its bundled assets locally.

## Use a saved PostgreSQL profile

1. In **Explorer**, choose **New connection**. Enter a profile name, environment, database host, port, database and user. **Transport & trust** shows the logical hostname that PostgreSQL TLS must verify against the operating system’s trust store.
2. For a tunneled connection, enable **Use bastion** and enter its host, port and SSH user. Install OpenSSH’s `ssh` and `ssh-keyscan` and load the login key into your local SSH agent. On first use, choose **Test connection** to inspect the presented ED25519 host key. Obtain the full SHA256 fingerprint independently from the bastion administrator, then use **Compare and trust this host**. The pin applies to that bastion host and port on this device. A changed key blocks the connection. PostgreSQL TLS still verifies the logical database hostname through the tunnel.
3. **Test connection** reads catalog metadata, reports any error and closes its temporary session. **Save profile** persists the settings locally. Choose **Connect** to open the saved revision. Explorer lists visible objects, and the footer shows the active session and transaction state.
4. Reopen a profile under **Saved profiles** to inspect or edit it. **Disconnect** releases its active session and enables editing. The command palette also offers **Disconnect current session**, including for sessions opened from the launcher. The workbench supports one active connection profile and a separate database session for each open SQL tab. [Approved profile design](../../docs/design/connection-setup-v1/review.md)

**Open native entry** opens the operating system’s protected password field for the displayed database target. Choose device storage or **This session only**. A new or edited draft shows **Credential ready for this target** until you save it. An unchanged saved profile can receive an immediate credential update or a session-only override that expires when the app exits. When the profile reports **Credential outcome unconfirmed**, choose **Check status** to reconcile the original native item. [Native credential approval](../../docs/design/native-credential-v1/review.md) · [Platform verification](../../docs/verification/m0.md)

## Use the SQL workspace

Connect to PostgreSQL 16 and choose **New SQL** in the tab strip. Every new SQL tab opens a separate session on that connection. Changing tabs preserves its transaction, temporary tables, draft and most recent run while the tab is open. The footer and execution toolbar identify the active target.

| Action | Behavior | Keyboard |
|---|---|---|
| Run statement | Execute the complete statement at the cursor. | ⌘/Ctrl+Enter |
| Run selection | Execute one or more complete highlighted statements in source order. A partial statement is identified in the editor. | ⌘/Ctrl+Enter with a selection |
| Run all | Execute the entire active tab, including when text is selected. | ⌘/Ctrl+Shift+Enter |
| Format SQL | Reformat the selection, or the whole draft with an empty selection. One Undo restores the paste. | Shift+Alt/Option+F |

To run only the statement at the cursor while text is selected, open the Run menu and choose **Run current statement**, or press ⌘/Ctrl+Alt+Enter.

Choose a numbered statement under **Results** to inspect its typed rows and page through stored data. **Inspect value** shows the complete selected value. **Messages** shows the command tag, affected rows or SQLSTATE when available. The database grants for the connected account apply to every submitted command.

**Transaction** provides Begin, Commit and Roll back for this editor. Under PostgreSQL autocommit, earlier statements may have committed when a later command fails. The workbench stops sending subsequent statements after failure or cancellation. If an acknowledgement is lost, use a fresh editor to check the database outcome before considering another execution.

Revision 2 supports PostgreSQL 16 sessions using UTF-8 and standard-conforming strings. The draft limit is 512 KiB and the batch limit is 128 statements. Use a compatible client such as psql for psql commands and inline COPY data. Drafts live in memory for the lifetime of their tabs. [Approved concept](../../docs/design/sql-workspace-v2/review.md)

## Open PostgreSQL from the native launcher

Set `PGHOST`, `PGUSER` and `PGDATABASE` in the native process environment, with `PGPORT` and `PGPASSWORD` as needed. Launch the executable with `--connect-env`. This launch path also accepts a PEM CA file through `PGSSLROOTCERT`. Saved profiles use the system trust store. With a separately managed tunnel, `PGHOSTADDR` can select its TCP address while `PGHOST` retains the certificate identity. Credential values stay outside the WebView. Set `DATASTRATUM_STATE_DIR` to use a separate private state directory for an isolated run.

For a disposable development session, start and seed the repository's local fixtures using the root README. Build the app with the optional loopback-fixture feature and run it under the fixture's restricted reader.

```sh
pnpm tauri build --ci --no-bundle --features fixtures -- --locked
python3 scripts/fixtures/manage.py exec --target development --role reader -- target/release/datastratum-desktop --fixture
```

Use `target/release/datastratum-desktop.exe` on Windows. To verify that the connected React explorer renders actual database metadata, use the same fixture build with the smoke runner.

```sh
python3 scripts/fixtures/manage.py exec --target development --role reader -- node apps/desktop/scripts/native-smoke.mjs target/release/datastratum-desktop --fixture
```

## Package and launch

Build the format for your host from the repository root.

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

The native workflow tests the package contents. It runs the binary extracted from the Debian package under Xvfb, mounts the macOS disk image and launches its app, and runs the installed Windows binary after a silent NSIS installation. Each job records its environment and uploads the tested package. These are development artifacts. Release signing, notarization and clean-machine certification belong to the release milestones.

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
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui
```

The smoke opens the app normally, creates a profile and enters the disposable reader’s password in the GTK protected control. It verifies Test, Save and Connect, opens the fixture table and runs the SQL workspace through its three execution scopes, formatting and Undo. The session-only run checks that the credential expires after restart. A separate desktop with a fresh GNOME keyring saves a device credential and reconnects after restart. PostgreSQL independently records the authenticated TLS sessions. [Focused Linux checks](../../infrastructure/linux-smoke/README.md) · [SQL workspace verification](../../docs/verification/sql-workspace.md)
