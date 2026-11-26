# Saved MongoDB connection profiles

The maintainer approved revision 1 on November 26, 2026. The desktop flow starts at **Explorer → New connection → MongoDB** and ends at Collections on the saved profile’s revision. [Approved design](../design/mongodb-connection-v1/review.md) · [Desktop instructions](../../apps/desktop/README.md#use-a-saved-mongodb-profile)

## Profile and trust storage

The native store upgrades earlier PostgreSQL profiles, SSH pins and in-progress operating-system credential reservations in one local SQLite transaction. The migration preserves profile IDs, revisions and credential references. An older process with an open version 2 database handle cannot interpret a newly saved MongoDB connection as PostgreSQL. The tests exercised genuine version 1 and 2 layouts, an active reservation, rollback during certificate and credential adoption, and two connections editing the same revision.

A private CA selection captures the exact public certificate bytes from a native file picker. The validator bounds the input to 256 KiB and checks each PEM certificate. Cases covered malformed PEM, mixed private-key material, forged or cross-draft metadata, inconsistent stored certificate data and edits to the original file. Test and Connect recheck the saved digest and give the driver an application-owned certificate file. The default path uses the pinned MongoDB driver’s bundled WebPKI roots.

Credential tests exercised target changes, an explicitly selected session-only override, and an acknowledgement lost after the device credential was written. The effective authentication database and certificate digest participate in credential matching. Returning to the same authentication database explicitly preserves the attachment. The profile database records an opaque reference for device storage and keeps session-only secrets in process memory.

## Native command checks

A restricted user on MongoDB 8.0.20 authenticated in a different database from the one being browsed. The Tauri command checks distinguished an unrelated CA from an authentication rejection and returned the server’s SCRAM error code 18. A successful Test left the workbench disconnected. The harness saved a profile, renamed it to create revision 2, connected, and verified that the activity record contained its real profile ID and revision. An independent writer then changed the profile. The next inspection of an already cached document returned a stale-session error before the window had polled its connection state.

A second test changed the revision after a local server had received the client’s TLS handshake and before it returned a connection failure. Connect reported the revision change and the workbench stayed disconnected. A live MongoDB test first confirmed permission code 13 on a restricted collection, then changed the revision during a second denied read. Both failed reads had activity records. The window received the stale-session result and the session closed.

The Rust workspace passed 135 tests. The live fixture runner separately passed its cursor ownership, saved profile and in-flight read checks against both MongoDB 7.0.48 and 8.0.20. The CLI browsing matrix passed on both versions. Clippy, formatting, generated TypeScript contract checks and the Chromium desktop suite passed. The browser regression includes returning to a saved PostgreSQL connection whose native engine label contains the server version.

## Packaged desktop evidence

On macOS 27.2.1 arm64, the app ran directly from the read-only mounted DMG against MongoDB 8.0.20. The check drove the Cocoa certificate picker and native session-only password entry, tested the connection, saved the profile and opened a collection. After the original certificate file moved and the app restarted, a fresh password entry connected with the saved certificate contents. Two independent native sessions read the same saved revision, including exact BSON values. Four authentications succeeded and the fixture had no open cursors at the end. The DMG was 15,241,471 bytes, SHA-256 `430597e3f72ea18e6ed6042e973df03ae9659f06c6a079398572495e4faba57d`. [Packaged macOS profile](mongodb-profile-macos.png)

On Debian 12.14 amd64, the executable extracted from the DEB ran under WebKitGTK 2.50.6 with GNOME Keyring 42.1. The GTK file picker and secure entry drove the private CA and device credential paths against MongoDB 8.0.20. The form reported an unrelated CA and SCRAM code 18. Test left the keyring empty, Save created one item, and the app reconnected after a restart with the original CA file moved. Changing the trust settings required another credential. When a second desktop process saved revision 2, the first refused to test until the user reloaded. MongoDB recorded three successful logins, one rejected password and zero remaining cursors. The DEB was 17,858,406 bytes, SHA-256 `0825b32da03efd281d6923c052c6fd995f579f540c704564cde10e0ea23d4e7a`. [Packaged Debian profile](mongodb-profile-linux.png)

The same Debian package opened a PostgreSQL 16.16 profile through the engine chooser. The environment launcher made one TLS 1.3 connection and the device profile made five. Two separate metadata sessions and two Table Data sessions confirmed the stored profile. The grid showed the fixture value `74041` before and after the app restarted, using the saved device credential.

The Windows x64 NSIS installer was cross-built locally and its archive passed integrity testing. The embedded PE32+ AMD64 GUI executable matched the release binary with Tauri’s installer marker and contained the verified frontend assets. The installer was 9,525,421 bytes, SHA-256 `c5b35e1ee0ca816808208e08345c3002cafb2d7694af570cde6003b30b7171e0`. Native Windows installation, credential storage, file selection and reconnection remain unverified.

## Reproduce

Run the driver and Tauri checks against a disposable server with Docker, Python 3, OpenSSL and the repository’s pinned Rust toolchain.

```sh
cargo test --locked -p datastratum-profiles
cargo build --locked -p datastratum-cli --features fixtures
python3 scripts/check-mongo-browse.py --server 7.0 --desktop-ipc
python3 scripts/check-mongo-browse.py --server 8.0 --desktop-ipc
```

Run the packaged UI checks from the repository root. The macOS check uses Accessibility to drive the actual window and a session-only credential. The Debian check uses an unprivileged WebKitGTK process and a disposable GNOME keyring.

```sh
python3 scripts/mac_mongo_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg --saved-profile
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/linux_mongo_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --saved-profile
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --linux-profile-ui device
```
