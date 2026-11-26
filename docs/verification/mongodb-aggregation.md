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

The packaged GUI runner opens a saved connection, compares the displayed results with the MongoDB profiler, and checks the local journal, original BSON and open cursor count.

```sh
python3 scripts/mongo_aggregation_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/mongo_aggregation_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```
