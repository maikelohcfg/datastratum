# MongoDB read-only aggregation

The collection toolbar opens the approved aggregation workspace. The native compiler supplies both the pipeline preview and the stages for execution. Opening the tab and changing a stage are local operations. Explicit **Run pipeline** starts a read with the saved target's authenticated role and verified TLS configuration. [Design review](../design/mongodb-aggregation-v1/review.md) · [Desktop guide](../../apps/desktop/README.md#run-a-mongodb-aggregation)

## Results on the fixture

The synthetic `activity` collection contains six documents and has a case-insensitive default collation. Counting all matching documents returned one BSON Int64 count of 6. Grouping by `tag` with explicit simple collation gave the following result.

| BSON group key | Key type | Int64 count |
| --- | --- | ---: |
| `null` | Null | 4 |
| `"ABC"` | String | 1 |
| `"abc"` | String | 1 |

Four documents lack `tag`. MongoDB places missing fields and explicit BSON null in the same group. The optional typed match on `numeric` for Int64 7 returned just `"ABC"`. Sorting by ascending count with a limit of one also returned `"ABC"` because the group key breaks the tie. The result limit applies after grouping and sorting. Each read retains at most 100 groups and one MiB of encoded rows, with a 256 KiB raw BSON limit per document. A stopped read keeps every complete group up to that boundary.

## Native verification

The adapter ran on macOS arm64 against authenticated MongoDB 7.0.48 and 8.0.20, each as a standalone server and as a single-member replica set. The desktop IPC handlers ran on both standalone versions. Tests exercised all four stages, exact BSON values, partial pages, empty input and native permission code 13. The server received only the allowed stages and used simple collation, a 20-second server time limit and disabled disk spill.

All four server configurations delayed the native catalog read for 15 seconds. Cancel returned within the seven-second test deadline and the profiler counted zero additional pipelines. After dispatch, the server confirmed interruption on the run's own logical session with code 11601. A denied cancellation followed by normal completion produced a completed result. When an administrator independently stopped the read after the user's cancellation was denied, the result reported the original server error. The source collection could still be read in each case. A private aggregation cursor loss retains code 43 and leaves the source session available.

Each explicit aggregation received a unique activity operation and session on its connection revision. The desktop handlers rejected a second window, an unrelated session and an undiscovered collection. A duplicate run ID did not dispatch a second aggregation. A cancellation arriving before admission produced a cancelled receipt. A late cancellation preserved a completed receipt.

A fixture blocked admission in the local journal while another desktop changed the saved profile revision. The waiting request returned a stale-session error and the old profile closed. Another fixture refused a terminal journal event after MongoDB completed its read. The workbench held the observed outcome, refused further runs while the journal was unavailable, and recorded the completed event during disconnect once the journal recovered.

## Packaged desktop

The macOS 27.2.1 arm64 app ran from a read-only DMG, and the Debian 12.14 amd64 app ran from the extracted DEB under WebKitGTK. Both used the desktop environment launcher over verified TLS against MongoDB 8.0.20. Five explicit pipelines returned 1, 3, 1, 1 and 0 groups. The server profiler confirmed their order, exact typed stages and simple collation. Editing the draft sent zero additional pipelines. Another run paused after planning, responded to the package's Cancel action with a confirmed server interruption, and recorded a cancelled receipt. Revoking the read privilege returned native code 13. Each package recorded seven distinct operations and seven distinct session leases. All six source documents retained their original BSON bytes and the server cursor count returned to baseline. [macOS screenshot](mongodb-aggregation-macos.png) · [Debian screenshot](mongodb-aggregation-linux.png)

| Local package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 15,726,847 | `561f152f0d3dff32a733753bc4fb2aa3bea129be61a03b8104b096879c14700e` |
| Debian amd64 DEB | 18,306,210 | `be713427df0bc9fbce5d9a4a92625ff1d454887dac31ba3b792a0c1fb84a8d4d` |
| Windows x64 NSIS | 9,825,886 | `89ebfedcb04a6a8bc1f4000ea1471f445b0e65a35450349ef30d8fa9ca108629` |

The Windows installer passed archive verification. Its embedded AMD64 PE32+ GUI executable matched the linked application with Tauri's NSIS marker and contained the final workbench assets. Native Windows installation and execution remain unverified.

The Rust workspace passed 143 tests, strict Clippy, formatting and generated contract verification. The full desktop browser suite passed on macOS arm64 with Chromium 149. The aggregation workspace was exercised at five viewport sizes. On the Debian package identified above, the changed-draft notice was visible in the screenshot but had an empty accessible name in AT-SPI. The renderer now assigns the full notice text to the live status.

The subsequent macOS build with the Redis/Valkey key browser repeated all seven aggregation cases over verified TLS. The server again recorded the five typed results, cancellation code 11601 and permission code 13. [Combined package fingerprint](redis-valkey-keys.md#packaged-desktop)

The combined Debian package ran all seven cases from a saved MongoDB profile. The fixture imported a private CA through the native file picker, exercised an incorrect CA and incorrect password, saved the valid credential to an isolated Secret Service keyring, restarted the app, and connected from Explorer. WebKitGTK exposed the changed-draft notice with its full accessible text. The profiler, journal, original six BSON documents and cursor count passed the same checks. [Combined Debian package fingerprint](redis-valkey-keys.md#packaged-desktop)

## Reproduce

Run the native fixture suites from the repository root with Docker and the pinned toolchain. The browse runner also exercises the Tauri aggregation handlers.

```sh
cargo build --locked --offline -p datastratum-cli --features fixtures
python3 scripts/check-mongo-browse.py --server 7.0 --desktop-ipc
python3 scripts/check-mongo-browse.py --server 8.0 --desktop-ipc
python3 scripts/check-mongo-aggregation-native.py --server 7.0
python3 scripts/check-mongo-aggregation-native.py --server 8.0
python3 scripts/check-mongo-aggregation-native.py --server 7.0 --replica-set
python3 scripts/check-mongo-aggregation-native.py --server 8.0 --replica-set
```

The packaged GUI runner connects over verified TLS, compares the displayed results with the MongoDB profiler, and checks the local journal, original BSON and open cursor count.

```sh
python3 scripts/mongo_aggregation_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/mongo_aggregation_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
python3 scripts/mongo_aggregation_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --saved-profile
```
