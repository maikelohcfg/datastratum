# PostgreSQL AI context and disclosure

The desktop opens the assistant from a selected base table in a saved PostgreSQL connection. A turn has one recipient, one selected table and up to three columns. Its two native consent IDs authorize separate HTTP bodies. The role, connection, saved-profile revision, table identity and selected catalog definitions are checked again before disclosure. The tool operates in a dedicated PostgreSQL read-only transaction under `ds_ai_meta`. [Approved design](../design/postgres-ai-context-v1/review.md) · [Native commands](../../apps/desktop/src-tauri/src/ai_context.rs) · [PostgreSQL tool](../../crates/postgres/src/ai_context.rs)

The first review includes the prompt, selected identifiers, model, tool schema and request options. The second includes the prior conversation, the accepted tool call and the selected metadata. Stopping before dispatch withholds the request. Losing a response after dispatch leaves delivery unconfirmed. The activity database stores turn and connection IDs, the profile revision, time, action codes, a local/remote flag and a SHA-256 digest of the recipient endpoint and model. Reviewed JSON, catalog results, provider responses and bearer tokens stay out of the journal. [Provider adapter](../../crates/ai-provider/src/transport.rs) · [Disclosures](../../crates/ai-provider/src/envelope.rs) · [Audit schema](../../crates/activity/src/ai.rs)

Local-only mode connects directly to a literal loopback address and checks the daemon’s model metadata for local inference and tool support. It trusts the selected local daemon to report its routing accurately.

## Local model and PostgreSQL

On macOS arm64 the saved-profile Tauri command test reached PostgreSQL 16.16 over verified TLS. PostgreSQL permitted the dedicated metadata role to describe three `public.orders` columns. That role had zero row-reading privileges. A second schema contained a different `orders` table with one UUID column. Opening it returned only its own definition.

A disposable Ollama 0.13.5 instance ran `qwen2.5:1.5b` with cloud routing disabled. The model requested `describe_object` for `id`, `customer_id` and `placed_at`. The desktop waited for local tool permission, then presented the resulting metadata for separate disclosure. An independent in-memory HTTP observer compared both approved bodies byte for byte with what the model received. They measured **1,197 and 1,258 UTF-8 bytes**. The source table hashes remained unchanged, and the credential, source row sentinel, private comment and prompt text were absent from durable desktop state. A separate provider test checked that the model’s answer mentioned both `bigint` and `timestamp`. The test covered one synthetic question. [Desktop IPC case](../../apps/desktop/src-tauri/src/ai_context_integration.rs) · [Independent recorder and checks](../../scripts/ai_context_acceptance.py) · [Real provider test](../../crates/ai-provider/tests/live_ollama.rs)

A scripted endpoint exercised consent replay, a concurrent duplicate send, an unauthorized row tool, skipping the metadata read, keeping its result local and a lost response. Revoking a column grant before opening the pending status cleared its metadata and body. Stopping an already-dispatched request left the same PostgreSQL Explorer backend and its last-query timestamp intact. The workbench then listed objects through that saved session. A separate real inference run reached the provider timeout when the local model queue was busy and reported delivery unconfirmed. The successful inference check used an idle queue. [PostgreSQL command and cancellation test](../../apps/desktop/src-tauri/src/ai_context_integration.rs)

## Desktop packages

Local build revision `4687a69` has tree `fab62cfcb8d02918beae53c980b9231daf5760b4`. The full workbench suite ran in Chromium 149.0.7827.55 on macOS arm64. The focused AI regression also ran in Chrome 158.0.8127.107 at seven viewport sizes. It covered local and remote selection, keyboard operation, Unicode request bytes, lost-response recovery and cancellation. [Browser cases](../../apps/desktop/tests/ai-context-browser.mjs)

The Rust workspace passed 323 tests with 134 opt-in cases skipped. The saved-profile PostgreSQL and real-model cases ran separately. A parallel run reported a busy lock in an existing private-fixture key test. That test passed in isolation and the full suite passed with serial test execution. Strict workspace and fixture-feature Clippy, rustfmt and generated-contract checks passed.

| Local package | Bytes | SHA-256 |
| --- | ---: | --- |
| Debian 12 amd64 | 47,884,522 | `f58c8fde217c5c97aa0fea77f177422af024ef9594754c0166c1e654704880c7` |
| macOS arm64 DMG | 56,796,265 | `6b0a987ed03848030f830355029307bd40f7f0e1c50928e4f6b1a3e7a5036c94` |
| Windows x64 NSIS | 22,924,292 | `addbeb9f4ce0abb3c5fcd034716e0c71468d17966adb01734212c9402a420d04` |

The installed Debian amd64 app ran under emulation with WebKitGTK 2.50.6, PostgreSQL 16.16 and two scripted recipients. In three turns the UI withheld a metadata result, sent a local follow-up, and explicitly enabled an HTTPS team recipient. The team endpoint received zero connections before the user approved the first send. It required its native test bearer on both requests. The five received chat bodies exactly matched the five reviews that authorized them. The credential was absent from all five bodies, and both source table hashes stayed unchanged. [Installed disclosure screen](postgres-ai-context-debian.png) · [GTK walkthrough](../../infrastructure/linux-smoke/ai-context-ui.py)

The mounted macOS desktop rejected the disposable server's private CA for a saved profile. The separately CA-scoped environment launcher connected to the same fixture and correctly disabled **Configure one turn** on its selected table. The full macOS disclosure exchange used the native command harness above. [Mounted macOS entry](postgres-ai-context-macos.png) · [Walkthrough](../../scripts/mac_private_fixture_acceptance.py)

The Windows cross-build produced an AMD64 GUI executable. Inspection checked its seven AI command permissions and all 85 embedded frontend assets. Native Windows installation and execution remain unverified in this local checkout.

## Reproducing the checks

Run the native test against disposable PostgreSQL and the scripted loopback endpoint, then repeat with a local Ollama model that supports tools. The native path uses the real desktop commands and a test WebView with a fixture-only TLS root. The in-memory loopback observer compares bytes received with each native review. Only synthetic fixture identifiers are sent.

```sh
python3 scripts/ai_context_acceptance.py
python3 scripts/ai_context_acceptance.py --ollama http://127.0.0.1:11434 --model qwen2.5:1.5b
python3 scripts/mac_private_fixture_acceptance.py /path/to/DataStratum_0.1.0_aarch64.dmg --ai-context
python3 scripts/ai_context_desktop.py /path/to/DataStratum_0.1.0_amd64.deb
```
