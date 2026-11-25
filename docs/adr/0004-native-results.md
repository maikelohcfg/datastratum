# ADR-004–007 · Native values, bounded pages and session ownership

**Status** Provisional driver interfaces implemented for the POC. **Owner** Coordinating engineer.

PostgreSQL SQL results, MongoDB documents and Redis/Valkey keys need distinct representations. PostgreSQL columns retain native type names. Exact decimals, wide integers and temporal values use strings tagged with a type. Unsupported binary codecs retain their native bytes. BSON documents carry original bytes and an Extended JSON projection. Key names and hash data may be binary and TTL has distinct missing, persistent and expiring cases. Rust generates the TypeScript representation checked in under `packages/contracts`.

The PostgreSQL driver pins a session while borrowing it for an operation, accepts typed parameters, streams bounded rows to its consumer and has separate cancellation control. A cancellation request can race server completion. The driver reports observed server and transport outcomes. Native SQLSTATE remains available without putting raw server text into routine diagnostics.

The result store retains bounded serialized pages in Rust and spills excess pages to an anonymous private file per execution. The reader must present the owning connection, generation, session and operation. Index and handle counts are bounded independently of memory and disk bytes. Partial results remain readable with their terminal state. Release drops both the handle and its backing file.

The live conformance probes and the million-row random-access check exercise these choices. A native macOS WebView compared JSON objects with UTF-8 JSON bytes delivered in an ArrayBuffer. The observed single-digit millisecond page medians support starting with bounded typed JSON. An Arrow transport decision awaits evidence on other WebViews, user-facing workloads and full-process memory. Multi-result scripts and desktop integration have their own acceptance checks. [Native IPC measurements](../../apps/desktop/benchmarks/native-ipc.md) · [M0 verification](../verification/m0.md)
