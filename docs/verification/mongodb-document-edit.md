# Guarded MongoDB document editing

The approved desktop workflow edits an existing top-level Int64 in a document with an ObjectId. Rust obtains the original value and BSON type from the retained document bytes. The review records the authenticated user, immutable connection revision and collection read’s native session ID. A write can act only on its issuing session and page. [Approved visual review](../design/mongodb-document-edit-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md#edit-a-mongodb-document)

## What MongoDB receives

Apply submits one conditional update with an exact ObjectId, original Int64 type and value, and a check for a single occurrence of that field. It uses simple collation, a single-field `$set`, acknowledged write concern and no upsert. The driver disables automatic write retries. An ordinary field name is required for the update. Dotted names, leading dollar signs, the document ID and unsupported BSON types remain inspectable. A failed permission lookup leaves the privilege unknown. An identified read-only grant disables the editor, and a server denial reports code 13.

The workbench retains the result for the issued review ID. Duplicate Apply requests return the same receipt. Acknowledged writes record one affected document, and a guard mismatch records zero. When acknowledgement is uncertain, a separate native client authenticates to the same target to observe the field. The observation has its own journal lease and leaves the original write outcome unknown. Across an explicit disconnect in the same app process, a saved profile can recover an uncertain receipt on its original revision. The journal persists opaque operation and session IDs, terminal state and affected counts.

## Native verification

MongoDB 7.0.48 and 8.0.20 each exercised two independently connected workbenches editing the same fixture document. The first review detected the competing value, then took a fresh capture. Two simultaneous Apply requests on the rebased review produced one server update. The original and proposed values were `9007199254740993` and `9007199254740995`. A one-shot native write-concern error returned code 64 after MongoDB stored the next value. Verification read that value from an independent session. The server profiler counted one update for that uncertain attempt, including after receipt lookup and verification.

An independent BSON comparison checked all six fixture documents. The native driver suite also introduced duplicate sibling keys, a NaN payload, deprecated Undefined and Symbol values, and Decimal128 bits after the original capture. Only the eight bytes of the selected Int64 changed. A duplicate selected field matched zero documents.

The driver suite passed on standalone servers and single-member replica sets for both 7.0.48 and 8.0.20. A genuinely dropped acknowledgement and a server write-concern error each produced an uncertain outcome. An independently authenticated read reported the current field, and the profiler counted exactly one update. On both replica-set versions, verification succeeded on the primary and refused the same direct endpoint after it stepped down to secondary. A read-only role produced native permission code 13.

Verification also distinguished a 7 KB string from a small embedded document with duplicate keys. The oversized string retained its BSON type and a display-limit indication. Both the duplicate-key document and an array containing it reported that verification could not display the field.

Two additional cases interrupted the local journal. Refusing the initial journal entry produced **Update not sent** and the server observed zero writes for that review. Refusing a terminal journal entry after an acknowledged update preserved the receipt and collection lease until the journal could accept the recorded outcome. Reopening the same saved profile then recovered the confirmed receipt. A different profile revision could retrieve neither the receipt nor the verification handle.

## Packaged desktop

On macOS 27.2.1 arm64, the app ran from the read-only mounted release DMG against MongoDB 8.0.20. The nine GUI checkpoints used a saved profile to stage and review the exact Int64, encounter a conflict, rebase, and preserve a concurrent sibling change. A write-concern error displayed code 64, independent verification observed the value, and revoking update permission returned code 13. Four edit receipts and three independent inspection or verification receipts matched the server profiler. All six raw BSON records matched the expected bytes and all cursors closed. The DMG was 15,596,953 bytes, SHA-256 `477be7ed76a76aa0b7fe18bcf1534c6492bf209a3a5dd4e4ef895af1fde54e87`. [Packaged macOS review](mongodb-document-edit-macos.png)

On Debian 12.14 amd64, the packaged app ran under WebKitGTK 2.50.6 with GNOME Keyring 42.1 against MongoDB 8.0.20. Eleven GUI checkpoints included a second desktop process changing the saved profile revision. Applying the stale review sent zero updates. A fresh session exercised conflict, acknowledged update, independent verification of code 64, and code 13 denial. Four edit receipts and three independent reads matched the server profiler and raw BSON. The fixture had zero open cursors at the end. The DEB was 18,216,926 bytes, SHA-256 `2283d7d836500206e81f9489532bdfe3153a7bae9edcfe8d42bebd6712d8e3fb`. [Packaged Debian review](mongodb-document-edit-linux.png)

The cross-built Windows x64 NSIS installer passed archive verification. Its embedded AMD64 PE32+ GUI executable matched the linked application after Tauri’s bundle marker and contained the same final frontend assets. The installer was 9,719,203 bytes, SHA-256 `1e0c1108279c9b4e6d80fda08afeaa728538a9bcfa52c4cf4f34781c53804d10`. Native Windows installation and desktop execution remain unverified.

The Rust workspace passed 138 tests. Clippy with warnings denied, formatting and generated contract checks passed. The full Chromium desktop suite passed on macOS arm64, including MongoDB and PostgreSQL workflows. The approved editor layout was also checked at five viewport sizes from 390 × 700 to 1440 × 900.

## Document grid and collection validators

The grid stages supported scalar BSON changes to several fields in one document, inserts documents and reviews deletion of up to 24 selected documents from a retained page. Updates and deletes compare captured document values and BSON types against the live document. MongoDB applies each selected document independently and the receipt reports its outcome. BSON size and structure limits can make a document unavailable for a guarded change. The original Int64 inspector editor remains available.

The database diagram opens a JSON Schema validator editor for a collection whose metadata is readable. Preview checks the proposed rule against existing documents in a bounded read. Apply compares the live validator and sends the native collection UUID with `collMod`. A concurrent validator change can still occur after the preflight comparison. Validation level and action come from the collection metadata and stay in effect when the rule changes.

On Debian 13 amd64, the disposable MongoDB 8.0.20 regression changed an exact Int64 and a string in a document with a compound identifier, refused a stale delete, inserted a document and deleted a numeric `_id` while retaining its string lookalike. It applied a JSON Schema validator, verified the resulting rule and refused reuse of its earlier baseline. Chromium 156.0.8078.79 exercised F2, Tab, Enter, typed staging, explicit Apply and multi-document delete review against simulated desktop IPC. The grid and validator checks used the native driver over loopback and the production browser bundle. [Live grid regression](../../crates/mongodb/tests/grid.rs)

## Reproduce

Use Docker, OpenSSL and the pinned Rust toolchain with the disposable local fixtures. These commands exercise both the native adapter and the actual Tauri IPC handlers.

```sh
python3 scripts/check-mongo-edit-native.py --server 7.0
python3 scripts/check-mongo-edit-native.py --server 8.0
python3 scripts/check-mongo-edit-native.py --server 7.0 --replica-set
python3 scripts/check-mongo-edit-native.py --server 8.0 --replica-set
python3 scripts/check-mongo-edit-desktop.py --server 7.0
python3 scripts/check-mongo-edit-desktop.py --server 8.0
```

Run the desktop GUI proof against a locally built release package.

```sh
python3 scripts/mongo_edit_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/mongo_edit_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
