# Saved MySQL and MariaDB connection profiles

From an ordinary desktop launch, **Explorer → New connection** offers MySQL and MariaDB separately. Each profile carries its configured family, hostname, port, database, user and TLS trust. The receipt for an admitted session identifies the server software and the saved revision. [Desktop guide](../../apps/desktop/README.md#use-a-saved-mysql-or-mariadb-profile) · [Approved design](../design/mysql-mariadb-connection-v1/review.md)

## Driver and command evidence

The native driver ran against four digest-pinned upstream fixture images on an arm64 Mac. Each Test selected the requested database and read `VERSION()`, `@@version_comment` and `DATABASE()` together on its own TLS connection. A separate owner connection observed the reader’s server thread IDs and the identity queries. All four release lines passed.

| MySQL | MariaDB |
| --- | --- |
| 8.0.46 | 10.11.19-MariaDB-ubu2204 |
| 8.4.13 | 11.4.8-MariaDB-ubu2404 |

The Linux x64 check on 11 December 2026 also exercised MySQL 8.4.13 and Debian's MariaDB 11.8.9 package. Debian reports `11.8.9-MariaDB-0+deb13u1 from Debian` with a different distribution comment. The driver recognizes the package revision format only alongside that exact observed comment. A matching version by itself cannot resolve an unrecognized or conflicting identity. [Driver checks](../../crates/mysql/src/lib.rs) cover incomplete revisions, misleading suffixes and conflicting comments.

Both Linux servers passed verified TLS, wrong trust root, wrong hostname, rejected login, unavailable database and forced disconnect checks. A separate disposable MariaDB instance with TLS disabled verified that a request for encryption stops before sending credentials for either family.

A private CA admitted the fixture through the certified IP address. Public roots alone, an unrelated CA, a different hostname and malformed trust material each failed. The server supplied code 1045 and SQLSTATE 28000 for the wrong password, 1044 and 42000 for a denied database, and 1049 and 42000 for a missing database. The driver exposes those identifiers and keeps free-form server authentication errors outside the WebView. Classification accepts corroborated upstream community distributions. Other distribution comments require separate evidence before admission. A TLS-disabled fixture refused both configured families before any reader login attempt reached the server. Positive public-CA authentication was outside this private-fixture matrix.

The desktop command run on MySQL 8.4.13 and MariaDB 11.4.8 confirmed that Test closed its socket and Save opened none. A different-family profile could be tested and saved while the original connection stayed active. Disconnect required the owning profile and session. Killing the reader at the server retired its session, and a subsequent Connect acquired a new lease. Changing its saved revision from another registry retired that lease as well. PostgreSQL editor and schema requests were rejected for both families. [Native matrix](../../scripts/check-mysql-profile-native.py) · [Desktop command checks](../../scripts/check-mysql-profile-desktop.py)

The application’s private SQLite profile store migrates versions 1–4 to version 5. Storage tests check existing IDs, native credential references, revisions and imported CA bytes, and reject mixed families, incompatible transports and stale saves.

## Desktop builds and regression checks

The default Rust workspace suite passed 167 tests. The run listed 85 opt-in tests; the database fixture runners above exercised the relevant live cases separately. Workspace Clippy with all features and targets, Rust formatting, generated-contract checks, TypeScript and the frontend production build passed.

A browser run on Chrome 158.0.8127.88 exercised the normal chooser entry, both configured families, scoped errors and recovery, and the connected receipt at seven approved window sizes. The full desktop browser regression also passed on Chromium 149.0.7827.55. [Profile interaction cases](../../apps/desktop/tests/mysql-profile-browser.mjs)

On macOS 27.2.1 arm64, the app ran from the mounted read-only DMG. Both families passed two ordinary launches. The native file picker imported the CA and the protected credential prompt selected session-only storage. After the PEM source moved and the app restarted, the saved CA remained usable and the password required explicit re-entry. The database observed four distinct authenticated connections per family and zero remaining after disconnect. An initial final-package launch exited during setup. A complete rerun on the same image passed. The image was 17,338,020 bytes, SHA-256 `491819c341ec897fd61a63c9751d9fd9a5a42edd42d99c82140b94996d8ee9b4`. [MySQL on macOS](mysql-connected.png) · [MariaDB on macOS](mariadb-connected.png)

On Debian 12.14 amd64 under emulation, WebKitGTK 2.50.6 and a disposable GNOME Keyring exercised the GTK certificate and credential dialogs for both families. Each run observed a family mismatch, TLS rejection, and native authentication and database-selection failures. Each then tested the intended target, saved a single device credential, restarted after moving the original CA, and connected using the saved trust. A second app instance changed the saved revision. Reopening the current revision produced a distinct server connection and local lease. After disconnect there were zero live reader connections and zero SQL history operations. The package contained an AMD64 ELF executable and all 25 current frontend assets. The DEB was 20,171,556 bytes, SHA-256 `361e320d0c823d0359b503041b948298a16a325e2e62bffba3c72df6ee1ceade`. [MySQL on Debian](mysql-linux.png) · [MariaDB on Debian](mariadb-linux.png)

The cross-built Windows x64 NSIS installer passed archive integrity and PE32+ GUI checks. The extracted application matched the locally linked binary with Tauri’s installer marker and contained all 25 production assets. The installer was 10,809,455 bytes, SHA-256 `8077b077739ec98ece5bc05f8f400ca76074f83efaff87c9f9a6c5cedbbb143d`. Native Windows installation, Credential Manager and WebView interaction still need a Windows runner.

## Reproduction

Run from the checkout root with Docker available.

```sh
python3 scripts/check-mysql-profile-native.py
python3 scripts/check-mysql-profile-desktop.py
python3 scripts/macos_mysql_profile_acceptance.py target/release/bundle/dmg/DataStratum_0.1.0_aarch64.dmg
python3 scripts/debian_mysql_profile_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mysql
python3 scripts/debian_mysql_profile_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb --engine mariadb
```
