# ADR-026 · A disposable first database

## Context

Opening a server requires a database, a connection method and often a login. People evaluating the desktop should be able to find, filter and change a row before providing any of these. They need the same behavior they will see after opening their own table.

## Decision

**Try a sample database** requests a new SQLite session from the desktop host. The request contains an identifier. Rust chooses the data and location, seeds a small shop with fictional customers and orders, then opens the file through the SQLite driver. The host marks the receipt as a sample and omits its path. The renderer uses the same catalog, grid, change review, diagram and SQL editor as a regular file.

Retrying the same request while the sample is open returns that session. After disconnect, reusing that request cannot create another database. A new request starts over. A regular file named `shop.sqlite` stays a regular file. Sample sessions are excluded from transfer endpoints on both sides of the desktop bridge.

The session owns a private temporary directory and the identity of the file it created. After its tabs and file handles close, the host checks the identity before removing that file and the empty directory. It avoids recursively removing other contents. If cleanup cannot be confirmed, the user sees an error. A crash can leave temporary data on disk. Use fictional data only.

## Alternatives and consequences

A renderer-only mock would miss permission failures, foreign keys, transaction behavior and native keyboard issues. A purely in-memory database would require a separate solution for the independent SQLite handles used by the workbench. The temporary file adds cleanup responsibilities and exercises the real workflow without setting up a server.

## Verification

Run the [desktop checks](../verification/desktop-usability.md). Host tests cover repeated admission, cleanup after failed initialization, ordinary file isolation, transfer exclusion and database reads and writes. The native walkthrough checks the selected row independently before and after explicit approval.
