# DataStratum contributor instructions

Read the [foundation](docs/foundation.md), [engineering directive](docs/engineering-directive.md) and [implementation plan](docs/implementation-plan.md) before changing shared behavior. The plan defines milestone scope, work ownership and acceptance.

- Rust owns database connections, native credentials, authorization and execution. Keep the shared core portable. Generate frontend contracts from their Rust definitions.
- Preserve engine-native types and error codes. Bound results by row and byte counts. Bind work to a specific connection and session. Report uncertain outcomes and use explicit verification before a write can be retried.
- Use disposable, project-owned fixtures for database integration. The development instructions identify the local endpoints. Keep secrets, database outputs and generated fixture state out of version control.
- The maintainer delegated routine visual decisions on December 2, 2026. The dedicated design agent reviews new surfaces against the Cobalt workbench and can proceed directly to implementation. Keep runtime decisions for credentials, trust, database effects and external disclosures under the operator’s control.
- Give parallel agents disjoint write ownership. The coordinator integrates root manifests, shared contracts, lockfiles and evidence. Use independent review for execution, data integrity and credential handling.
- Exercise a feature through its actual entry point. Record the OS/architecture, fixture version and what ran. Group affected checks into one integration run and build each release package once after the shared code settles. Reuse applicable fixture evidence and rerun the smallest failed case. A configured CI job earns platform evidence when that job has run successfully.
