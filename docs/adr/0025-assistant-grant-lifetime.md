# ADR-025 · Assistant grant duration and reviewed SQL accounts

Accepted December 16, 2026. This decision amends [ADR-021](0021-restricted-read-service.md) and [ADR-024](0024-ai-integrations.md) for the external MCP client.

## Decision

The operator chooses how long a database approval lasts, which operations require an interruption and how SQL results may leave the desktop. The review shows the observed login, actual database scope and result policy next to the action that grants access. Pairing, remembering a preference and granting database access remain separate decisions. Only the desktop host can issue or replace a grant.

| Choice | When live access ends | After a new bridge connects |
| --- | --- | --- |
| 15 minutes, 1 hour or 8 hours | First of expiry, disconnect, loss of native authority or revocation | Review again |
| No time limit for this session | Disconnect, loss of native authority or revocation | Review again |
| Until revoked | The same live-session conditions apply | A verified signing client can receive new handles after native validation |

Numbers on the existing `minutes` field retain their original unit. The only untimed values are `session` and `persistent`. Discovery uses `duration` and a nullable `expiresAt`. A zero, omitted or unrecognized duration never creates indefinite authority. Both elapsed and wall time constrain timed access. Untimed approvals carry an explicit in-memory flag which cannot be recovered by deserializing a legacy deadline.

An operator can change duration on an active grant. A new timed interval runs from the save. A database set shares one duration, and its SQL handles follow it. A duration change never upgrades another operation or extends an outstanding result's existing retention deadline. A whole-permission edit uses a fresh native review. The existing access remains until the replacement has passed the identity, revision, overlap and audit checks. Retire its in-flight requests and old handles at publication. Cancellation or a failed edit leaves the original in place.

## Pairing on demand

Added December 16, 2026. Each assistant conversation starts its own companion process. Starting one, listing tools or negotiating capabilities never creates a pairing request, never opens a window and works without a running desktop. The companion connects lazily. `get_session_context` reports `authorization_required` with a next step and creates nothing. A protected call or `request_access` creates the process's single pending request and returns at once. Repeating any call reuses it.

A request carries no code. The code exists only after the operator chooses **Review request**, only in native desktop memory and in that exact companion's window, which it receives over its authenticated connection. While its request is pending the companion sends nothing on that connection, so the desktop can write window instructions and the outcome between replies without a second channel. The window does not take focus and closes on any outcome or disconnect. Closing it or dismissing the notice keeps the request. Only rejection ends it on purpose.

Bounds: 90 seconds for each shown code; three wrong codes and five shown codes for each request, however they interleave, after which it ends; ten minutes for an unreviewed request; 16 pending requests in total; one pending and three in the lifetime of each process. Reviewing again never restores attempts, and a review while a code is shown keeps that code. A rejected process cannot ask again, and other processes with the same client label are refused for one minute. A refused process gets one neutral answer, because the reason can concern other processes; the reason goes to the operator's activity. Labels are untrusted, so they only narrow or group requests and never grant access. A verified registered signing client still resumes without pairing.

## Signing keys, labels and the journal

A client signing key, and each signature's R value, must be a canonical Ed25519 encoding and not one of the eight points of small order. Otherwise a fixed public key could be "proven" without a private key. The handshake refuses such keys. A stored approval with such a key is withdrawn with an audit event when the desktop opens, so the client pairs and is reviewed again. Client labels also refuse bidirectional overrides and invisible characters.

A restored backup must not bring back access the operator revoked after it was taken: the assistant keeps its own key, so a restored remembered approval would let it resume. On macOS the approval store (`external-mcp`, with the journal) carries the Time Machine exclusion attribute, so such a restore loses approvals and assistants pair again. Other backup tools may ignore that attribute, and the guide tells the operator to review AI integrations after any restore. The journal is excluded with the approvals because they share one transactional store, so a Time Machine restore also loses the activity history. If the exclusion cannot be set, the store still opens and activity says so.

The audited assistant must not be able to rotate its own disclosures out of the journal. Journal rows stay for 30 days, within a 4 MiB cap for each journal, and the activity list reports how many rows retention removed. Routine repeated attempts and refusals keep a separate window of 16 rows, and repeated discovery (session context and catalog disclosures) a window of 64 rows, so neither can push other disclosures out; grant summaries still count discovery. The activity list shows up to 16 summaries: grants that still exist first, then those with disclosures. Every grant has one summary row with disclosures, rows, bytes and the first and last time. It stays while the grant or its registration exists, and is removed only after both have ended and its last activity is older than the retention age.

## Reconnection

