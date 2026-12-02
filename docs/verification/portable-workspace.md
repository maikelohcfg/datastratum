# Portable workspace opening and local trust

A workspace can supply a PostgreSQL connection reference and a saved SQL file. Opening its folder reads the manifest and listed files. Trust applies to that folder's native identity and the combined fingerprint of the reviewed bytes. The private profile mapping records the saved profile ID and revision. Connecting and opening the query each require a separate action. [Approved design](../design/portable-workspace-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md#open-a-portable-workspace)

## Verified behaviors

| Action | Evidence |
| --- | --- |
| Inspect the Ecommerce example | The Rust reader, desktop command harness and compiled frontend agreed on the three files and their SHA-256 fingerprint `b914c8754f6cf6f234268e9dad03d84ff20f442c3a965e05ac35be526a652178`. |
| Trust and map a saved profile | Inspection, trust and mapping kept the catalog disconnected. A wrong profile revision failed. A second explicit Connect reused the matching session. |
| Hand off the SQL | The native service allocated a new editor in the mapped session. Its execution entry point refused access during handoff. A mismatched visible SQL digest retired the provisional editor. The successful tab contained the original query and had no executed batch. |
| Edit the shared query during handoff | Changing `LIMIT 12` to `LIMIT 24` retired the pending handoff and invalidated trust. Its new fingerprint was `1cf4ec3ceac716b96e74b1ea88987656d2920fd00d270df3467025809b5889cd`. |
| Change the saved profile | Changing the profile revision made the old mapping stale. Forgetting trust retained the shared file bytes. |
| Reopen, copy, or share the device | The native trust store retained its decision on restart. A separate copy of the folder required its own decision. A second desktop instance could inspect shared files while the first owned the private trust store. |

The native command fixture ran on macOS 27.2.1 arm64 against a disposable PostgreSQL 16.16 TLS server. It invoked the desktop's trust, mapping, connection and editor commands through Tauri and verified the actual editor session state. The browser fixture used the compiled React frontend with a test bridge and real Monaco at seven widths. It exercised the exact visible SQL, additional pages of saved profiles, changed contents, stale mappings, an inaccessible trust store and an unsupported version. [Native walkthrough](../../apps/desktop/src-tauri/src/portable_integration.rs) · [Private storage tests](../../apps/desktop/src-tauri/src/portable_workspace/tests.rs) · [Browser walkthrough](../../apps/desktop/tests/portable-workspace-browser.mjs)

## Installed desktop

On macOS 27.2.1 arm64 the release DMG opened the example through the AppKit folder chooser, recorded consent and reloaded the decision after the application quit and relaunched. Forgetting trust returned the folder to inspection. The harness compared every shared file with its original bytes after the desktop closed. The tested DMG SHA-256 was `97fa08393ddbba83d8a6fed7abcaa097547a351ae1190923219780e34b0db3bd`. [Installed workbench](portable-workspace-macos.png) · [AppKit walkthrough](../../scripts/macos_portable_workspace.py)

## Shared file format

Version 1 admits a manifest, up to 32 connection definitions and up to 64 saved SQL files. Each YAML file can occupy up to 64 KiB, a SQL file up to 512 KiB and all listed files together up to 2 MiB. The reader validates UTF-8 and reads from open directory and file handles. It rechecks the selected folder and each listed file before publishing the inspection. Device-local profile IDs and endpoints stay in private state. [Reader](../../crates/workspace/src/lib.rs) · [Directory traversal](../../crates/workspace/src/disk.rs) · [Versioned example](../design/portable-workspace-v1/example/ecommerce-database/datastratum.yaml)

```sh
cargo test --locked --offline -p datastratum-workspace
python3 scripts/portable_workspace_acceptance.py
```
