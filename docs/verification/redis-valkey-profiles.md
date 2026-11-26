# Saved Redis and Valkey connection profiles

From a normal desktop launch, **Explorer → New connection** offers separate Redis and Valkey profiles. Each stores a standalone host, port, logical database, ACL user and trust settings. Test and Connect use the same native TLS and authentication path. Only Connect attaches a key workspace. [Desktop instructions](../../apps/desktop/README.md#use-a-saved-redis-or-valkey-profile) · [Approved visual design](../design/redis-key-connection-v1/review.md)

## Native connections and desktop commands

The Rust driver ran 12 saved-profile cases per version against Redis 7.4.12, Redis 8.2.11, Valkey 8.1.3 and Valkey 9.2.1. A separate administrative connection counted server commands. Testing DB 0 used AUTH and INFO. Testing DB 3 added exactly one SELECT. Neither test read any keys. Each new scan or reconnect socket selected the same nonzero database. Moving the original certificate file after import preserved verification. The cases also covered rejected passwords, untrusted certificates, engine mismatch, INFO permission denial and database-selection failures.

The desktop Tauri commands ran on the same four versions with a reader that could identify the server and another reader denied INFO. Each saved profile opened DB 1 and returned its unique key and exact six-byte value. A reconnect retained the saved profile ID and revision, started a new lease and waited for an explicit scan. A second app instance changed the saved revision. The original page could no longer read the key or reopen its old connection. No intermediate Test or Save opened a key workspace.

The local profile store upgrades versions 1, 2 and 3 to version 4 in a SQLite transaction. Tests covered existing IDs, revisions, imported trust material and credential associations. Separate cases checked engine immutability, mixed-engine settings, canonical database bounds and whether editing a target invalidated the credential association. Only the local application store is upgraded.

## Reproduce

Run the live fixture commands from the repository root. The Tauri runner accepts a digest-pinned image through `--image`.

```sh
python3 scripts/check-key-profile-native.py
python3 scripts/check-key-profile-desktop.py redis
python3 scripts/check-key-profile-desktop.py valkey
```
