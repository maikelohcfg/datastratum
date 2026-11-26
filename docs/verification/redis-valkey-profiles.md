# Saved Redis and Valkey connection profiles

From a normal desktop launch, **Explorer → New connection** offers separate Redis and Valkey profiles. Each stores a standalone host, port, logical database, ACL user and trust settings. Test and Connect use the same native TLS and authentication path. Only Connect attaches a key workspace. [Desktop instructions](../../apps/desktop/README.md#use-a-saved-redis-or-valkey-profile) · [Approved visual design](../design/redis-key-connection-v1/review.md)

## Native connections and desktop commands

The Rust driver ran 12 saved-profile cases per version against Redis 7.4.12, Redis 8.2.11, Valkey 8.1.3 and Valkey 9.2.1. A separate administrative connection counted server commands. Testing DB 0 used AUTH and INFO. Testing DB 3 added exactly one SELECT. Neither test read any keys. Each new scan or reconnect socket selected the same nonzero database. Moving the original certificate file after import preserved verification. The cases also covered rejected passwords, untrusted certificates, engine mismatch, INFO permission denial and database-selection failures.

The desktop Tauri commands ran on the same four versions with a reader that could identify the server and another reader denied INFO. Each saved profile opened DB 1 and returned its unique key and exact six-byte value. A reconnect retained the saved profile ID and revision, started a new lease and waited for an explicit scan. A second app instance changed the saved revision. The original page could no longer read the key or reopen its old connection. No intermediate Test or Save opened a key workspace.

The local profile store upgrades versions 1, 2 and 3 to version 4 in a SQLite transaction. Tests covered existing IDs, revisions, imported trust material and credential associations. Separate cases checked engine immutability, mixed-engine settings, canonical database bounds and whether editing a target invalidated the credential association. Only the local application store is upgraded.

The Rust workspace passed 155 tests. The four live driver and Tauri fixture versions ran separately. Formatting, Clippy, generated TypeScript contracts, the desktop production build and the full Chromium desktop suite passed. The profile browser checks covered six viewport sizes and recovery after a successful Connect whose reply was lost.

## Packaged desktop checks

On macOS 27.2.1 arm64, the app ran directly from a read-only mounted DMG. Redis 7.4.12 reported its identity. Valkey 8.1.3 denied INFO and the app displayed its configured identity. Each case used the Cocoa file picker and session-only credential entry, saved a profile for database 1, scanned and inspected its isolated key, then disconnected. After the source CA moved and the app restarted, entering the password again opened the same saved revision and the same six-byte value in a new session. The same DMG also reopened an existing MongoDB 8.0.20 profile through the shared trust and credential controls. The DMG was 15,985,305 bytes, SHA-256 `13206bec7a5d513ca075e0e84e82ba548fac766c62941517346e29c744399b9e`. [Redis on macOS](redis-profile-macos.png) · [Valkey on macOS](valkey-profile-macos.png)

On Debian 12.14 amd64, WebKitGTK 2.50.6 and GNOME Keyring 42.1 exercised both engine profiles. The UI showed an untrusted CA, rejected password, denied SELECT and out-of-range database as separate failures. Independent server counts confirmed that Test and Save left zero key reads and zero live profile sockets. After the app restarted and the original CA file moved, the device credential reopened DB 1. Connect kept one live socket and issued no key reads. Choosing Start scan and inspecting its only key produced exactly one SCAN, TYPE, PTTL and GETRANGE per engine. Disconnect closed the remaining socket. The local activity journal recorded the two operations against the saved revision without storing the key or value. The DEB was 18,626,310 bytes, SHA-256 `8157938dcbca8f85b3dbd33d994a92807006dece8405b08ce5596077afaaa17d`. [Redis on Debian](key-profile-redis-linux.png) · [Valkey on Debian](key-profile-valkey-linux.png)

The Windows x64 NSIS installer passed archive integrity testing. Its embedded AMD64 PE32+ GUI executable matched the locally linked release executable with Tauri’s NSIS marker and contained all five checked frontend assets. The installer was 9,969,531 bytes, SHA-256 `3ee473f6fd1417ddfda3fed27f93b2df77e98437da08c8568397b83d8422ed23`. Native Windows installation, credential entry and reconnection remain unverified.

## Reproduce

Run the live fixture commands from the repository root. The Tauri runner accepts a digest-pinned image through `--image`.

```sh
python3 scripts/check-key-profile-native.py
python3 scripts/check-key-profile-desktop.py redis
python3 scripts/check-key-profile-desktop.py valkey
```

Use the project's disposable fixtures to exercise the packaged application. The macOS driver uses Accessibility for native file selection and password entry. The Debian driver uses AT-SPI and a disposable Secret Service keyring.

```sh
python3 scripts/macos_key_profile_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg redis
python3 scripts/macos_key_profile_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg valkey
python3 scripts/debian_key_profile_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine redis
python3 scripts/debian_key_profile_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine valkey
```
