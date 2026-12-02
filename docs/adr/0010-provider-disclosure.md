# ADR-010 and ADR-012 · AI providers, disclosure and approval

DataStratum builds a bounded, structured context in Rust. A provider connection identifies the recipient. The desktop presents the actual objects, columns and permitted values before transmission. The provider receives the reviewed context and can propose typed operations. Its responses go back through the application's authorization checks. The same separation applies to an external MCP client paired through the installed companion.

A proposal records its caller, target and native operation. The trusted desktop displays the exact SQL, identity and preconditions, records a one-time decision, and rechecks authority before execution. Uncertain writes remain unresolved until native reinspection determines the outcome. Provider credentials and database passwords stay in their native stores.

[Provider implementation](../../crates/ai-provider/src/lib.rs) · [Disclosure evidence](../verification/postgres-ai-context.md) · [Proposed index evidence](../verification/postgres-ai-index-review.md) · [External data change evidence](../verification/mcp-postgres-row-proposal.md)
