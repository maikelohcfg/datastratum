# Redis and Valkey key browser

The desktop opens standalone Redis and Valkey endpoints in logical database 0 using the explicit native launcher. The configured user authenticates over verified TLS. The workbench displays the observed engine version when the role can read `INFO server`. When `INFO` is denied, the engine label identifies the configured family. [Desktop instructions](../../apps/desktop/README.md#browse-redis-and-valkey-keys) · [Approved key browser](../design/redis-key-browser-v1/review.md)

## What one scan and inspection do

The first scan starts at cursor zero. Each additional action sends one `SCAN` with a count hint of 50. The host retains the opaque continuation and one page. It preserves key bytes, repeated entries and the order of the server reply. A zero cursor completes a scan. An empty batch with a nonzero cursor can be continued.

The page retains up to 256 complete keys, at most 4 KiB per key and 128 KiB of combined key bytes. The driver checks frame lengths before allocating. Inspection uses the native bytes for the selected entry in the retained page. The renderer supplies its page token and row index. `TYPE`, `PTTL` and the optional `GETRANGE` observe the key separately. A same-type replacement can occur between observations. The string read requests bytes 0 through 4096 and uses the extra byte to detect truncation. The view reports only the number of retained bytes.

## Native command verification

The native RESP2 driver ran over verified TLS against Redis 7.4.12 and 8.2.11 and Valkey 8.1.3 and 9.2.1. The harness captured each upstream scan reply and compared its exact ordered prefix with the driver output. It also tested large frames, native errors and authentication. With `INFO server` permission, a second socket must report the same server run ID. Routing that socket to a different server of the same engine and version ended the session. Explicitly reopening made the new server's fixture data available.

When `INFO server` is denied, the driver keeps scans and inspections on a single authenticated socket. After a size limit, it can discard up to 256 additional entries and 128 KiB of key payload to reach the next reply boundary. If that exceeds the cleanup budget, the session ends and the desktop clears the page. This keeps a partial response from being interpreted as the next key's metadata.

The desktop Tauri handlers ran against all four versions on loopback-only TLS fixtures. The 17-byte key ending in `00 FF` returned the exact eight bytes `00 FF 41 0D 0A 80 00 7F`, a native type of `string`, and a persistent TTL. The fixture also contained a key in database 1. The database 0 scan never returned it.

A second WebView could not invoke the commands. Replaying a first-page or next-page request returned the same receipt and produced a single scan activity record. An expired page token and an out-of-range index could not inspect a key. After an explicit reconnect, the old session could not scan or inspect. The new session retained the connection identity, received a fresh lease, and waited for an explicit **Start scan**.

When the fixture refused the terminal journal event for a completed scan, the workbench retained the page it had already read. Replaying the request after the journal recovered returned that page, and the number of scan operations stayed constant. During shutdown, a second failure kept the lease available for a final recording attempt. Reopening the session was rejected after shutdown began. The second close settled the observed result after the journal recovered. Activity records contain opaque identifiers and outcomes. The checks examined the journal for key bytes, endpoint, ACL username and credential setting names.

The complete desktop browser suite passed on macOS arm64 with Chromium 149.0.7827.55. The key browser ran at seven viewport sizes, including keyboard navigation, compact inspector navigation, invalid UTF-8, partial command permissions, changes between reads and explicit reconnection.

## Reproduce

```sh
python3 scripts/check-key-browser-observations.py
python3 scripts/check-key-browser-native.py --engine redis
python3 scripts/check-key-browser-native.py --engine valkey
python3 scripts/check-key-browser-desktop.py redis
python3 scripts/check-key-browser-desktop.py valkey
```

The native and desktop fixture runners accept `--image` to select another pinned version. The additional images exercised were `redis:8.2@sha256:b0b01167ff47bc3868e56a967895a26be4230891a1f42a78ab61cdd227accc8d` and `valkey/valkey:9-alpine@sha256:3ad5a213cb1bc2fd4a113c89b6248a88655a6bf1dda69519d04e03cd3e3d2742`.
