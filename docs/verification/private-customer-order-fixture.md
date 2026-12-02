# Private customer and order fixtures

From a saved PostgreSQL database, the desktop previews a transformed sample of at most six visible customers and twelve of their orders. The smaller preset limits the sample to three customers and six orders. Selecting one extra source row distinguishes a complete sample from a truncated one. PostgreSQL fetches only the signed primary keys and the order’s customer reference. A read-only transaction supplies one ordered sample. [Approved design](../design/private-customer-order-fixture-v1/review.md) · [PostgreSQL reader](../../crates/postgres/src/private_fixture.rs)

Rust generates the device key and stores it in the operating system credential vault. The recipe uses HMAC-SHA-256 with separate domains for the customer reference, order reference, date and total. A customer uses the same full-length reference wherever an order refers to it. Reusing the key makes the same identities linkable across fixtures. The WebView receives transformed rows, bounded counts and key labels. [Device keys](../../apps/desktop/src-tauri/src/private_fixture/keys.rs) · [Wire contract](../../crates/core/src/private_fixture.rs)

After confirmation the writer stages the reviewed rows in a new SQLite database, validates the schema and logical content, then publishes at the selected unused path. Final verification uses a separately opened read-only handle to check the sorted logical values, exact schema, SQLite integrity and every foreign key. A private recovery record allows verification after publication acknowledgement is lost. An occupied, missing or different file is preserved. [Writer](../../apps/desktop/src-tauri/src/private_fixture/writer.rs) · [SQLite verification](../../crates/sqlite/src/private_fixture.rs)

## Native regression results

On macOS arm64, the Tauri command harness connected with a saved PostgreSQL profile over verified TLS to PostgreSQL 16.16. Its database role had column grants only on the three required keys. Opening a draft created no output. Repeating the standard preview with the same key reproduced the transformed rows, and choosing a second key changed the references. The harness simulated the device vault in process. A separate Python SQLite connection verified the published file, including all six customers, twelve orders and their parent references. Complete source table hashes matched before and after. [Saved-profile test](../../apps/desktop/src-tauri/src/private_fixture_integration.rs) · [Independent database and file checks](../../scripts/private_fixture_acceptance.py)

Cancelling before publication left the destination unused. When a different file occupied the chosen name, its bytes survived. After a simulated lost publication acknowledgement, a new desktop instance reopened the receipt. A missing file and a replacement with different contents each stayed unverified. Restoring the original allowed verification without writing it again. A replaced parent directory also failed verification, even when it held an identical copy. Earlier unresolved destinations stay reachable using paged receipts. Tests traversed 40 pending receipts and 71 saved key labels. [Filesystem regressions](../../crates/sqlite/src/private_fixture/tests.rs) · [Receipt storage tests](../../apps/desktop/src-tauri/src/private_fixture/testing.rs)

The PostgreSQL adapter matched the independent Python recipe for negative keys and keys above JavaScript’s exact integer range. It exercised ordinary source changes, empty visibility, a changed row-security policy, a missing column grant (SQLSTATE 42501) and a removed foreign key. [Live PostgreSQL regression](../../crates/postgres/tests/private_fixture.rs)

On Unix, normal cancellation removes the private staging file. Abrupt process termination during staging can leave a hidden directory beside the destination. The directory has mode 0700, and its mode-0600 file contains transformed rows. The recovery receipt verifies only the selected output. [Native staging](../../crates/sqlite/src/private_fixture/stage.rs)

## Packaged desktop

Local build revision `77f7fd7` has tree `a1fd16cbce21300e959bc1fa6dbe1d3f6916bf93`. On macOS arm64, the full workbench suite passed in Chromium 149.0.7827.55. The focused compiled UI regression passed in Chrome 158.0.8127.107 at seven viewport sizes, with synthetic native responses covering late replies, empty results, recovery and parent navigation. The Rust workspace passed 314 tests with 133 opt-in cases skipped. The live database checks ran separately. Strict workspace and fixture-feature Clippy, rustfmt and the generated TypeScript contract check passed. [Browser regression](../../apps/desktop/tests/private-fixture-browser.mjs)

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| Debian 12 amd64 package | 47,403,198 | `c06037a1c28382c5f157eb6a0339488aed02892be9250d42b115cbd54be5ed23` |
| macOS arm64 DMG | 56,387,281 | `1746e7652fa8720018ae1233f730d5aa8a432ac63932d7f3226cbda521a29ef3` |
| Windows x64 NSIS installer | 22,669,643 | `dbd2fac9f11b55d6d44c509a8e0240dbd2d9c2734ce7ece892da80536edb5805` |

The installed Debian amd64 app ran under emulation with WebKitGTK 2.50.6 and PostgreSQL 16.16. The walkthrough opened a saved profile, created a key in a fresh Secret Service collection, selected an unused path with GTK and followed a transformed order’s parent link in the preview. Cancelling the first confirmation left the path unused. After explicit creation, the app reopened the database and showed a verified receipt. An independent SQLite reader checked all twelve relationships, generated values and integrity. Both PostgreSQL tables retained their original hashes. [Installed Debian receipt](private-customer-order-fixture-debian.png) · [Desktop walkthrough](../../scripts/private_fixture_desktop.py)

The mounted macOS app rejected the disposable server’s private CA when connecting from a saved profile. A separate environment connection trusted the fixture CA, displayed both tables and disabled **Create private fixture…** with the saved-profile requirement. Both source table hashes matched after the walkthrough. Successful publication on macOS was exercised through the native Tauri command harness above. [Mounted app screenshot](private-customer-order-fixture-macos.png) · [macOS walkthrough](../../scripts/mac_private_fixture_acceptance.py)

The local Windows cross-build produced an NSIS installer with an AMD64 PE32+ GUI executable. Inspection verified all 83 embedded frontend assets, including the HTML entry points. Native Windows installation, vault access and fixture creation remain untested.

## Reproduce

From the checkout root, run the adapter and saved-profile tests against disposable PostgreSQL, then use the matching package for each desktop walkthrough.

```sh
python3 crates/postgres/tests/private_fixture.py
python3 scripts/private_fixture_acceptance.py
python3 scripts/private_fixture_desktop.py /path/to/DataStratum_0.1.0_amd64.deb
python3 scripts/mac_private_fixture_acceptance.py /path/to/DataStratum_0.1.0_aarch64.dmg
```
