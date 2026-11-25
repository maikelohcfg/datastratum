# Native result-page IPC experiment

On November 25, 2026, twelve independent hidden WKWebViews decoded and validated 300 bounded result pages containing 150,000 synthetic rows. Every page used the shared Rust `ResultPage` and tagged `Value` representation. The probe compared a native Tauri JSON response with the same UTF-8 JSON bytes returned by Tauri as an `ArrayBuffer`. The binary case includes explicit UTF-8 decoding and JSON parsing in the WebView. Both transports used the same pre-serialized pages, so the measurements isolate delivery and decoding of a cached result. [Tauri return values](https://v2.tauri.app/develop/calling-rust/)

## Observed on macOS arm64

Apple M2 Max, 32 GiB RAM, macOS 27.2.1 (26B131), system WebKit build 22625.2.8.11.9, Tauri 2.12.7 and Rust 1.96.1. The release example's SHA-256 was `c090c1c010fe4e94277ce25ac9c70af44cb46d73c513f735c0711d2cb64f8463`.

| Page and transport | JSON payload bytes | First decoded request in three fresh processes (ms) | Repeated decoded p50 / p95 (ms) | Effective decoded MiB/s | Peak host RSS (MiB) |
|---|---:|---|---:|---:|---:|
| Narrow, JSON | 67,281 | 0, 1, 1 | 1 / 4 | 69.0 | 100.0 |
| Narrow, binary UTF-8 JSON | 67,281 | 2, 1, 1 | 1 / 1 | 72.2 | 100.2 |
| Wide, JSON | 618,395–619,016 | 2, 3, 3 | 2 / 5 | 236.0 | 104.2 |
| Wide, binary UTF-8 JSON | 618,395–619,016 | 3, 3, 2 | 2 / 4 | 247.0 | 104.6 |

Each process fetched its first page after a settings handshake, then made 24 sequential requests, rotating through four cached 500-row pages. Each repeated distribution contains 72 samples. The narrow fixture has three columns with exact integer, decimal and boolean values. The wide fixture adds Unicode and escaped text, 128-byte binary cells, microsecond timestamps, JSON containing a large integer, null versus empty text, and unsigned 64-bit integers.

The WebView timed each invocation through availability of the decoded page using `performance.now()`. After stopping the timer it checked every cell, the encoded row byte count and a whole-payload FNV-1a checksum. Rust independently checked the page sequence, row count, byte counts and checksums for the chosen shape. MiB/s divides the total repeated payload bytes by the sum of measured times. The timer on this run produced whole-millisecond samples. The reported 0 ms first request fell below that resolution.

Peak RSS came from macOS `/usr/bin/time -l` for the Rust host process. The system WebContent process and its memory are outside that measurement. The fixture excludes database execution, Rust serialization, disk, grid rendering and visual interaction. Windows WebView2, Linux WebKitGTK, Arrow IPC and full process-group memory require separate measurements. Bounded JSON gives a working baseline on this Mac. The wide-page result warrants a cross-platform comparison before selecting a binary fast path.

## Reproduce

Run from the workspace root with the pinned Rust and Node toolchains. The opt-in Cargo example embeds its own local WebView assets and command permissions. It requires the explicit launch flag supplied by the runner. The desktop package retains its ordinary entry point and assets.

The normal macOS app bundle was rebuilt after the benchmark build and passed the existing hidden React readiness smoke. A binary and bundle inspection also verified the exclusion of the benchmark commands, permission identifier and assets.

```sh
cargo build --release --locked -p datastratum-desktop --features ipc-benchmark --example native-ipc
node apps/desktop/scripts/ipc-benchmark.mjs target/release/examples/native-ipc
```

Use the `.exe` path on Windows. Use `xvfb-run -a` before the Node command on a headless Linux desktop host. Append `--raw` to the runner to emit all samples, including receive-only timings and checksums. A missing native handshake, invalid payload or failed checksum makes the run fail.
