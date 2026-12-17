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

## Restricted SELECT

Elevated identities run only the positive SELECT grammar described in [ADR-021](../adr/0021-restricted-read-service.md#restricted-select-for-elevated-identities). The server must read the submitted text the same way as the grammar.

- MySQL and MariaDB connections set and confirm the utf8mb4 client character set when they open, and restricted reads again before any submitted text is sent, because a server can force a multibyte client character set in which a quote or backtick becomes part of a character.
- PostgreSQL locks every table of a statement before checking any, checks them in one snapshot and confirms after planning that the plan used the same unchanged tables. The owner of an approved table can still add an index or statistics expression, or rename a schema, in the round trip between the check and planning. Planning then runs the owner's function as the login before the result is withheld. Under a superuser login, or one with `pg_execute_server_program`, `pg_write_server_files` or `pg_read_server_files`, that function could run commands on the database server and read or write its files, so such a login reads a table only if it has no parent table and no role without superuser owns the table or its schema, or is a member of their owners; other tables are refused. Under other elevated logins the owner can read what the login can read and disclose it. Grant elevated SQL only over tables whose owners are trusted as much as the login.
- PostgreSQL accepts a qualified name only for an existing column of a table in the statement, because `t.row_to_json` would call `row_to_json(t)`.
