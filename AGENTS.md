# DataStratum contributor instructions

Read the [foundation](docs/foundation.md), [engineering directive](docs/engineering-directive.md) and [implementation plan](docs/implementation-plan.md) before changing shared behavior. The plan defines milestone scope, work ownership and acceptance.

- Rust owns database connections, native credentials, authorization and execution. Keep the shared core portable. Generate frontend contracts from their Rust definitions.
- Preserve engine-native types and error codes. Bound results by row and byte counts. Bind work to a specific connection and session. Report uncertain outcomes and use explicit verification before a write can be retried.
- Use disposable, project-owned fixtures for database integration. The development instructions identify the local endpoints. Keep secrets, database outputs and generated fixture state out of version control.
- The maintainer reviews every product-facing visual concept with the dedicated design agent. Record the explicitly approved revision before implementing that concept. A native packaging smoke can use an empty WebView.
- Give parallel agents disjoint write ownership. The coordinator integrates root manifests, shared contracts, lockfiles and evidence. Use independent review for execution, data integrity and credential handling.
- Exercise a feature through its actual entry point. Record the OS/architecture, fixture version and what ran. A configured CI job earns platform evidence when that job has run successfully.
