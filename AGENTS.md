# Instructions for AI coding agents

This file is for AI coding agents working in the DataStratum repository. Human contributors should start with [CONTRIBUTING.md](CONTRIBUTING.md); the rules below apply to everyone, and the person who directs the agent remains responsible for its changes and their DCO sign-off.

Read the [architecture overview](docs/architecture.md), [foundation](docs/foundation.md), [engineering directive](docs/engineering-directive.md) and [implementation plan](docs/implementation-plan.md) before changing shared behavior. The plan defines milestone scope and acceptance. Read the [driver development guide](docs/driver-development.md) before changing an engine crate.

- Rust owns database connections, native credentials, authorization and execution. Keep the shared core portable. Generate frontend contracts from their Rust definitions.
- Preserve engine-native types and error codes. Bound results by row and byte counts. Bind work to a specific connection and session. Report uncertain outcomes and use explicit verification before a write can be retried.
- Use disposable, project-owned fixtures for database integration. The [fixture guide](fixtures/README.md) identifies the local endpoints. Keep secrets, database outputs and generated fixture state out of version control.
- Follow the [design guidelines](docs/design-guidelines.md) and the existing Cobalt interface for new surfaces. Keep runtime decisions for credentials, trust, database effects and external disclosures under the operator’s control: never add a path that applies a database change, resolves a credential or discloses data without an explicit decision by the person running DataStratum.
- When several agents work in parallel, give each disjoint write ownership. One integrator handles root manifests, shared contracts, lockfiles and evidence. Changes to execution, data integrity and credential handling need review by someone other than their author.
- Exercise a feature through its actual entry point. Record the OS/architecture, fixture version and what ran. Group affected checks into one integration run and build each release package once after the shared code settles. Reuse applicable fixture evidence and rerun the smallest failed case. A configured CI job earns platform evidence when that job has run successfully.
- When fixing shared behavior, check the equivalent workflow on every applicable engine and record native differences and test coverage.
- Run the checks listed in [CONTRIBUTING.md](CONTRIBUTING.md#run-the-checks) that your change affects, and say which ones you could not run. Do not claim a workflow works on a platform, engine or version you did not exercise.
