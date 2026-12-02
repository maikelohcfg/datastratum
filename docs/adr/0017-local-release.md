# ADR-017, ADR-019 and ADR-020 · Desktop distribution and qualification

The release unit comprises the desktop application, CLI, local MCP companion and the platform-specific DuckDB runtime. PostgreSQL backup utilities are discovered on the host. Windows uses NSIS, macOS uses a DMG and Linux uses distribution packages. A system WebView supplies the rendering runtime. The package build selects the same target triple for each executable and stages each build under a target-specific filename.

Every tested installer has its own SHA-256. Use the release qualification receipts to associate an operation, build, engine version and OS with the observed result. A cross-compile, Rosetta run or emulated Linux install carries its own description. Qualifying a native target requires running that artifact on that target. Public distribution requires a maintainer-controlled signing identity and, for the macOS public channel, notarization. Local candidate builds are suitable for technical evaluation. Distribution of automatic updates requires an independently verified signed update channel.

Rust owns sessions, policy, typed values and execution. Platform integration supplies windowing, selectors and native credential protection. Additional clients can reuse those services through explicit interfaces, with their own authentication and deployment decisions.

[Package builder](../../scripts/tauri.mjs) · [Platform verification](../verification/release-candidate.md) · [Qualification runner](../../scripts/release/qualify.py) · [Security policy](../../SECURITY.md)
