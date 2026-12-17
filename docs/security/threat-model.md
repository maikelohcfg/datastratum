# Initial threat model

DataStratum’s trusted native process owns credential references and database sessions. The local workbench WebView can submit nonsecret PostgreSQL profile fields, request an owned native credential prompt, test a verified route, connect a saved revision, disconnect a specific session and page its schema. Treat database-provided text, exported files, workspaces and provider output as untrusted. The separate environment launcher requires an explicit startup flag.

| Boundary | Required control and verification |
|---|---|
| WebView to native process | Expose narrowly scoped commands and validate connection, session, resource ownership and limits in Rust. Keep secret entry and resolution native. Test malformed input and cross-session requests. |
| Client to database | Use native TLS validation and verified SSH host keys by default. Plain text is an explicit per-profile choice by the operator, and the connection form labels it as unencrypted. Check connection failure, clean cancellation, native error codes and uncertain write outcomes. |
| Profile to credential | Bind credentials to the logical host, port, database, database user, storage choice and optional SSH route. A session override expires with the process. Creating a native item uses a durable reservation and a revision-checked adoption. Check an unconfirmed operation against the reserved item before retrying. |
| Saved profile to live session | Recheck the saved revision when connecting, reading the current target and paging metadata. If another window changes it, close that session and require the user to reopen a profile. |
| Database to display | Preserve exact types, page results by row and bytes, show native text as inert content. Test large single cells and wide rows. |
| Workspace and plugins | Explicitly resolve local references and user trust before execution. Use versioned definitions and private local storage. Native executable plugins require explicit trust. |
| AI and MCP | Use restricted, separate sessions, expiring per-client grants and exact single-use approvals. Return bounded, authorized data. Test stale approvals, denial and restart behavior. |
| Supply chain and release | Pin dependencies and CI actions, audit licenses and advisories, and record checksums for every tested installer. Signed builds are not produced yet. |

Store only redacted operation metadata in routine diagnostics. Treat SQL, parameter values, database rows and connection URIs as sensitive. The [verification guide](../verification/README.md) records which controls have been exercised so far.
