# ADR-001–003 · Local desktop and shared core

**Status** Adopted for the POC. **Owner** Coordinating engineer.

Users connect to databases from their own machines. A desktop-owned native process can keep credentials and database sockets outside the WebView and serve interactive approvals locally. The CLI will call the same Rust application services with its own explicit lifecycle. An external MCP executable will pair with a running desktop over authenticated local IPC.

The platform-neutral Cargo crates contain value contracts, native adapters and result storage. The Tauri host owns packages, windows and application IPC. React receives generated TypeScript types. An empty bundled window reporting React readiness establishes a package verification path before product concepts are approved. A mandatory application server would introduce a deployment and credential boundary beyond the local-first requirements.

Verify native packages by launching the packaged payload and observing the WebView-to-Rust signal. Exercise core behavior directly through fixture-backed tests. [Platforms and performance](../verification/release-candidate.md) records which OS/architecture combinations have been observed.