Only a paired client proving possession of its own signing key can receive a remembered approval on a saved server connection. The client label, shared companion identity, process name and configuration file do not establish that proof. Stock clients without a signing key and standalone SQL or SQLite grants can use the session choice. The existing specialized one-shot workflows retain their individual approval and time limits.

Store the approved public key, client ID, saved profile and revision, window, database and server evidence, operation list, scope, limits, account summary, exclusions, pause state and failure budget in the private registration store. Keep credentials, statement text, result data and live session handles out of this record. Bound it to 256 registrations, 1 MiB each and 8 MiB total. A registration update and its authorization receipts share one transaction. A failed revocation disables use and queues a retry before further access. Never report a successful durable change until it has committed.

On first-page discovery, check for the original open target in the owning window. Coalesce concurrent discovery attempts. Process at most two restorations per session concurrently with a separate timeout for each. Let discovery return after eight seconds and give guidance if access is still unavailable. The operator can restore manually in a different window after closing the original. Ambiguous matches require operator action. Reuse only an established login for the current connection. Opening the saved profile or resolving a new secret requires its own decision.

Compare the native target and reviewed privileges again. Verify the approval is still current under the authority lock before publication. A changed key, stale revision, inaccessible database, different account, pause or missing production permission prevents activation. A changed registration invalidates a concurrent restore, including after pause and resume. An inactive approval remains visible and revocable. A new short grant cannot silently mask and later reveal overlapping remembered access.

Restore a selected or current set as a unit. Only an explicit future policy can include newly eligible user databases. Reinspect new SQL members and require the reviewed login and matching observed privileges. A database that joins later starts with manual result review, as ADR-024 requires, even when the policy releases results automatically for its reviewed members. Reviewing the policy again makes it a reviewed member and can allow automatic release for it. Revoking a member or its SQL permission records an exclusion. Removing production SQL permission narrows remembered approvals. The separate production opt-in is specific to the profile revision and must be renewed after a desktop restart.

Native proof depends on the engine. PostgreSQL and SQL Server can distinguish more database changes than a name alone. MySQL, MariaDB and MongoDB identify databases by name under a server and account. Redis and Valkey use the logical number and server identity. A database recreated between observations with the same name or number can look identical. The account comparison uses the engine's bounded observed privilege summary. It does not enumerate every possible native grant. Revoke access before repurposing a database, account or server.

## Read-only SQL

Warn about an administrator, a login with broader visibility, a write-capable account or additional roles. Make the elevated choice explicit in the grant action. Refuse an unverified or changed identity, an unapproved operation or an incomplete production opt-in. A user-selected privileged account may run supported queries. This choice grants no general write access.

The desktop rechecks the reviewed identity on a dedicated connection. The engine checks again inside a native read-only transaction on server engines. Elevated reads and estimated plans use `restrictedSelect`. The parser admits a bounded subset of SELECT and binds relation names before native preparation. It supports ordinary projections, comparisons, arithmetic, simple joins, grouping, `COUNT(*)`, ordering and integer limits. It excludes executable comments, arbitrary functions, casts, subqueries, set operations, CTEs, session administration and locking clauses.

- PostgreSQL resolves names through the reviewed session's search path, binds ordinary application heap tables and resolves operators through `pg_catalog`. Check types, policies, table dependencies and indexes under the relation lock. Refuse views, inherited parents and unsupported expressions.
- MySQL and MariaDB require ordinary InnoDB base tables in the exact reviewed database. Check table metadata and generated expressions before and after acquiring locks.
- Ordinary readers retain their existing native restrictions. On MySQL and MariaDB, those readers can have access beyond the SQL default database. The review states the distinction. SQLite rechecks the read-only file handle and presents its logical database as `main`.

Continue to enforce the statement caps, policy for execution, separate policy for releasing results, and final authority check before delivery. The default limits are 50 rows, 16 KiB and 10 seconds. Per-statement limits still apply when the grant has no clock expiry. Automatic release authorizes delivery within the selected limits. Review mode keeps results in memory for at most one hour, bounded by the grant. Neither option permits replaying an approval after reconnect. A draft still opens unsent and a staging change still needs its own one-time authorization.

## Alternatives and checks

A long fixed expiry still interrupts work and obscures what happens after a disconnect. Persisting a bearer token or matching a client by name would let a different process inherit access. Treating every privileged account like a regular reader would expand which data and operations a submitted statement could reach. The explicit duration, verified registration and narrower server query path address those problems independently.

Exercise the actual desktop commands, signed companion handshake and native engine fixtures. Check wrong keys, replacement races, elapsed time, production opt-in, pause, revocation during work, failed persistence, fresh handles, set exclusions and read-only behavior. See [verification](../verification/mcp-grant-lifecycle.md) for coverage and limits.
