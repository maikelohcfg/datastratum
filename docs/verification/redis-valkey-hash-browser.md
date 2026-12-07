# Redis and Valkey hash field browser

From the key inspector, **Browse fields** opens a tab pinned to the exact binary hash key. Each page issues one `HSCAN key cursor COUNT 50 NOVALUES`. Choosing an occurrence or pressing **Read again** issues one `HGET`. Returned names retain server order, including empty and repeated names. An empty batch can still have a continuation. A zero-length bulk value and a nil reply have distinct representations. [Desktop guide](../../apps/desktop/README.md#browse-redis-or-valkey-hash-fields) · [Approved design](../design/redis-hash-browser-v1/review.md)

## Native protocol and desktop command checks

The portable driver passed 22 live cases per server on Redis 7.4.12, Redis 8.2.11, Valkey 8.1.3 and Valkey 9.2.1. The tests exercised actual field-only scans and selected reads on database 3. They checked binary keys and fields, values at 4,096 and 4,097 bytes, ACL denials, changes between reads, and the 256-entry, 128 KiB aggregate and 4 KiB single-name bounds. A second server at the same fixture endpoint received zero field commands after identity comparison failed. Four protocol tests exercised repeated names, an empty nonterminal batch, rejected NOVALUES requests and bounded handling of incomplete replies. An oversized bulk header declaring 18,446,744,073,709,551,615 bytes produced its exact length without waiting for the body.

The Tauri tests opened a saved database 1 profile twice on each of the four versions, once with a reported server identity and once with INFO denied. An independent server observer checked each field command and its logical database. Replaying a page request reused its receipt. Moving to a different key in Keys preserved the pinned hash. A foreign window, stale field occurrence, previous session and changed profile revision could not dispatch reads. After an explicit reopen the new session accepted the original binary key, issued a new handle, and waited for a new field scan.

If a selected value exceeds the preview budget, the reader closes its value socket. A server-reported identity permits independent verified sockets and keeps the prior scan usable. An account denied INFO shares its original authenticated socket and must explicitly reopen after an unread oversized reply. The activity journal records the operation, source lease and outcome. Field names and values remain outside its payload.

## Desktop acceptance

On macOS 27.2.1 arm64, the app ran directly from the read-only disk image against Redis 7.4.12 and Valkey 8.1.3. An independent fixture observer confirmed each explicit field read and the absence of field reads when opening the list. The UI displayed exact binary data and Base64, a successful empty value, nil after a deletion, and a 4,097-byte declared length. The Redis account could select another field immediately. The Valkey account denied INFO. Reopening its session issued zero field commands until the user started the new scan. The hash retained its absolute expiry. [Redis on macOS](hash-browser-redis-macos.png) · [Valkey on macOS](hash-browser-valkey-macos.png)

On Debian 12.14 amd64, the packaged app used WebKitGTK 2.50.6 and GNOME Keyring 42.1. The operator saved a database 1 profile, moved the original CA file, restarted, then opened the profile again. Redis 7.4.12 and Valkey 8.1.3 each returned 150 names in three batches. A compact hash returned 257 names in one reply and the UI retained the first 256. Both accounts independently received HGET and HSCAN permission denials, and a competing change to the key type produced WRONGTYPE. Each run issued nine explicitly requested HGETs. The observer confirmed no HGET on opening a tab or moving focus. Redis issued seven field scans. Valkey issued eight, including a new scan after an oversized value closed its shared socket. The exact expiry and the independent database 0 and database 1 sentinel keys remained intact. [Binary value on Debian](hash-browser-redis-linux.png) · [Oversized value on Debian](hash-browser-valkey-linux.png)

The production renderer passed the full desktop browser suite in Chromium 149 and the focused hash-browser suite in Chrome 158 across seven viewport sizes. These checks included delayed replies, keyboard-only navigation, switching tabs with a pending string edit and a declared length beyond JavaScript’s safe integer range. The Rust workspace passed 159 tests. Strict Clippy, Rust formatting and generated TypeScript contracts passed. The existing native key-browser suites passed on Redis and Valkey after the scan parser change. Desktop command checks for guarded string editing and key browsing also passed.

The local Windows x64 installer passed NSIS archive integrity and executable checks. The extracted AMD64 PE32+ GUI binary matched the linked application with the Tauri installer marker and contained the names of all 24 current production assets. Native Windows installation and WebView2 interaction remain unverified.

| Local package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 16,189,879 | `3d8f7cdf28dbc13587a2f3770fdd1391425c67dd248687c873e48c7ad18779ce` |
| Debian amd64 DEB | 18,900,826 | `57bd4588342f1b9008a747a1de69f7c15f4f3b4afe05a0d3aea66b8deb1828c9` |
| Windows x64 NSIS | 10,080,970 | `aacd00cbcc232776ba5eeabf6682531a266fba9cab9654b6fa827dc61e235b23` |

## Reviewed field changes

The hash grid supports native `HSCAN MATCH`, exact binary field lookup and reviewed inserts, edits and deletions of bounded field values. Writes address the pinned hash and compare the captured values and parent expiry in a watched transaction. Deleting the last field also removes the hash and its expiry. Where the server supports field-level expiry, the grid withholds value replacements for fields with their own expiration because `HSET` clears that expiry.

On Debian 13 amd64, Redis 7.4.12 and Valkey 8.1.3 each passed binary field replacement and deletion while preserving the parent expiry and a separate field. On Redis 7.4.12 an independently assigned field expiry blocked a previously staged replacement and a new replacement review, and the original bytes remained present. The Chromium 156.0.8078.79 browser checks also passed the existing hash field workflow. [Live grid regression](../../crates/keyvalue/tests/grid.rs)

## Reproduce

Run with the repository toolchains and local disposable fixtures.

```sh
python3 scripts/check-key-hash-native.py
python3 scripts/check-key-hash-desktop.py redis
python3 scripts/check-key-hash-desktop.py valkey
pnpm desktop:build
pnpm desktop:test
```

The command runner accepts `--image` for the additional digest-pinned versions documented by the native fixture runner.

Run the package checks with a local DMG or Debian package. The Mac runner uses a mounted read-only disk image and native Accessibility. The Debian runner uses WebKitGTK and a private keyring. Pass `valkey` in place of `redis` to exercise the other engine.

```sh
python3 scripts/macos_hash_browser_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg redis
python3 scripts/debian_hash_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine redis
```
