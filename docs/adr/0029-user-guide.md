# ADR-029 · Help for the active workbench

## Context

People need to find the action that applies to the current engine, including inside a modal or after a connection failure. The app can display database identifiers, data and errors that must stay on the device. Online documentation has its own release cadence and network boundary.

## Decision

The workbench displays a local help dialog from **Help**, the command palette, the native menu or **F1**. The dialog shows a topic, short steps and a public address. The active dialog, open panels and visible workspace supply topic identifiers. Hidden workspaces are excluded. The app never builds a search query from the selected text, credentials, data or an error.

**Open guide in browser** is the only help action that asks the host to launch a browser. The WebView sends a topic identifier through the existing workbench command gate. Rust looks up a bundled path in the [same catalog](../../apps/desktop/src/help-topics.json), adds the fixed project Pages origin and invokes the operating system URL handler. On macOS the opener starts with an empty environment. Linux passes a filtered GIO launch context. Windows calls the shell in a short-lived helper with an allowlist of system directories. These paths keep connection credentials from the launcher's environment out of the browser. A failed launch leaves a selectable URL. No background page, preview, credential, database read or write is required.

The [public guide](../maintaining-the-guide.md) is static. Its full-text search and screenshot viewer run in the browser. Published releases build from their tag, with earlier Markdown available through version links.

## Alternatives and consequences

A general URL opener would let a compromised page choose an arbitrary destination. An embedded website would load remote content inside a workbench and depend on connectivity even for first steps. Shipping every screenshot with each installer would duplicate the site assets. This approach keeps first steps local and requires a working browser and network for the complete guide. A public page request tells the hosting provider which page was requested. Older app versions depend on stable paths and heading IDs.

## Verification

The native tests exercise the allowed destinations and reject unknown identifiers. Workbench tests cover topic selection, closing help over drafts, focus, narrow windows and explicit launch failure. The site validator checks each compiled help target including fragments against the rendered HTML. See [the verification record](../verification/user-guide.md).
