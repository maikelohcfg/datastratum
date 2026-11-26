# Redis and Valkey string editing

The desktop stages a native capture of an existing string, compares the full original and replacement bytes and sends a guarded write only on Apply. The original and replacement each fit within 4,096 bytes. The exact key, original and replacement stay in process memory for the current app run. A process restart retains the private activity record without restoring those bytes. The private activity journal records the opaque review, connection, revision, lease and terminal result. [Desktop guide](../../apps/desktop/README.md#edit-a-redis-or-valkey-string) · [Approved visual design](../design/redis-string-edit-v1/review.md)

## Guard and recovery

The original inspection socket issues WATCH, checks TYPE and bounded GETRANGE, and queues SET with XX and KEEPTTL inside MULTI. The saved revision is rechecked before EXEC. An unchanged key keeps its current expiry, including persistence. SET requires an existing key. A different native type, different original bytes, an oversized original or a watched-key change terminates the reviewed attempt. An uncertain or unread EXEC reply retires the socket.

Review IDs are one-shot. Concurrent Apply requests return the same native receipt. Dropping the WebView caller lets the native worker finish settling the operation. A successful replacement records one affected key. A confirmed conflict records zero. An unconfirmed EXEC records an unknown outcome. A fresh verification has a separate operation and session lease. Its bounded read-only transaction observes type and bytes together, including the distinction between a missing key and an empty string. The same socket then checks PTTL separately. When the original session observed a server run ID, the fresh connection must match it before reading the key. A configured-only endpoint can return an observation with its identity limitation shown explicitly. While an attempt lacks a complete independent observation, native staging for that exact key and profile revision is blocked. Other keys remain usable. A new edit of the original key needs a fresh eligible capture after verification. It receives a new review ID, and the earlier receipt stays unknown.

The initial browser can read keys using accounts without transaction privileges. An independent TYPE followed by an empty GETRANGE can mean that the key disappeared between the two reads. Before the desktop issues an editable capture for this case, it corroborates that the empty string exists using an atomic read. A rejected transaction leaves the ordinary preview available.

## Live driver and desktop commands

The native runner passed 136 cases, 34 on each of Redis 7.4.12, Redis 8.2.11, Valkey 8.1.3 and Valkey 9.2.1. The fixtures independently checked the stored bytes and absolute expiry on the selected database. They covered a persistent key, an expiring key, oversized originals, explicit empty replacements, competing writes and expiry changes, ACL changes during the transaction and cleanup after cancellation. A user denied PTTL could inspect an empty string, replace it and verify its bytes. A TLS relay withheld the reply to an EXEC that the server had applied, and separately dropped an EXEC before forwarding. Both produced an unknown receipt. Fresh reads could distinguish current bytes, absence and a change of server identity. The original write receipt stayed unknown in both cases.

The Tauri command suite exercised a saved database 1 profile on the same four versions. Each version ran five fixture cases. Concurrent clicks produced one replacement. A TLS relay observed a successful server-side EXEC and withheld its acknowledgement, after which a separate verification lease observed the proposed bytes without sending another SET. A database 0 key with the same exact name and an unrelated database 1 key retained their values. A separate registry changed the saved revision after the server queued SET and before the host received that reply. The host sent DISCARD and zero EXEC commands. The original bytes and absolute expiry remained intact. The main window had command access. A different session or saved revision could not apply the original staged review.

A rejected local journal admission returned a known rejection without database dispatch. Delivering Apply again for that review returned the same rejection. When SQLite temporarily refused to record an acknowledged terminal result, the native receipt retained the server's answer and later settled a single journal entry. A race that removed a key between the initial TYPE and GETRANGE could not create an editable empty string. A genuinely empty string received a capture, including a case with PTTL denied. Denying MULTI preserved the ordinary preview.

## Reproduce

Run the following from the repository root with the pinned toolchains and local Docker fixtures.

```sh
python3 scripts/check-key-string-edit-native.py
python3 scripts/check-key-edit-desktop.py redis
python3 scripts/check-key-edit-desktop.py valkey
pnpm desktop:build
pnpm desktop:test
```
