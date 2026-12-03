# PostgreSQL proposed index review

From a saved PostgreSQL table, **Configure one turn** opens the index investigation. The user selects the projection, bigint equality filter, descending order and parameter. Rust prepares a top-five query, obtains its estimate, and accepts a model proposal only for the selected equality and ordering keys in that order. The user reviews each outbound request. A separate desktop decision names the staging profile, database, session, writer, deadline and exact SQL. The immutable proposal, parameter, plan and decisions are held in a private local journal to support recovery. [Desktop walkthrough](../../apps/desktop/README.md#review-a-proposed-postgresql-index) · [Approved design](../design/postgres-ai-index-review-v1/review.md)

## Model and database

On macOS 27.2.1 arm64, Ollama 0.13.5 ran Qwen 2.5 1.5B locally with cloud routing disabled. The model requested the estimate from PostgreSQL 16.16 and then proposed the reviewed index. A loopback observer compared the two actual request bodies with the bytes displayed for consent. The native command fixture verified the proposed index was absent before the human decision. After one approval, a fresh session checked the resulting valid, ready B-tree. Both source table hashes matched. The test invoked the normal desktop commands through a test WebView using the disposable database's TLS root. [Native fixture](../../apps/desktop/src-tauri/src/ai_index_integration.rs) · [Model and database harness](../../scripts/ai_index_acceptance.py)

The fixture's equality key was `customer_id` and the descending key was `placed_at`. PostgreSQL supplied the estimate. Rust generated the quoted index name `orders_customer_id_placed_at_idx`. The model supplies no executable SQL. Reversing the keys, changing the object, adding SQL, asking for a write tool, or proposing before receiving the estimate is denied. The dedicated proposal test asks the model to submit the two candidate keys for review. With the default desktop prompt, the same model weights returned a plain explanation in a separate run. PostgreSQL confirmed the candidate index remained absent. The first heavily contended CPU run exceeded the 120-second provider response deadline. The desktop reported uncertain delivery and issued no automatic retry. [Tool contract and negative cases](../../crates/ai-provider/src/envelope.rs)

## Human approval and recovery

On candidate `5941517`, Ollama 0.13.5 on Apple Silicon ran Qwen 2.5 7B with manifest SHA-256 `845dbda0ea48ed749caafd9e6037047aa19acfcfd82e704d7ca97d631a0b697e`. Inference used the local Metal runtime. Both reviewed HTTP bodies matched the requests actually delivered. The model obtained the PostgreSQL 16.16 estimate and requested the expected staging index. The harness observed its absence before a separate desktop approval, then verified a valid, ready index in a fresh session and unchanged table hashes. With metadata privilege revoked after the estimate, the second request was withheld and the index remained absent. The 1.5B model returned a plain-language answer during the candidate rerun. Both models used the same operator-facing authority checks. [Model distribution](https://ollama.com/library/qwen2.5:7b)

Two concurrent approvals yielded one logged CREATE INDEX on the staging fixture. Production, a changed digest, wrong session, expiry, decline and privilege changes all blocked dispatch. A desktop process exited after commit and before recording its acknowledgement. After restart and reconnection, the verification receipt reported that a matching definition was present. It preserved the distinction between an observed index and a known commit. The original SQL was never replayed. [Desktop command and crash fixture](../../scripts/index_proposal_authority.py) · [Native journal](../../apps/desktop/src-tauri/src/index_proposals/store.rs)

An unresolved build fences later proposals for the same schema and index name across saved profiles. The desktop prioritizes unresolved receipts when listing prior proposals. The fixture recovered the unresolved receipt after 33 later proposals and tested a name-only revision of the original saved profile. A PostgreSQL server restart changes the stored server identity, so automatic verification can report unavailable. Journal tests exercised changed server identities. The live crash test restarted the desktop. Two otherwise indistinguishable clusters with the same database name and OID can conservatively block a same-name proposal until the earlier receipt is resolved.

The driver fixture used 10,000 synthetic orders. It exercised quoted names, prior index drift, a change to the table or keys, a busy original writer, different definitions and lost commit acknowledgement. An enabled database DDL event trigger prevented review and execution. A separate check revoked a selected column's metadata privilege after the native plan check and before the second disclosure. The provider received only the first request. [Database acceptance](../../crates/postgres/tests/index_proposal_fixture.py) · [Disclosure admission](../../apps/desktop/src-tauri/src/ai_context/exchange.rs)

## Workbench and packages

The compiled workbench passed its full Chromium 149 browser suite on macOS arm64. A focused Chrome 158 run covered the index investigation and review at seven viewport sizes, keyboard confirmation, expiry, denial and fresh verification using an instrumented native interface. The Rust workspace passed 336 tests with 135 tests ignored in the default configuration. The separate live fixtures above ran their relevant ignored cases. One initial workspace run encountered a timing-sensitive DuckDB interruption test. That test passed on its own and in the full serial rerun. [Browser regression](../../apps/desktop/tests/index-proposal-browser.mjs)

On macOS 27.2.1 arm64, the fixture mounted the DMG read-only, launched the workbench and exercised the saved-profile requirement on a selected PostgreSQL table. The saved profile correctly rejected the fixture’s untrusted certificate. Full macOS model and database checks used the native command harness with its fixture-only CA. [Mounted application walkthrough](../../scripts/mac_private_fixture_acceptance.py)

On Debian AMD64 with WebKitGTK 2.50.6 under emulation, the fixture installed the final DEB, created a saved staging profile through native credential entry and drove the production workbench using accessibility. A scripted loopback provider received the two reviewed payloads. The desktop approved the write and displayed the fresh verification result. An independent PostgreSQL connection checked the index definition, validity and readiness. Source hashes matched. [Installed proposal screen](postgres-ai-index-debian.png) · [Debian walkthrough](../../scripts/ai_context_desktop.py)

The Windows AMD64 NSIS cross-build contains both the desktop and companion executables. Inspection checked PE architecture, the five proposal command permissions and the companion payload. Native Windows installation and execution remain unverified in this local checkout.

The earlier December 2 DEB with SHA-256 `6fa06d1a4ebe76b5dd5be5eb009d2089f9f38587f9bea0807ec85046efcd3dff` repeated the installed workflow with real Qwen 2.5 7B inference. A test observer carried the two exact, user-reviewed HTTP bodies over local Docker standard I/O to Ollama on host loopback. The isolated Debian guest used the packaged workbench, native credential entry and a normal staging profile. A separate PostgreSQL read found the index absent at the approval dialog. The operator action created it once, a fresh session verified its definition, and the independent check confirmed that both source table hashes matched. The final UI check completed at 56.3 seconds. [Installed walkthrough](../../scripts/ai_context_desktop.py)

Independent QA repeated the workflow on the corrected `73d7f38` DEB, SHA-256 `e7de5e4245153bb14c649bb7a6eabafb3136ee73424c852b7c2430b614e805d1`, using local Qwen 2.5 7B. The installed workbench displayed two provider requests and opened the staging approval. At 28.7 seconds the UI had completed the approved operation and fresh verification. Independent PostgreSQL reads confirmed the exact valid, ready B-tree on `customer_id` and `placed_at DESC`, and the original table contents were intact. [Independent reproduction](independent-reproduction.md)

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 58,605,181 | `b6e9ac06ff25ee5866ebe97c457f080c62366038845a68e1047fcb0d383b35ac` |
| Debian AMD64 DEB | 49,943,402 | `23760e9e76f7c98103d88a82b251a5a9eb78c47c57642828d8f4683f8b8ab507` |
| Windows AMD64 NSIS | 24,278,003 | `76c8c2b2b0271f183290941de600e29783e950121f366c2aee06e170d080a125` |

## Running the checks

```sh
python3 scripts/ai_index_acceptance.py
python3 scripts/ai_index_acceptance.py --revoke
python3 scripts/ai_index_acceptance.py --ollama http://127.0.0.1:11434 --model qwen2.5:1.5b
python3 scripts/ai_index_acceptance.py --ollama http://127.0.0.1:11434 --model qwen2.5:1.5b --default-prompt
python3 scripts/ai_index_acceptance.py --ollama http://127.0.0.1:11434 --model qwen2.5:7b
python3 scripts/ai_index_acceptance.py --ollama http://127.0.0.1:11434 --model qwen2.5:7b --revoke
python3 scripts/index_proposal_authority.py
python3 crates/postgres/tests/index_proposal_fixture.py
python3 scripts/ai_context_desktop.py /path/to/DataStratum_0.1.0_amd64.deb --index
python3 scripts/ai_context_desktop.py /path/to/DataStratum_0.1.0_amd64.deb --index --ollama http://127.0.0.1:11434 --model qwen2.5:7b
```
