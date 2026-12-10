# Tiberius in DataStratum

This directory contains the library sources, README and license files from the
[Tiberius 0.13.0 crate archive](https://static.crates.io/crates/tiberius/tiberius-0.13.0.crate).
Its SHA-256 is `e07324791de2bdaed058af4aa433a0b5ec5c0beac407a9797419c19805df2415`.
The archive identifies upstream revision `7fd75bb7070fe6ea41374698abf78928bb983bda`.
The vendored manifest retains the upstream library dependencies and features.
The upstream examples, integration tests and their Cargo targets are omitted.

The local changes in `src/client/connection.rs` and `src/tds/stream/token.rs`
allow the Attention drain to read a later TDS message until it receives a
complete `DONE_ATTN`. An interrupted token or an incomplete acknowledgement
leaves the connection unusable. DataStratum bounds the drain and separately
verifies the session identity and transaction state before reusing it.

Native conformance is in `crates/sqlserver/tests/conformance/attention_fixture.rs`.
Re-evaluate the patch against the published client when updating Tiberius.
