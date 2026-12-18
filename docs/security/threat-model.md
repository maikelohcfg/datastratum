# Threat model

DataStratum's native process owns credential references, database sessions and every effect on a database. The page in the desktop window is trusted for decisions. One capability, `main-shell`, lets it call the app's commands for every engine: applying schema designs and migrations, restoring backups, running transfers, granting MCP access, deciding MCP requests, trusting plugins and sending AI requests. Every review and approval is decided in that page.

The control that keeps this safe is the strict content policy. The page loads only the app's own code: no inline or evaluated script, no objects, frames or form targets. Database text, server errors and AI replies are shown as text, never as markup. Native code still checks the calling window and the connection, session, ownership and limits of each command, and passwords are typed only into native windows. Script running in the page could approve on your behalf, so a change that weakens the content policy or renders untrusted text as markup is a security change.

Treat database text, exported files, workspaces, plugin packages and provider output as untrusted. The separate environment launcher requires an explicit startup flag.

## Who is the local attacker

- **Another program running as you.** In scope for MCP pairing, grants and requests: such a program must not get database access without your decision in DataStratum. Out of scope for the credential store on Linux and Windows: the operating system lets any program of the same user read those items (see below).
- **Another account on the same computer.** In scope. It must not read your profiles or credentials, or change programs DataStratum starts, except through the known PATH lookup for `ssh` on Windows ([known limits](../verification/limits.md#connections-and-sessions)).
- **Someone with administrator rights on your computer.** Out of scope.

| Boundary | Required control and verification |
|---|---|
| Page to native process | The page decides; Rust validates the calling window, connection, session, resource ownership and limits of every command. Keep the content policy strict and secret entry and resolution native. Test malformed input and cross-session requests. |
| Client to database | Use native TLS validation and verified SSH host keys by default. Plain text is an explicit per-profile choice by the operator, and the connection form labels it as unencrypted. Check connection failure, clean cancellation, native error codes and uncertain write outcomes. |
| Profile to credential | Bind credentials to the logical host, port, database, database user, storage choice and optional SSH route. A session override expires with the process. Creating a native item uses a durable reservation and a revision-checked adoption. Check an unconfirmed operation against the reserved item before retrying. |
| Saved profile to live session | Recheck the saved revision when connecting, reading the current target and paging metadata. If another window changes it, close that session and require the user to reopen a profile. |
| Database to display | Preserve exact types, page results by row and bytes, show native text as inert content. Test large single cells and wide rows. |
| Workspace and plugins | Explicitly resolve local references and user trust before execution. Use versioned definitions and private local storage. Native executable plugins require explicit trust. |
| AI and MCP | Bind each grant to one client and one open database session. A grant lasts 15 minutes, 1 hour, 8 hours or the session, or until revoked when you remember an assistant that proves its own signing key; remembered access lets that assistant return without pairing. An assistant that signs in over the optional local HTTP address can be trusted for a session, for 24 hours or until revoked; trust lets it open sessions without a code and never gives it a database. You approve a request once or for the session. Some navigation and draft requests inside an existing grant open automatically, and a SQL grant can release results automatically within its limits. Return bounded, authorized data. Test stale approvals, denial, revocation and restart behavior. |
| Supply chain and release | Pin dependencies and CI actions, audit licenses and advisories, and record checksums for every tested installer. Signed builds are not produced yet. |

Store only redacted operation metadata in routine diagnostics. Treat SQL, parameter values, database rows and connection URIs as sensitive. The [verification guide](../verification/README.md) records which controls have been exercised so far.

## Restricted SELECT

Elevated identities run only the positive SELECT grammar described in [ADR-021](../adr/0021-restricted-read-service.md#restricted-select-for-elevated-identities). The server must read the submitted text the same way as the grammar.

- MySQL and MariaDB connections set and confirm the utf8mb4 client character set when they open, and restricted reads again before any submitted text is sent, because a server can force a multibyte client character set in which a quote or backtick becomes part of a character.
- PostgreSQL locks every table of a statement before checking any, checks them in one snapshot and confirms after planning that the plan used the same unchanged tables. The owner of an approved table can still add an index or statistics expression, or rename a schema, in the round trip between the check and planning. Planning then runs the owner's function as the login before the result is withheld. Under a superuser login, or one with `pg_execute_server_program`, `pg_write_server_files` or `pg_read_server_files`, that function could run commands on the database server and read or write its files, so such a login reads a table only if it has no parent table and no role without superuser owns the table or its schema, or is a member of their owners; other tables are refused. Under other elevated logins the owner can read what the login can read and disclose it. Grant elevated SQL only over tables whose owners are trusted as much as the login.
- PostgreSQL accepts a qualified name only for an existing column of a table in the statement, because `t.row_to_json` would call `row_to_json(t)`.

## Remaining risks

These are known and accepted for 0.1.0. [Known limits](../verification/limits.md) lists the smaller ones.

- **Pairing proves a process you can see, not which program it is.** The assistant's name is reported by the assistant itself, and the six-digit code is shown by the process that asks. Another program running as you can ask in Codex's name. Approve only a request you expect, from an assistant you have just used.
- **A sign-in name is not proof of identity.** An app that asks to sign in chooses its own name. Trust belongs to that one sign-in and its tokens, never to the name. Approve only a sign-in you just started. Any program running as you can read the tokens the trusted app stores and connect as that app. It still gets only the databases you share with its session.
- **The sign-in port can be taken while DataStratum is closed.** Another account on the same computer can then receive a trusted assistant's requests and tokens and return false results to it. It cannot use the tokens with DataStratum, which refuses connections from other accounts. Assistant sign-in is off by default; keep it off on shared computers. [ADR-027](../adr/0027-trusted-assistants.md#threat-analysis)
- **Same-user access to stored credentials.** On Linux (Secret Service) and Windows (Credential Manager), any program running as you can read DataStratum's stored passwords. Choose **This session only** when that matters.
- **Database content can steer an assistant.** Text in rows, comments or names can carry instructions that an assistant follows. DataStratum limits what an assistant can reach, not what it does with what it reads.
- **Data leaves the device** through MCP clients and AI providers. A released result or a sent request goes to the assistant and on to its model provider, under that provider's terms.
- **Trusted native plugins run unsandboxed.** After you trust a plugin, it runs as you with an empty environment, and nothing else limits it.
- **PostgreSQL grant caveats** ([ADR 0021](../adr/0021-restricted-read-service.md)). A client's SQL can cancel or terminate the login's own other sessions, including your editor sessions on the same connection. Under an elevated login, a table's owner can run code with the login's rights while a query is planned. So under an administrator login, or one with server file rights, DataStratum reads only tables that no ordinary user controls (see [Restricted SELECT](#restricted-select) above). Grant elevated SQL only over tables whose owners you trust as much as the login.
