## Summary

<!-- What changes for users or contributors, and why. Link the issue: "Closes #123". -->

## Scope

- Engines and versions affected:
- Entry point exercised (desktop, CLI, MCP companion, plugin):
- Fixture profile and seed used:
- Operating system and architecture:

## Checks run

<!-- Tick what you ran. Say what you could not run and why. See CONTRIBUTING.md. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo clippy --locked --workspace --exclude datastratum-desktop --exclude datastratum-desktop-native --all-targets --all-features -- -D warnings`
- [ ] `cargo test --locked --workspace --exclude datastratum-desktop --exclude datastratum-desktop-native`
- [ ] Desktop host tests (`cargo test --locked -p datastratum-desktop --bin datastratum-desktop`)
- [ ] Credential dialog and SSH tunnel tests (`cargo test --locked -p datastratum-desktop-native`)
- [ ] `cargo run --locked -p datastratum-core --example bindings -- --check`
- [ ] `cargo run --locked -p datastratum-sqlserver --example bindings -- --check`
- [ ] `pnpm desktop:build`
- [ ] Fixture tests for the affected engines (`python3 scripts/fixtures/manage.py exec ... -- cargo test ... -- --ignored`)
- [ ] Browser tests for affected workbench flows (`pnpm desktop:test <group>`)
- [ ] [First-use walkthrough](../docs/getting-started.md) for desktop changes, including keyboard navigation and canceling a change

## Checklist

- [ ] Every commit is signed off (`git commit -s`) under the [Developer Certificate of Origin](https://developercertificate.org/).
- [ ] Generated TypeScript contracts are regenerated and committed if a Rust contract changed.
- [ ] `licenses/THIRD-PARTY-RUST.txt` is regenerated (`python3 scripts/release/licenses.py`) if a Rust dependency changed.
- [ ] User documentation and `CHANGELOG.md` (under **Unreleased**) are updated for user-visible changes.
- [ ] Native types, native error codes, row/byte bounds and session ownership are preserved.
- [ ] Uncertain write outcomes are reported, not retried automatically.
- [ ] No credentials, real data, database outputs or generated fixture state are included.
- [ ] Known limitations are stated below.

## Known limitations

<!-- What this change does not cover yet. -->
