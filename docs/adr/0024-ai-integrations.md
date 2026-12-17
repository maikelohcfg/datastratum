# ADR-024 · Desktop AI integrations and database access

[ADR-025](0025-assistant-grant-lifetime.md) updates the original duration, reconnect, account eligibility and future SQL release rules below.

## Decision

A local assistant first pairs with DataStratum. A person then chooses which database to share, what the assistant may do, and for how long. The native desktop remains the authority for database connections, assistant access and release of results. An installed server entry, a confirmed pairing and a database grant are three independent states. The workbench presents each one separately.

Use the authenticated companion from [ADR-011](0011-external-mcp-pairing.md). Only a successful `get_session_context` handoff on the current paired socket counts toward verification. A bridge can connect with no database permissions. The response then describes how to request access without listing any saved profiles or server names.

## Local setup

The desktop derives the command and argument vector from its installed companion and private state directory. The renderer can request a preview for a supported client. The host chooses the destination and returns the DataStratum entry, the file name and the proposed action. It keeps other entries and their contents private. Only a fresh, explicitly confirmed preview permits an edit. Reject conflicting settings, ambiguous paths and changes since review. Do not execute the displayed setup command. Removing an entry affects future launches. Revocation handles current access.

## Database identity

The database selector follows [ADR-023](0023-server-explorer.md). Selecting a saved server and a database can open the required native workspace from the access workflow. Changing Explorer selection cannot redirect a grant. Bind the review to a window, client, bridge session, exact workspace and database session, profile revision and authority where applicable, and the capabilities the operator chose. Database shares last 15 or 60 minutes. Require fresh consent for a replacement session and for any scope outside the approved selection.

### Server database sets

One paired session can hold independent grants and several sets across saved connections. **Selected** names exact databases and can include an explicitly chosen system database. **All current** freezes the reviewed list of visible user databases. **All current and future** requires an additional decision to authorize newly visible user databases. Each set shares one deadline, default permissions and optional exceptions for current members. Each database has its own handle and, when approved, a separate SQL grant. The application refuses overlapping database shares on the same saved connection in a session.

The native host binds the saved server session and checks a complete inventory before review. It rechecks the members, server identity and eligible membership at consent. A failed check or failed audit transaction publishes no new grants. Member readers address a specific database on that server without opening a workspace per database. The approval handoff can open a sibling workspace only for the reviewed target. SQLite keeps the independent file-handle workflow.

An accepted navigation or draft request for a set member authorizes one handoff. Once the destination is open, the native host checks the original request digest, deadline, grant, set and bridge again. It verifies the destination's ownership, profile revision, session, native server, login and database identity against the reviewed member. The handoff fails if these checks disagree, including when an existing database workspace is reused. Polling the inbox does not authorize a handoff. The assistant's decision receipt can outlive the handoff and cannot replay it.

Server evidence depends on the engine. PostgreSQL and SQL Server check native database identity in addition to the name. MySQL, MariaDB and MongoDB check exact names under a verified server and account. Redis and Valkey bind logical database numbers. Name-based engines cannot distinguish a replacement under the same name between observations. A missing or retired member stays excluded from future expansion. Removing SQL alone preserves other approved operations without letting automatic refresh grant SQL again.

Only a future set can expand. A desktop refresh or the first unfiltered page of session or database discovery rechecks eligible membership. New grants use the original deadline and defaults. Future SQL requires inspection of a current reader, matching login and role, fresh eligibility checks, and manual result review. Failed expansion leaves an operator notice. A revoked or expired set cannot publish an in-flight refresh. The host limits each session to eight sets and 256 database shares, rejects incomplete server inventories beyond 1,024 names or 256 KiB, and stops expansion at 1,024 exclusions.

For each disclosure, check the requested operation and native identity. Recheck the live binding at handoff. Cancel connected work on revocation, expiry or disconnect and withhold undelivered results. A request already handed to a client cannot be recalled. The legacy reconnect option for exact PostgreSQL metadata keeps its original limits. New database shares never inherit reconnect authority.

## Separate kinds of permission

Store a three-way decision per operation family on each guided grant. Rust requires the capability list to agree with those decisions. Execution and estimates have distinct decisions under the SQL capability. Legacy guided grants keep their original reviewed behavior. The desktop must show result disclosure separately from execution consent.

For an interactive read, hold the request in memory before running it. Bind the decision to the session, ordered grant IDs, tool, argument digest and expiry. Consume a one-time decision on the identical call. Only an operator can extend that exact tool to other arguments for the same live grants. Keep the normal bounds, native role checks and final disclosure checks. Pausing invalidates pending approvals, temporary permissions and in-flight authority. Resuming never extends the original grant.

An automatic handoff can reuse a live database in the owning window. Opening a new database requires an operator decision. Recheck the destination and consume the one-use handoff before opening the document. Never run a draft automatically.

Named preferences capture a validated, bounded selection of live grants as settings in the local store. Never persist credentials, executable approvals, grant handles or tool promotions in a profile. Check the saved connection revision and inspect every target again before the operator confirms the batch. A batch can partially succeed and must report that possibility without replaying a grant.

- Catalog reads use typed native operations with bounded pages and bounded response bytes. Share exact namespace, name and kind where an object list was selected. Exclude relationships to out-of-scope endpoints. Treat object names and database descriptions as untrusted data. Show structural definitions with their limitations. Do not expose view bodies, credentials, sample rows or raw monitoring statements through catalog access.
- SQL uses [ADR-021](0021-restricted-read-service.md) with independent role inspection, row, byte and time limits, and review before release by default. The selected database is the initial database for that session. A login may be able to read additional databases. Never present a catalog allowlist as a query sandbox. Restrict the database login itself. Production access and automatic result release each need an explicit operator decision.
- Monitoring is an additional choice. Offer only the metrics that the native driver supplies. A missing permission or unsupported server feature must remain distinguishable from an empty result.
- Navigation and SQL drafts create expiring requests in the desktop. Bind a decision to the original request digest, exact client, target and session. A positive decision opens the reviewed target or an unsent editor. It cannot execute the draft. A proposal may describe changes to many rows. The person reviewing it remains responsible for inspecting all SQL and deciding whether to run it.
- Only the separate guarded PostgreSQL staging flow can request execution of its sealed cell replacement. Preserve its one-use decision, exact replacement, writer restrictions, durable job receipt and explicit verification after an unknown outcome. A free-form draft never becomes an executable approval.

## Discoverability and audit

Keep session discovery, structured catalog access, query results and requests separate in the wire protocol. Use opaque handles issued to the requesting session. Expose only authorized operations for each target. Preserve the exact payloads and delivery receipts of previously reviewed responses. Include actionable recovery guidance without returning connection strings or native diagnostic text to the assistant.

One inbox poll per visible workbench window reports pairing, pending results and requests. It includes no raw SQL, proposed values or result pages. The operator can open one review explicitly. Record the operation, outcome and identifiers needed for audit. Keep assistant text, credentials and database values out of these events.

## Verification

Use the installed companion with disposable client homes. Exercise pairing without access, approved discovery, attempts outside the selected scope, multiple databases with matching names, expiry, revocation during work, disconnect and stale reviews. Test each driver with the pinned fixture appropriate to its capabilities. Check manually edited client settings remain intact. Confirm the UI opens a draft in its original workspace without modifying another editor or starting execution.
