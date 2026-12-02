# PostgreSQL editor and CLI compatibility

On December 2, 2026 the macOS 27.2.1 arm64 host ran the same compiled Tauri command test and CLI against four independently created PostgreSQL containers. Each test used a verified TLS connection, a restricted login and synthetic data. PostgreSQL 16.16 remains the reference for the separate write, migration, backup and million-order scenarios.

| Server | Parameterized editor and column visibility | CLI snapshot and Parquet | Numeric separator in saved SQL |
|---|---|---|---|
| 15.20 | Passed | Passed | Rejected before dispatch |
| 16.16 | Passed | Passed | Returned bigint 1000 |
| 17.12 | Passed | Passed | Returned bigint 1000 |
| 18.7 | Passed | Passed | Returned bigint 1000 |

The native editor preserved decimal scale, SQL NULL, an empty string and a timestamp. A parameter with no inferred type produced SQLSTATE `42P18`. Completion returned the column visible to the login on a quoted relation whose name contained a period. A 260-column relation returned 256 names with a truncation indicator. A different session could not use that metadata handle. The CLI read the server identity, captured a portable schema and exported two fixture rows.

Run `python3 scripts/postgres-versions.py` to compile the two executables once and exercise all four pinned images. Supply individual major numbers to narrow the run. The fixture removes its database, credentials and certificates on exit. [Fixture and image digests](../../scripts/postgres-versions.py) · [Native command checks](../../apps/desktop/src-tauri/src/editor_commands/parameter_tests.rs) · [Engine compatibility](engine-compatibility.md)
