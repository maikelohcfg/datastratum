# External MCP pairing and grants

The approved desktop workflow pairs an external STDIO session and permits one bounded PostgreSQL tool. Open **External clients** from the disconnected or PostgreSQL Explorer. The desktop supplies the installed executable and its argument list. A successful pairing starts with zero database access. The human grant identifies one saved connection revision, database, native role, table, one to three column definitions and an expiry. Other engines and row queries have separate capability requirements. [Desktop walkthrough](../../apps/desktop/README.md#pair-an-external-mcp-client) · [Architecture decision](../adr/0011-external-mcp-pairing.md)

## Real client and database

On macOS arm64, stock Codex CLI 0.159.2 opened a STDIO connection using an isolated client configuration. Its standard MCP inventory discovered `describe_object`. The test used the app-server tool-call API in an ephemeral chat, with a loopback-only model configuration. It submitted zero model prompts. The companion presented the code in its own AppKit window and the native command harness confirmed the same request in DataStratum.

The client received denials before pairing, after pairing alone, for an excluded column, for another schema’s identically named table and after revocation. With the reviewed grant in force it received precisely the native definitions of `public.orders.id` and `public.orders.placed_at` from PostgreSQL 16.16 over verified TLS. The dedicated role had column-level REFERENCES privileges and zero row-reading rights. Two source table hashes matched before and after the exercise. This macOS database run used normal desktop commands and a WebView test harness with a fixture-only CA. [Third-party client harness](../../scripts/mcp_codex_acceptance.py) · [Native commands exercised](../../apps/desktop/src-tauri/src/mcp_integration.rs)

Separate native fixture checks held a result after the first catalog read. Revoking the grant, removing a column privilege or replacing a table with an identically shaped table each prevented delivery. A simulated lost audit receipt after the authenticated handoff preserved the successful dispatch outcome. The activity store records UTC, the grant and operation IDs, an opaque saved profile ID and revision, the action and the column count. Local account protection applies to the registration store. The disclosure boundary is the native handoff to the authenticated bridge. An external client may retain delivered metadata. [Held-result fixture](../../scripts/mcp_held_privilege.py) · [Wire and delivery contract](../../crates/mcp-bridge/README.md)

Five companion tests ran on macOS, including a real STDIO process, client-held Ed25519 proof, replay rejection, cancellation and the closed-desktop response. The capacity test filled 32 connections and verified that retiring idle peers made room for a fresh session. The browser tests exercised the production React build with an instrumented native interface at seven viewport sizes. [Companion tests](../../crates/mcp-bridge/tests/stdio.rs) · [Browser cases](../../apps/desktop/tests/mcp-clients-browser.mjs)

## Reconnect after restart

A cooperating client held an Ed25519 key outside the bridge. Four macOS native host processes exercised the real companion, private grant store and disposable PostgreSQL database. After restarting the host, an unsigned client using the same label received a denial. Fresh proof of the registered key resumed the original grant with the same deadline. The client could read the approved column only after the original saved profile was reopened and its session-only credential re-entered. Revoking the registration also prevented another signed session from recovering it after a second host restart. An isolated copy of the grant store with the deadline moved into the past exercised expiry. The fixture’s source hashes matched. [Restart fixture](../../scripts/mcp_reconnect_acceptance.py)

The desktop uses the shorter remaining time from the wall and monotonic clocks. A change of boot identity invalidates the saved deadline. When a stable OS boot identity is unavailable, as in the current Windows implementation, an application restart expires the saved grant.

## Installed packages

The reviewed product sources are at local revision `2b97a2b`. Subsequent commits added test-only code and qualification evidence.

| Package | Bytes | SHA-256 |
| --- | ---: | --- |
| macOS arm64 DMG | 58,307,431 | `842b7c6882dab73f24b2194541dbbce6caec9fa424ba7d91e85ed2fde553aaaf` |
| Debian AMD64 DEB | 49,679,428 | `1eb6363ca260e8ba523601efa7655167fdaba85897ce4e26fcccf5037f13e685` |
| Windows AMD64 NSIS | 24,082,898 | `9cbcc934e79726d6e2080f6c8c22b9b58237f81a7f83f02b051c0ceb6f509afb` |

On macOS 27.2.1 arm64, the fixture mounted the DMG read-only and launched its workbench through Launch Services. Stock Codex used the displayed path to the companion in that same bundle. Accessibility drove the separate native code window, desktop pairing and revocation. The client was denied access before any metadata grant. [Mounted workbench](mcp-pairing-macos.png) · [macOS walkthrough](../../scripts/macos_mcp_desktop.py)

The Debian AMD64 fixture installed the DEB and drove the packaged WebKitGTK workbench through pairing, granting selected column definitions, reading them through the bundled STDIO companion, revocation and the closed-desktop response. This ran under Linux AMD64 emulation on the macOS arm64 host. [Installed workbench](mcp-pairing-debian.png) · [Debian walkthrough](../../scripts/mcp_desktop_acceptance.py)

The Windows cross-build produced the desktop and companion as AMD64 PE executables in the same installer directory. Extraction checked all six new desktop command permissions and verified the companion payload against the staged binary.

The local Rust workspace ran 333 tests successfully with 134 fixture-dependent or environment-specific tests ignored by that command. The separate live checks above ran selected fixture tests. Both workspace Clippy and fixture-enabled desktop Clippy passed with warnings denied. The first parallel regression run encountered a lock shared between existing private fixture-key tests. The complete serial run passed.

## Remaining M5 acceptance

This release step covers the external PostgreSQL metadata grant. Schema comparison, opening an AI change proposal in DataStratum and trusted write approval remain separate milestone criteria. Native Windows installation, named-pipe peer verification and the Windows pairing window require a Windows runtime.
