# MongoDB collection browsing

The maintainer approved collection browser revision 1 on November 26, 2026. The workflow starts from a connected database, discovers ordinary collections visible to the account, and opens a forward cursor in ascending `_id` order. [Approved design and scope](../design/mongodb-collections-v1/review.md)

## Native driver and CLI

The Rust application and CLI ran on macOS 27.2.1 arm64 with MongoDB Rust driver 3.10.2 and BSON 2.15.0. The suite spawned a fresh authenticated Linux container for each version and connected through hostname-verified TLS using a temporary CA. A role scoped to seven ordinary collections could read six and had metadata privileges on the seventh.

| MongoDB | Independent fixture result |
|---|---|
| 7.0.48 | Seven discoverable collections, 20 typed equality cases, 53 terminal activity receipts. |
| 8.0.20 | Seven discoverable collections, 20 typed equality cases, 53 terminal activity receipts. |

On each server, six precision specimens came back byte-for-byte equal to an independent `mongodump`. They included signed Int64 values outside JavaScript’s safe range, Decimal128 with its scale, a pre-epoch date, ObjectId, custom binary subtype and an embedded document whose field name resembles an Extended JSON type marker. Literal field names containing periods or a leading dollar sign were queryable. A null filter selected a present scalar null. The checks also exercised absent fields, arrays containing null, empty strings, numeric type distinctions and a collection whose default collation was case-insensitive.

A 37-document read spanned eight application pages and two native `getMore` operations. The open cursor count returned to baseline after both full consumption and early close. Seven 70 KB specimens crossed four byte-bounded pages. The raw-document cap is 256 KiB, the encoded documents array cap is 1 MiB, and a request may ask for up to 100 documents. Both a raw-size stop and an encoded-size stop preserved the complete prefix and ended at the offending document. These are live forward reads. Refresh opens a new cursor, and concurrent collection changes may affect later reads.

A visible collection with a statistics privilege returned MongoDB error 13 on find. Hidden and missing collection names produced the same unavailable result. The normal connection rejected an unrelated CA, a hostname mismatch and a bad password. The fixture build rejected plaintext to a non-loopback address. A private FIFO supplied as a password file returned a bounded error on macOS. Password spaces survived a CRLF-terminated file. The tests examined the private activity database for values, passwords, filter names and connection details.

## Desktop

The packaged desktop implementation is recorded in local commit `9526659`.

The live desktop IPC checks on 8.0.20 exercised the normal Tauri command permissions, target identity, tab generation and native page identifier. A secondary window could not open a collection. Replaying a Next request returned the same page, a delayed close left a newer read intact, and an expired page could no longer open its document. Native field inspection reported a literal marker-shaped object as Document and the corresponding numeric field as Int64.

The production frontend passed the desktop browser suite on Chromium 149 on macOS arm64. The MongoDB checks exercised filter application, empty and denied reads, typed values, keyboard navigation, field pagination and stale replies after switching collections. Rust workspace tests, Clippy with all targets and features, formatting, and the generated TypeScript contract check passed. PostgreSQL CLI metadata and recovery checks also passed against its restricted fixture.

### macOS Apple Silicon

The packaged workbench ran from a read-only mount of the final DMG on macOS 27.2.1 arm64, using a restricted login over verified TLS to MongoDB 8.0.20. The accessibility driver read the exact Int64 `9007199254740993` from the field table, parsed the selected document’s canonical Extended JSON and checked the binary subtype, Decimal128 and date. Typing a filter opened zero reads until Apply. The same window exercised an empty collection, a permission denial with native code 13, both size boundaries, Next, Refresh, and the compact list/detail layout at 760 points. Thirteen desktop operations reached a terminal state. The server counted three `getMore` operations and all cursors closed on exit. [Screenshot from the mounted DMG](mongo-collections-macos.png)

The DMG was 15,142,707 bytes with SHA-256 `f34828cd30dc620e61a7e8ebf81ad3b73939a8b2ef18335ad7b8e6e47c644992`. The native screenshot captures a 1280 × 800-point window at 2× scale.

### Debian 12 amd64

The Debian package ran as an unprivileged user with WebKitGTK 2.50.6-1~deb12u2 against MongoDB 8.0.20 over verified TLS. A cold launch displayed an authorized collection and recorded a completed metadata read. A second launch opened a document through the native accessibility interface, read `9007199254740993` from its Int64 field, and parsed its canonical Extended JSON to verify the ObjectId, Decimal128 scale and custom binary subtype. Next showed document 26 in the same session. A metadata-visible collection without a find grant displayed MongoDB error 13.

The final package was rebuilt from 252 matching source inputs and passed an independent repeat of the complete Debian check. Its two launches generated six terminal desktop operations and two server `getMore` calls. The open-cursor count returned to baseline. The DEB was 17,730,896 bytes with SHA-256 `f020ce46cb34c2974baa67d89e4abe9d14630a63ed11fee4dea43de33d233949`.

### Windows x64

The unsigned NSIS installer cross-built locally on macOS. Its archive passed a 7-Zip integrity check. The extracted desktop executable matched the built AMD64 PE32+ Windows GUI binary after accounting for Tauri’s installer marker. The installer was 9,418,722 bytes with SHA-256 `1f1a2299516165c4c3520c071f6f8ec94e0545b5f9b7c27ed2abd249271ace5f`. Windows installation, WebView2 and a live MongoDB connection on Windows still need a native run.

## Document grid and live diagram

The desktop document grid adds native sorting on top-level fields, typed Equals and Between filters, string Contains, and exact `_id` lookup. The native cursor still owns paging. The diagram searches and pages the authorized collection names and reads bounded samples, visible indexes and JSON Schema declarations. An empty collection can show fields declared by its validator. MongoDB declares no foreign-key relationships between collections.

On Debian 13 amd64, a disposable MongoDB 8.0.20 instance from the pinned repository image passed native Contains with descending sort, exact lookup of a compound BSON identifier, paging across 27 collections and a native search for the last collection. The diagram displayed a declared string field in that empty collection. Chromium 156.0.8078.79 exercised the collection browser and the new grid against simulated desktop IPC. The earlier packaged and TLS results cover the original collection browser. [Live grid regression](../../crates/mongodb/tests/grid.rs)

## Reproduce

Run from the repository root with Rust, Docker with Compose, Python 3 and OpenSSL. The script uses pinned MongoDB images, generates its own CA and credentials, and removes its temporary server after the run.

```sh
cargo build --locked -p datastratum-cli --features fixtures
python3 scripts/check-mongo-browse.py --server 7.0
python3 scripts/check-mongo-browse.py --server 8.0 --desktop-ipc
```

On macOS, mount the DMG and supply the executable inside the bundle. The native check requires macOS Accessibility access. A screenshot is optional.

```sh
python3 scripts/mac_mongo_acceptance.py /path/to/DataStratum.app/Contents/MacOS/datastratum-desktop --screenshot /tmp/mongo-collections.png
```

The Debian check builds the amd64 package, launches its WebKitGTK window as an unprivileged user and drives that window against a separate TLS fixture.

```sh
python3 infrastructure/linux-smoke/check.py --arch amd64
python3 scripts/linux_mongo_acceptance.py target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```

[Fixture checks](../../scripts/check-mongo-browse.py) · [CLI usage](../../README.md#browse-mongodb-collections)
