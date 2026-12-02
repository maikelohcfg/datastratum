# Portable workspace opening and local trust

A workspace can supply a PostgreSQL connection reference and a saved SQL file. Opening its folder reads the manifest and listed files. Trust applies to that folder's native identity and the combined fingerprint of the reviewed bytes. The private profile mapping records the saved profile ID and revision. Connecting and opening the query each require a separate action. [Approved design](../design/portable-workspace-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md#open-a-portable-workspace)

## Verified behaviors

| Action | Evidence |
| --- | --- |
| Inspect the Ecommerce example | The Rust reader, desktop command harness and compiled frontend agreed on the three files and their SHA-256 fingerprint `b914c8754f6cf6f234268e9dad03d84ff20f442c3a965e05ac35be526a652178`. |
| Trust and map a saved profile | Inspection, trust and mapping kept the catalog disconnected. A wrong profile revision failed. A second explicit Connect reused the matching session. |
| Hand off the SQL | The native service allocated a new editor in the mapped session. Its execution entry point refused access during handoff. A mismatched visible SQL digest retired the provisional editor. A test using a different PostgreSQL server-start identity refused the fresh session before allocating the editor. The successful tab contained the original query and had no executed batch. |
| Edit the shared query during handoff | Changing `LIMIT 12` to `LIMIT 24` retired the pending handoff and invalidated trust. Its new fingerprint was `1cf4ec3ceac716b96e74b1ea88987656d2920fd00d270df3467025809b5889cd`. |
| Change the saved profile | Changing the profile revision made the old mapping stale. Forgetting trust retained the shared file bytes. |
| Reopen, copy, or share the device | The native trust store retained its decision on restart. A separate copy of the folder required its own decision. A second desktop instance could inspect shared files while the first owned the private trust store. |

The native command fixture ran on macOS 27.2.1 arm64 against a disposable PostgreSQL 16.16 TLS server. It invoked the desktop's trust, mapping, connection and editor commands through Tauri and verified the actual editor session state. The browser fixture used the compiled React frontend with a test bridge and real Monaco at seven widths. It exercised the exact visible SQL, additional pages of saved profiles, changed contents, stale mappings, an inaccessible trust store and an unsupported version. With a UTF-8 byte-order mark, supplementary Unicode and three line-ending styles in one file, the editor preserved the reviewed text, sent the selected SQL only on Run and restored the source on format undo. [Native walkthrough](../../apps/desktop/src-tauri/src/portable_integration.rs) · [Private storage tests](../../apps/desktop/src-tauri/src/portable_workspace/tests.rs) · [Browser walkthrough](../../apps/desktop/tests/portable-workspace-browser.mjs)

## Installed desktop

On macOS 27.2.1 arm64 the release DMG opened the example through the AppKit folder chooser, recorded consent and reloaded the decision after the application quit and relaunched. Forgetting trust returned the folder to inspection. The harness compared every shared file with its original bytes after the desktop closed. The tested DMG SHA-256 was `13043f8ac0db38838e8823804856cf5fdc291f0af56282e34f19d5b4e3db87ff`. [Installed workbench](portable-workspace-macos.png) · [AppKit walkthrough](../../scripts/macos_portable_workspace.py)

The Debian amd64 package ran under an unprivileged Debian 12 account with WebKitGTK 2.50.6 and PostgreSQL 16.16. The test used the native GTK chooser, reviewed the fingerprint, granted trust and mapped the profile. PostgreSQL showed zero reader sessions until **Connect saved profile**. The new editor contained the exact reviewed SQL, the server log showed it was never submitted, and a changed query required renewed trust. The package was 51,024,884 bytes with SHA-256 `21bd563fa1251cc2ec3f9def7d9129f3e33d5a19deb358b4617224688af41c91`. This Debian build predates the final dedicated-session identity and mixed-line-ending changes. Those changes passed the live native and compiled renderer checks above and are present in the final macOS and Windows packages. [Installed workspace](portable-workspace-debian.png) · [GTK and database walkthrough](../../scripts/portable_workspace_desktop.py)

The final Windows x64 cross-build produced a 25,071,693-byte NSIS installer with SHA-256 `4821f1265498ab14d7700a3f03210fe48bda4a926bb547328d120ec9a469a96b`. Extraction verified the AMD64 desktop and companion and the ten embedded desktop permissions for workspace operations. Native Windows execution remains unverified.

## Shared file format

Version 1 admits a manifest, up to 32 connection definitions and up to 64 saved SQL files. Each YAML file can occupy up to 64 KiB, a SQL file up to 512 KiB and all listed files together up to 2 MiB. The reader validates UTF-8 and reads from open directory and file handles. It rechecks the selected folder and each listed file before publishing the inspection. Device-local profile IDs and endpoints stay in private state. [Reader](../../crates/workspace/src/lib.rs) · [Directory traversal](../../crates/workspace/src/disk.rs) · [Versioned example](../design/portable-workspace-v1/example/ecommerce-database/datastratum.yaml)

```sh
cargo test --locked --offline -p datastratum-workspace
python3 scripts/portable_workspace_acceptance.py
```
