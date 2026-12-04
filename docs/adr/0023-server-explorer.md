# ADR-023 · Saved servers and database targets

**Decision.** The desktop has one Explorer per workbench window. A saved profile describes the server, login, route, encryption and an optional initial database. Connecting or expanding a server lists metadata. Opening a document binds that document to a particular database target. A separate workbench window is an explicit user action.

## Session ownership

Keep the explicit native workspace and session checks introduced in ADR-022. The selected Explorer node chooses the target for new work. An existing editor, collection cursor, pending change, or transaction retains its native target. Commands that act on a document carry that target even while the user browses another server. Background grants and saved jobs must resolve to the database for which they were issued. Listing database names does not reserve a session for each result.

A mutable connection-wide current database would let a navigation action redirect concurrent work. A separate visible workbench per database would preserve isolation but make users switch workbenches to browse one server. Database-scoped native sessions allow a single document strip to display work from several databases safely.

## Transport and credentials

Verified TLS is the default for saved network profiles. An operator can select plain text explicitly. Both Test and Connect use the selected transport and report failures directly. An SSH route is independent of the database transport. A profile can omit its password when the protocol allows it. SQL protocols that need a username still receive that username. MongoDB and standalone Redis or Valkey can omit authentication entirely.

One server login serves every database the account can access, including on profiles saved by earlier versions. The login stays tied to the engine, endpoint, account, route and encryption settings. For MongoDB, the original authentication database also stays fixed when the user opens another database.

## Verification

Exercise the migration with existing saved revisions and credentials. Use databases with matching object names and distinct data to check routing. Exercise discovery with a restricted login, explicit database entry, simultaneous documents, disconnect and secondary-window ownership. Run connection checks for explicit plain text, verified TLS and supported authentication choices.
