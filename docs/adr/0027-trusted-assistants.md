# ADR-027 · Trusted assistants

Accepted by the architect December 16, 2026, with the amendments below. Merging requires an independent security review; see [Security review](#security-review). This decision amends [ADR-011](0011-external-mcp-pairing.md), [ADR-024](0024-ai-integrations.md) and [ADR-025](0025-assistant-grant-lifetime.md) for standard MCP clients that support authorization over Streamable HTTP.

## Context

Each conversation in a stock client starts a new STDIO companion with a fresh bridge key. The desktop cannot tell that process from any other process of the same OS user, so the operator pairs it again with a six-digit code. The signing-key extension of ADR-011 would let a client prove a lasting identity, but no stock client implements it. Remembered database approvals (ADR-025) are therefore unreachable for stock clients.

The maintainer approved trusted assistants on one condition: this part merges only after an independent security review passes it. The record is written for a hostile audit.

## Decision

1. DataStratum adds an optional **assistant endpoint**: an MCP server over Streamable HTTP on `127.0.0.1`, protected by an OAuth 2.1 authorization server that runs in the desktop. It is off until the operator enables it.
2. A client registers itself with Dynamic Client Registration and obtains tokens with the authorization code flow, PKCE S256 and the `resource` parameter. The client stores the credential. DataStratum stores only SHA-256 hashes of tokens.
3. The operator approves every authorization inside DataStratum and chooses one of: **this session only**, **remember for 24 hours**, **remember until revoked**. The approval is bound to the token family it issues. It is never bound to a client name, path, process ID or the shared companion identity.
4. Trust only identifies the assistant. It grants no database access. Database shares keep their own review, limits and durations (ADR-024, ADR-025).
5. Every accepted TCP connection must come from a process running as the desktop's OS user. The check fails closed. Only a platform with native evidence for it may enable the endpoint. Windows stays unavailable for now.
6. The STDIO companion and six-digit pairing remain for clients without HTTP authorization support, for example Claude Desktop. Option B below is not adopted.

## Evidence from the prototypes

Two throwaway prototypes ran against the installed Codex CLI 0.159.2 (`codex-cli 0.159.2`, macOS arm64, Darwin 27.3) with an isolated temporary `CODEX_HOME`, `mcp_oauth_credentials_store="file"` and a loopback model URL. No model request was made. Tool calls used `codex app-server --stdio` with `mcpServer/tool/call`. Logs recorded only 12-character SHA-256 prefixes of tokens, codes and verifiers. The prototype sources and logs are kept outside the repository with the session notes.

### Option A: OAuth on a loopback HTTP endpoint

| Behaviour | Observed |
|---|---|
| Discovery | Codex first sends an unauthenticated `GET /mcp` with `MCP-Protocol-Version: 2024-11-05`. On 401 it reads the `resource_metadata` URL, then the path-based protected resource metadata, then `/.well-known/oauth-authorization-server`. |
| `codex mcp add --url` | Probes the server and starts the OAuth login immediately when it detects authorization. In the first run this opened the default browser. Use `codex mcp login NAME --no-browser` for unattended tests. |
| Registration | With `client_id_metadata_document_supported` advertised, `auto` chose a Client ID Metadata Document: `client_id=https://chatgpt.com/oauth/codex/…/client.json`. Validating it would require DataStratum to fetch an OpenAI URL. Without that flag, `auto` used DCR. The DCR request declared `token_endpoint_auth_method: none`, `application_type: native`, grant types `authorization_code` and `refresh_token`, and one redirect URI `http://127.0.0.1:<random port>/callback/<fixed path>`. The callback port differed per login. |
| Authorization request | `response_type=code`, `state`, `code_challenge_method=S256`, the scope from the `WWW-Authenticate` challenge, and `resource=http://127.0.0.1:<port>/mcp`. The token and refresh requests also carried `resource`. No `Authorization` header was sent to the token endpoint. |
| Requests | No `Origin` header on any request. `User-Agent: codex-mcp-client/0.159.2`. `Accept: text/event-stream, application/json`. The `initialize` body asked for `2025-06-18` and later headers carried the negotiated `2025-11-25`. Codex opened a `GET` stream after initialization and accepted 405. |
| Sessions | Each Codex thread opened its own MCP session. Two threads in one app-server process held two sessions concurrently with one token. Codex sent `DELETE` with the session ID when a thread or process closed. |
| Refresh | Codex refreshed proactively from the stored `expires_at`. With a 4-second access token it refreshed before nearly every request, so short lifetimes multiply refreshes. After a server-side expiry it received 401, refreshed once and retried the call transparently. |
| Session loss | After the server forgot a session and returned 404, Codex sent a new `initialize` and retried. Revoking one MCP session therefore does not stop the assistant from opening another. |
| Restart | A new app-server process reused the stored tokens with no prompt. |
| Two processes, one credential store | Both processes refreshed concurrently with the same refresh token. Strict reuse detection revoked the family and both processes lost access. Codex did not coordinate the refresh across processes in file mode. With a 30-second replay window that returns the identical successor pair, both processes continued. |
| Revocation | A tool call in progress during revocation received the server's error. Later calls returned `Authentication required` with the `WWW-Authenticate` value in `_meta`. A new thread reported `authStatus: notLoggedIn`. Recovery needs `codex mcp login`. |
| Credential storage | File mode wrote `CODEX_HOME/.credentials.json` with mode 0600, keyed by server name and a URL digest, holding the issuer, client ID, access token, expiry, refresh token and scopes. With a server in a trusted project's `.codex/config.toml`, the tokens still went to `CODEX_HOME`. The project file held only the URL. The default `auto` store (OS keyring when available) was not exercised to keep the maintainer's keychain untouched. |
| Port squatting | A different process bound the configured port while the prototype was stopped. Codex sent it the access token, initialized a session, listed its tools, sent a tool call and then sent the **refresh token** to the token endpoint named in the squatter's own metadata. |
| Browser and rebinding probes | `Origin` present: 403. Wrong `Host`: 421. CORS preflight: no CORS headers. A cross-origin `POST /register`: 403. A 70 KB body: 413. |
| Peer owner | A per-request `lsof -u <uid>` lookup of the client's source port found a same-user owner for every Codex, login and test request, in 75–612 ms. That is proof of feasibility only. Production needs a native lookup per connection. A connection from another OS user was not exercised; this Mac has no second test account. |

### Option B: STDIO companion with a per-installation secret

The prototype desktop listened on a Unix socket in a 0700 directory and checked `getpeereid`. It stored the SHA-256 of a per-installation secret. Setup placed the secret in the client's server entry as `env.DS_INSTALL_SECRET`. The companion presented it over the verified socket.

| Behaviour | Observed |
|---|---|
| Sessions | Codex started one companion process per thread. Each process held its own socket, so results could not cross between sessions. |
| Restart | A new Codex process presented the same secret and was recognized. |
| Display | `codex mcp list` and `codex mcp get` masked the value as `*****`. |
| Project install | In a trusted project, `.codex/config.toml` contained the secret. `git status` listed it as untracked and `git add -A -n` would stage it. An untrusted project ignored the entry. |
| Impostor | A separate same-user script read the Codex configuration, launched the companion with the same environment and was accepted as the trusted installation. |

**What proves possession in Option B.** The desktop can only verify that the peer runs as the same OS user and knows the secret. The secret must reach the companion from something the client launches. In the client configuration it is a static bearer value in a file that users sync with dotfiles and, for a project install, commit. If the companion instead reads a DataStratum-owned file or keychain item, any process that can launch the companion presents it. That is the shared bridge identity this work must not trust. Rotation requires rewriting the client's configuration. A copied secret gives no sign of theft.

## Comparison

| Concern | A: OAuth on loopback HTTP | B: STDIO companion and provisioned secret |
|---|---|---|
| Where the secret lives | The client's credential store: OS keyring by default for Codex, otherwise a 0600 file in the client home. The server keeps hashes. | The client's configuration file, or a file any launcher can use. The server keeps a hash. |
| Other processes of the same OS user | Can read the stored tokens or debug the client. Inside the ADR-011 boundary. | Can read the configuration or launch the companion. Inside the same boundary. Demonstrated. |
| Other OS users | Can bind the port while DataStratum is not listening and harvest tokens and tool traffic (demonstrated with a same-user stand-in). They cannot use stolen tokens because every connection must come from the desktop's user. They can feed false tool results to the assistant. | Cannot reach the 0700 socket directory or the 0600 socket. |
| Web pages | Can reach the port. Host and Origin checks, no CORS, bearer-only authentication and unguessable client IDs block them. | Not reachable. |
| DNS rebinding | Exact `Host` check and the literal `127.0.0.1` URL. | Not applicable. |
| Synced or committed configuration | Holds a URL only. A committed project file discloses an installation-specific port. | Holds the secret. A project install puts it in the repository. |
| Theft detection and rotation | Short access tokens, rotating refresh tokens, reuse detection. | None without rewriting client configuration. |
| Revocation | Server-side, immediate. The client must log in again. | Server-side, immediate. Setup must replace the secret. |
| Reliability | Needs a stable port. Concurrent refresh from several processes needs a replay window. Login opens a browser. | Unchanged companion lifecycle. No port, no browser. |
| Cross-platform | One TCP code path. The peer-owner check is separate native work on macOS, Linux and Windows. | Existing Unix socket and named pipe code. |
| Other clients | Only Codex was exercised. Any client that implements MCP authorization over HTTP can use it; which ones do must be checked per client. Clients limited to local STDIO servers, such as Claude Desktop, keep pairing. | Any STDIO client with environment variables. |
| Effort | Large: HTTP server, authorization server, session routing, persistence, native peer checks, desktop review. | Small. |

Option A is adopted. Option B would make a configuration file the trust anchor. That file is shared in exactly the ways the rules forbid, it cannot rotate, and a project install would commit it. Option A keeps the secret in a store built for secrets and adds rotation and theft detection. Its real cost is a TCP surface reachable by other OS users. The peer-owner requirement keeps the OS account as the trust boundary for every action against DataStratum. What remains is the residual risk below.

## Trust rules

### Enabling the endpoint

- The endpoint is off by default. Enabling it is an explicit operator action in DataStratum settings. Disabling it closes the listener, ends every HTTP session and cancels in-flight work. Stored trust stays revocable while the endpoint is off.
- On first enable, DataStratum picks a random port in the dynamic range and keeps it for the installation. The resource URL is `http://127.0.0.1:<port>/mcp`. Changing the port invalidates every token, because their audience includes the port.
- The desktop host (`apps/desktop/src-tauri/src/assistant_trust/host.rs`) implements the switch:
  - Until the first enable, nothing is created: no listener, no directory and no file. The first enable creates `assistant-trust/` in the private state directory and writes the switch and the port to `endpoint.json`, which is private and replaced atomically. It tries up to eight random ports, since no client can be configured for one yet. A port is kept only once it is saved.
  - At launch, the endpoint starts only if the saved switch is on. A taken port then keeps it off, with the impostor warning, and the next enable tries the same port.
  - While off, stored trust is listed (expired day trust is hidden) and can be revoked through the store, in the endpoint's order: journal entry and marker, then removal. A revocation that cannot be saved stays listed as revoked with `restartRestores`, is retried at each read, and blocks the endpoint from starting until it is saved. Switching off hands the endpoint's unsaved revocations to this list.
- Bind only `127.0.0.1`. Never `0.0.0.0`, `::` or a name. If the port is in use at startup, keep the endpoint unavailable and tell the operator that another program holds the assistant port, that an assistant configured for it may be talking to an impostor, and that assistants using it should be stopped. The settings switch says to keep the endpoint off on shared machines.
- Setup shows the entry for the client's user configuration. It contains only the URL. The text says not to commit it to a project, because it names this installation's port. **Not built**: writing the entry after a preview and confirmation (the rules of ADR-024), for all projects or only the current trusted project. Setup never runs `codex mcp add --url`, which starts a login at once, and never runs the login command. DataStratum and its tests never open a browser. The app only shows the login command, for example `codex mcp login datastratum`, for the operator to run.

### Every connection and request

- Before reading a request, look up the owner of the peer socket and close the connection unless it runs as the desktop's OS user. Linux: socket diagnostics or `/proc/net/tcp` UID. macOS: enumerate the current user's processes with `libproc` for an ESTABLISHED TCP socket with the matching address pair; a process of another user cannot be inspected without privilege, so no match means reject. A closed socket still held by a process keeps its old addresses while its port is free for anyone to bind, so only an established connection counts. A socket inherited by or passed to another process of the same user counts while that process holds it; that is cooperation from inside the boundary. Cache the result per connection. A lookup failure rejects. Windows (`GetExtendedTcpTable` owning PID, then its token's user SID) is not implemented; the endpoint reports there that assistant sign-in is not available on Windows yet.
- `Host` must equal `127.0.0.1:<port>`, otherwise 421. Any `Origin` header is rejected with 403. Send no CORS headers. `OPTIONS` returns 405.
- Limits: 8 KiB of request headers, 256 KiB request body, 512 KiB response body, 32 connections, 16 sessions per family, and 5 seconds to receive a request head. The same 5 seconds closes an idle kept-alive connection; Codex reconnects without error.
- Tokens are accepted only in the `Authorization` header and the token endpoint body. Never in a query string. Never log a token, code, verifier, `state`, session ID or query string. Responses carry `Cache-Control: no-store`.

### Authorization server

- Publish protected resource metadata at both well-known paths and authorization server metadata (RFC 8414) with `code_challenge_methods_supported: ["S256"]`, `token_endpoint_auth_methods_supported: ["none"]` and a `registration_endpoint`. Do not advertise Client ID Metadata Documents. Fetching a client's metadata from its vendor would disclose this installation and authenticates nothing for a loopback redirect.
- DCR accepts only public native clients with one to four `http://127.0.0.1:<port>/…` or `http://localhost:<port>/…` redirect URIs. Issue a random client ID. The `client_name` is an unverified label everywhere it appears. Keep at most 64 registrations that have no trust. Discard them after 10 minutes unused.
- `GET /authorize` requires a registered client ID, an exactly matching redirect URI, `response_type=code`, an S256 challenge and `resource` equal to the resource URL. It never redirects to an unregistered URI. It answers with a static page: no script, `Content-Security-Policy: default-src 'none'; frame-ancestors 'none'` and `X-Frame-Options: DENY`. The page shows a six-digit verification code and refreshes itself without script until the operator decides. The code exists only in native memory and on that page. It is never sent to the DataStratum renderer. At most four authorization requests wait at a time, for five minutes each.
- The operator's review in DataStratum lists the pending request with its unverified name and redirect port, and the three trust choices with nothing chosen in advance. The operator **types** the code from the browser page. A visual match is not enough: a rogue login racing a real one would look the same. Only the typed code of that request and a trust choice approve it. A wrong code consumes one of three attempts. After the third, only that request is cancelled; other pending requests are unaffected. Approval returns a 302 to the redirect URI with a one-use code bound to the client, redirect URI, challenge and resource, valid for 60 seconds, plus `state` and `iss`.
- Tokens are 256-bit random values. Store their SHA-256 hashes in the private registration store with the family ID, client ID, resource, trust level and deadlines. Access tokens last 15 minutes. Every refresh rotates the refresh token. The family remembers the digests of its last eight superseded refresh tokens and, in memory only, when each was replaced. A superseded token presented within 30 seconds of its own replacement receives the latest successor pair unchanged; that pair is kept only in memory. The window runs from that token's replacement, never from a later rotation, so an old token presented just after a new rotation is reuse. Any other superseded token, including every superseded token after a restart, is reuse and revokes the family. Codex refreshes once per conversation when its token is near expiry, so several conversations and processes rotate in a burst and one of them can present a token a few rotations old; a window for the previous token alone failed with Codex. A refresh never extends a trust deadline.

### Trust levels

| Choice | Ends when |
|---|---|
| This session only | The one session opened with the family ends (DELETE, endpoint disabled, desktop exit, or 30 minutes without an MCP request and none running), or revocation. A later conversation needs a new login. |
| Remember for 24 hours | 24 hours after approval, measured by both elapsed and wall time, or revocation. After a restart only wall time is left, so a clock set back more than five minutes before the sign-in also ends it. |
| Remember until revoked | Revocation, or the endpoint's port change. |

Only a `POST /mcp` that carries a live access token of the family and whose body is a JSON-RPC `initialize` request opens the session of a session-only family. Unauthenticated probes, `GET`, `DELETE`, discovery, token requests and other methods never consume it. A second `initialize` for a consumed family receives 403. Ending that one session, by the client or the operator, ends the trust. An `initialize` that does not end in a success response carrying the session ID (a dropped connection while the broker opens the session, a refusal or an error or oversized answer) ends that session at once, so for session-only trust it ends the trust; a session the client never learned of cannot stay open. Thirty minutes without an MCP request on the family, with none running, also end session-only trust; token refreshes do not count as use. Session-only families are kept only in memory and never survive a restart.

The trust record is bound to the token family, not to a client label, client ID, process or path. A new login from the same client creates a separate family that needs its own approval.

### Sessions and results

- Each `initialize` creates a new MCP session with a random 256-bit ID and a separate desktop broker session: its own handles, grants, pending approvals, results and audit identity, exactly as one STDIO companion has today. The broker learns the family from the listener in process, never from client-supplied data.
- A session ID is valid only with a live token of the same family. Otherwise answer 404. The session ID is not an authenticator; the bearer token is checked on every request.
- The endpoint returns each response in the body of the POST that carried its request, as `application/json`. It opens no server-to-client stream (`GET /mcp` returns 405) and sends no server-initiated requests. A result can only reach the connection that presented the session ID and a valid token of its family.
- For trusted families, the `opened` rule in `apps/desktop/src-tauri/src/mcp_clients.rs` that allows one session per remembered assistant is replaced by these per-session brokers. Several sessions of one assistant may run at once. The rule stays for the STDIO signing-key path.
- A database approval belongs to the session where the operator granted it. This is the default. Making an approval available to every session of the assistant is a separate, explicit choice on that approval. It ships only when it is complete and reviewed; until then DataStratum does not offer it.

#### Remembered database approvals of trusted assistants

These rules are binding. Stage 2b does not enable the endpoint in the desktop until all four hold.

1. **Keyed by the trust family, ended with it.** A remembered approval of a trusted assistant is keyed by the family ID, never by client ID, client name or companion key. The verified family is the identity, so the ADR-025 restore check takes the family ID from the listener; a family has no STDIO signing key. Revocation, reuse revocation, expiry of a 24-hour family and a port change end every remembered approval of that family in the same authority step that ends the family, under the same fail-closed store rule.
2. **Never longer than the trust.** An approval never outlives the trust it was granted under. Session-only trust never creates or restores a lasting (ADR-025 `Bound(Persistent)`) approval. Approvals under 24-hour trust end at its deadline, and the review says so. A remembered approval without that cap exists only under "until revoked" trust.
3. **One live holder, chosen by the operator.** A remembered approval is restored into at most one live session, and only after the operator confirms which session receives it. Every other session of the family starts with no database approval. Restoring into several sessions is the deferred explicit choice above.
4. **A dropped request during a write is an uncertain outcome.** The endpoint drops `Broker::handle` on revocation and whenever the client closes its connection. If that happens while a write may have reached the database, the broker records the outcome as uncertain in the audit log and requires explicit verification before the write can be retried.

### Revocation, expiry and restart

- **Idle sessions**: every session ends after 30 minutes without an MCP request, measured from when the last request finished, and never while one runs. Its broker session and grants end with it, and the client opens a new session; remembered trust is unaffected.
- **Revoke one session**: end its broker session, cancel its in-flight work, withhold undelivered results and answer 404. The other sessions continue. The client may open a fresh session; it starts with no database grants.
- **Revoke trust**: mark the family revoked under the authority lock, invalidate its tokens, end every session and cancel in-flight work before any further delivery. Later requests receive 401 `invalid_token`.
- Expiry of a timed database grant ends that access. Trust remains. Expiry of a trust level behaves like revocation of trust.
- After a desktop restart, no session survives. Clients reconnect with stored tokens and open new sessions. Remembered approvals return only after ADR-025 verification. A changed saved profile revision, database login or native connection identity requires a new review.
- Revocation disables the family in memory first. A stored family is then written as revoked before its record is removed, and restore drops revoked records, so a failed removal cannot bring the family back after a restart. If neither the revoked record nor the removal can be written, the endpoint reports `RevocationNotDurable`, and the desktop's revocation journal and warning apply (see Store writes).

## Threat analysis

| Threat | Control | Residual risk |
|---|---|---|
| Malware running as the same OS user | None beyond ADR-011: such software can read the client's tokens or drive the client. | Accepted, as in ADR-011. Revoke trust if the account is compromised. |
| Another OS user connects to the endpoint | Peer-owner check on every connection. | Depends on the native check per platform. Unavailable where unproven. |
| Another OS user squats the port while DataStratum is closed | Stolen tokens fail the peer-owner check, which on macOS counts only established connections. Startup refuses a taken port and warns that assistants may be talking to an impostor. | The squatter sees tool requests and the client's tokens and can return false tool results to the assistant. Demonstrated. It also serves its own OAuth metadata, so it can send the operator's browser to any page, for example one that imitates DataStratum and asks for database passwords. On shared multi-user machines, keep the endpoint off and use STDIO pairing. |
| Web page sends requests to the port | Origin and Host checks, no CORS, no cookies, bearer tokens only, random client IDs, no script on the authorization page. | A page can navigate a browser to `/authorize` with a guessed client ID; it fails. |
| DNS rebinding | Exact Host match. | None identified. |
| Consent phishing by a rogue local client | The operator types the code shown in the browser; a rogue request never displays that code. Three attempts per request, bounded pending requests, Deny by default, unverified name. | An operator who approves an unknown request trusts that client. There is no limit on wrong codes across requests, as for STDIO pairing (mcp-core R2): a client can open new requests, each with a new code and three attempts, until the pending-request bound. Only the operator types codes, so guessing needs the operator's input. |
| Authorization code interception | PKCE S256, exact redirect match, 60-second one-use code, `resource` binding. | None identified. |
| Token replay against another resource | Audience is the exact resource URL. No other tokens accepted. No token passthrough. | None identified. |
| Refresh token theft | Rotation and reuse detection revoke the family. | A thief who presents a token within 30 seconds of its own replacement receives the same pair as the client; detection follows on the next divergence. A token stolen earlier than that revokes the family whenever it is presented. A token more than eight rotations old is unknown rather than reuse: it is refused but does not revoke the family. |
| Session hijacking or cross-session results | Session ID bound to family; token on every request; responses only on the requesting POST; separate broker per session. | None identified. |
| One-use result confirmed but not received | A result that may be released once (a row, an estimate, an editor handoff, a SQL result) is confirmed only after the endpoint reports that hyper took the whole response for the client's connection. A response whose request was dropped is never confirmed. | Weaker than STDIO, which confirms after the pipe write: a response handed to the connection can still be lost in the socket buffer, and the result is then confirmed but never read. |
| Synced or committed configuration | Only the URL is written. | Port disclosure. |
| Logs and URLs | No tokens in URLs. No secrets or query strings in logs. | The authorization code passes through the client's loopback redirect, as OAuth requires. |
| Resource exhaustion | Connection, header, body, registration and pending-review limits. | A same-user process can still keep the endpoint busy. Another OS user cannot be served, but each of its connections costs a scan of the desktop user's processes and holds one of the 32 connection slots during it, so it can keep legitimate connections refused: availability only. |

## Implementation evidence (stage 2a)

The crate `crates/assistant-endpoint` implements the listener, authorization server, token store interface, peer-owner lookup and session routing behind a `Broker` trait. It has no dependency on the desktop.

- **Rust tests**: 45 tests on macOS 27.3 arm64 cover every limit and rejection above, including Host, Origin, preflight, absolute-form targets, head, body and response bounds, the header timeout on idle connections, the connection limit, an occupied port, registration rules and limits, authorization parameters, the static page, the typed code with three attempts per request, deny and expiry, one-use PKCE-bound codes, token placement, digest-only storage, access expiry, rotation, burst replay, reuse revocation (including an old listed token presented just after a new rotation), failed store writes, a failed revocation removal across a restart, each trust level, idle session-only trust, abandoned and failed `initialize` requests, session binding, per-session and per-trust revocation with in-flight cancellation, restart and shutdown.
- **Stage 2b crate changes** (macOS 27.3 arm64, 50 tests): writes through per-family slots with a 2-second bound and writes outside the state lock; a late rotation write replaced by the committed record; a late sign-in write removed; a revocation during a late write that never lets a live record reappear once it is reported durable (the test fails without the slot); idle ends for every session, never while a request runs. Codex CLI 0.159.2 acceptance passed 27/27 twice on this build.
- **After the security review** (macOS 27.3 arm64, 63 tests): a refresh or sign-in whose client disconnects, and a stop during a write, with the four write-order tests failing on the earlier code; `initialize` answered with an error; a last answer that ends only its session; a clock set back and trust for another address at restart. Codex acceptance passed 27/27 again.
- **Native peer lookup**: on macOS it uses `proc_listpids(PROC_UID_ONLY)`, `proc_pidinfo` and `proc_pidfdinfo` through a C shim compiled against the system headers. It requires both the effective and the real user to match. A test shows it recognizes the client end of a live connection and rejects an unknown port, another loopback address, a closed connection, a client socket still held open after its connection was reset, and a socket still held after a refused connect to the endpoint port once the endpoint listens (the security review's probe showed both cases passing before TCP state was checked; both tests fail without the check). The first byte after connect arrived in 0.3–4.4 ms (mean 1.4 ms over 15 connections, 827 processes for the user). A connection from another macOS user was not exercised.
- **Two OS users on Linux**: in a `rust:1.96.1-bookworm` container (linux/amd64, emulated on the arm64 Mac), all crate tests passed as user `alice`. The fixture endpoint running as `alice` answered `alice` and closed connections from `bob` and from `root` without a response. `[::1]` was refused. A connection held open by `bob` received nothing and did not block `alice`. Script: `crates/assistant-endpoint/tests/linux/two_users.sh`.
- **Codex CLI 0.159.2** (`crates/assistant-endpoint/tests/codex/codex_acceptance.py`, isolated `CODEX_HOME`, file credential store, `--no-browser`, `BROWSER=/usr/bin/false`, no model call): `codex mcp login`, `codex mcp list`, `codex mcp get` and starting `codex app-server` opened no MCP session. The first conversation thread opened the session. Under session-only trust a second conversation was refused with `trust_session_in_use`, closing Codex ended the trust, and a later conversation reported that sign-in was required. Under remembered trust with 20-second access tokens, three conversations in two processes held three sessions on one family, survived a 7-second idle gap, staggered and simultaneous refreshes across both processes with no reuse detected, a revoked session reconnected as a new session while the other kept its own, an endpoint restart on the same port reconnected without sign-in, and revoking trust ended a running call and every session.

### Store writes

Nothing is issued or rotated before its store write succeeds, and no revocation is reported durable before it is written. Writes run outside the state lock:

- Each family has a write slot that serializes its saves and removals, including the revoked marker. A late save can therefore never land after the revocation that follows it.
- A refresh takes the family's slot before it decides and keeps it until its commit in memory, so concurrent refreshes of one family run one at a time and each decides against the committed record. It prepares the new record under the state lock, releases the lock, writes, then takes the lock again and commits only if the family is still live and unchanged. Otherwise the prepared tokens are discarded and the request fails with `invalid_grant`. A sign-in writes the new family before it reaches memory.
- Each write runs on a blocking thread with a 2-second bound. A write that fails or exceeds the bound returns 503 `temporarily_unavailable` and issues nothing. A write that completes after its bound keeps the slot until a second write makes the store match memory again: the committed record of a live family, or the removal of a revoked or never-committed one.
- The slot travels with the write, not with the request. A request can end at any moment while its write still runs, because its client disconnected or the endpoint stopped. The finished write then finds nobody waiting and first makes the store match memory, as after a late write. A rotation or sign-in nobody received is therefore undone. Stopping the endpoint waits for running writes, within the same 2 seconds.
- A removal is final. Family IDs are random and never used again, so the store refuses a later live save of a family it removed. The desktop checks this under the same lock as the write. Only a write that started in the same process can come late, so the list of removed IDs is kept in memory. The slot alone is not enough after a stop: a write slower than its bound can still land later.
  - Accepted limit: if sign-in is turned off and on again while such a write still hangs, the late write can put an older record of a live trust over a newer one. After the next restart the assistant may then have to sign in again. It cannot bring back revoked trust.
- Revocation ends the family in memory at once. It then becomes durable in two steps:
  - First a mark that waits for no slot: `Store::mark_revoked`, which in the desktop is the journal entry alone.
  - Then the revoked marker and the removal, through the slot. Waiting for the slot is bounded by the same 2 seconds, so a hung save can delay neither the revocation nor the operator.
  
  The operator's revoke reports whether the revocation is durable: the mark, the marker or the removal has been stored. A failed or unfinished removal is retried every second, and the family stays listed as disabled until it succeeds.
- Starting the endpoint loads the store on a blocking thread. The desktop opens and reads the store on blocking threads, starts the endpoint from a task after setup, and treats any store or start error as "assistant sign-in unavailable". Such an error never stops the app.
- The desktop store (`apps/desktop/src-tauri/src/assistant_trust/`) keeps families in a private SQLite database and revocations in a separate journal file beside it.
  - The mark, and the revoked marker, write the family ID to the journal (through a private temporary file, `fsync`, which is `F_FULLFSYNC` on macOS, rename and a directory sync). The marker then also marks the row. The journal entry alone makes the revocation durable.
  - The database connection runs with `PRAGMA fullfsync=ON`, so a saved rotation survives power loss on macOS too.
  - Removal deletes the row, then clears the entry. A live record is never saved for a family with a pending entry.
  - At startup, every pending entry is applied before any family is loaded. A crash after the entry, after the marker or after the delete therefore ends revoked, and applying an entry twice does nothing.
  - An unreadable journal or record fails closed: no trust starts, and the start error tells the operator.
  - **Backups.** A copy of the store taken before a revocation would bring the revoked trust back when restored. A whole-account restore would also bring back the client's matching tokens, so access really returns. Deleting the journal while it holds an entry whose row is still live does the same. Therefore:
    - On macOS the store directory is excluded from backups through `kCFURLIsExcludedFromBackupKey`. The exclusion is stored with the directory. If it cannot be set, the store does not open and no trust starts. A restore then loses trust, and the assistant signs in again.
    - That key is honoured by Time Machine. APFS snapshots, including local Time Machine snapshots taken by the system, and other backup tools may still contain the directory, and the operator line below applies to them.
    - Linux and Windows have no system-wide exclusion. There, backup tools must leave `assistant-trust/` out.
    - The operator is told: "Restoring DataStratum's data from a backup can restore an assistant's trust that you revoked after the backup was taken. Review Trusted assistants after a restore."
    - Deleting files inside the private state directory is outside this protection, like any other change to it by the same OS user.
- While the app runs and nothing can be written, the family stays disabled in memory and the write is retried every second. The family view reports `removal_pending`. It reports `restart_restores` from the revocation decision until a mark, a revoked marker or the removal has been stored, including while the revocation waits behind a slow save. The `RevocationNotDurable` warning is raised once and stays visible through `restart_restores` until a write succeeds.

## Desktop integration (design A)

Chosen by the architect on December 17, 2026. One tool layer serves both kinds of assistant. Trusted sessions run the bridge's MCP server inside the desktop, against the same broker, grants, reviews, limits, pause and audit as paired STDIO clients. Rejected: spawning the bridge binary for each trusted session with a per-family signing key (design B). It keeps a private key on disk and adds a second path to the same data.

Status, December 17, 2026:
- Steps 1–4, 6 and 8 are built.
- Step 5 is built as the conservative first increment described under it.
- Step 7 has the tests listed under it.

The desktop refuses a trusted `initialize` with `broker_unavailable` only while the host has no link to the broker, as in its own unit tests.

1. **Move** (no behaviour change): the MCP server (`server.rs`, `server/receipt.rs`, `server/tools.rs`, `server/tools/catalog.rs`) and the pairing window (`window.rs`) move from the `datastratum-mcp` binary into the `datastratum-mcp-bridge` library. The binary calls `server::run` and `window::present`. The 19 STDIO tests in `crates/mcp-bridge/tests/stdio.rs` pass unmodified.
2. **Desktop link seam** (bridge library):
   - The server reaches the desktop through a `Link` that yields a connected client socket. `Endpoint` is the STDIO link, connecting to the desktop's private socket.
   - A trusted link, Unix only, creates a socket pair. It runs the library's existing per-connection `handle` on the desktop end, with the desktop's `Broker`, and returns the other end. The signed handshake runs unchanged over the pair.
   - What the endpoint verified, `Trusted { family, name, session }`, is an argument of the per-connection `handle`, not a `Peer` field. `name` is the client name the operator approved at sign-in. `session` is the endpoint's internal session ID, which the trust list shows. It is not the `Mcp-Session-Id` value the client holds.
   - `serve` passes `None`; only the trusted link passes a `Trusted`. The broker receives it through `Broker::opened_trusted(peer, trusted)`, whose default refuses, and the wire protocol cannot reach it.
   - `peer.label` comes from the assistant's `initialize` and is never shown as a trusted session's identity.
   - A link inside the desktop never opens the pairing window, because that would start the desktop executable again (`Link::in_process`).
3. **In-process MCP session** (bridge library):
   - A session object runs the same `Bridge` handler over an in-process rmcp transport instead of STDIO. `open(initialize)` returns the initialize response.
   - `handle(message)` returns the response to a request, matched by JSON-RPC id. It returns nothing for notifications and responses. Server notifications are dropped, because ADR 0027 opens no server-to-client stream.
   - Dropping the session closes the transport and the link. The desktop's `handle` then sees end of file and retires the session's grants, exactly as when a STDIO client exits. That is how revoking a session or the trust cancels running work.
   - **Receipts.** The transport's `send` of a response that carries a delivery receipt completes only when the endpoint reports the HTTP response handed to the client connection. Until then, `receipt::Output` does not confirm the one-use grant. If the connection fails first, the grant is not confirmed, as with a failed STDIO flush. This is weaker than an OS pipe flush: the response may still sit in the HTTP server's write buffer when it is confirmed. State it in the threat table.
4. **Endpoint crate:** `Broker::handle` returns the response together with a delivery signal. The crate wraps the body so the signal fires `true` when hyper has taken the whole body, and `false` if the body is dropped first.
5. **Broker (`mcp_clients.rs`):**
   - Admission: a trusted session is a paired, connected registry client with no grant. Trust alone opens no database. `request_pairing` is refused for it (`session_ended`), so no code or window ever exists for a trusted session.
   - Planned for remembered approvals of trusted assistants (binding rules 1–4 above):
     - Remembered approvals of a trusted assistant are keyed by the family ID.
     - They are forgotten in the same authority step that ends the family: revocation, reuse, expiry or port change. The desktop host calls the registry from `Broker::notify(FamilyEnded)` and before it reports a revocation durable.
     - Session-only trust never creates a remembered approval.
     - One live holder: a second session of the same family that would restore a remembered approval waits until the operator confirms which session holds it.
     - A dropped write is an uncertain outcome.
   - This replaces the current rule "Use one session for a remembered assistant" in `opened()` for trusted families only. Paired STDIO clients keep it.
   - **Built first increment** (`Registry::opened_trusted`):
     - Each trusted session is its own registry client: paired, connected, no grant.
       - It is labelled with the name approved at sign-in, so an assistant cannot call its sessions by another assistant's name.
       - The renderer receives its family and session ID as `signedIn`. The interface groups and labels signed-in sessions by that field only, never by name, so a paired client with the same name stays separate.
       - It keeps its family. Its audit event "Trusted assistant session opened" records the family ID in the event's reference column.
       - A name that is empty, too long, or contains control or lookalike characters is refused.
       - The client is removed once its session's end is saved, so ended sessions never fill the registry or push out paired STDIO clients.
     - It has no verified client key, and any client key the assistant offers in the pairing extension is ignored. So it can hold neither a reconnect grant (`mcp_clients_grant` refuses reconnect without a key) nor a remembered approval (`verified_client_key` refuses).
     - Every database approval of a trusted session is session-bound and ends with the session.
     - Rules 1–3 hold because no remembered approval of a trusted assistant can exist. Offering one needs family-keyed registrations, the holder choice of rule 3 and forgetting from `FamilyEnded`. None of these is built.
     - Several sessions of one family run as separate clients.
     - Rule 4: a trusted session ends through the same path as a STDIO client that exits. The endpoint drops the session, the link reaches end of file, and the broker's `close` retires grants and staged work.
     - When the endpoint drops a request without ending the session, the bridge finishes the call. The response then fails to send, so its receipt is not confirmed. The ID of such a request stays taken until its answer arrives, so a later request with the same ID cannot receive it. The ID of a cancelled request is refused as well, for the latest 1,024 cancellations.
     - A failed delivery also ends the session's desktop link, as a failed STDIO flush does, so its grants retire. The next tool call answers `invalid_session` and the endpoint then ends the HTTP session (`Answer::last`), so the client gets 404 and opens a new one instead of repeating calls that can only fail. For session-only trust this ends the trust.
     - Tested by `a_released_result_is_confirmed_only_after_delivery`. The uncertain-outcome record for a dropped write is the broker's existing STDIO behaviour and has no trusted-session test of its own.
6. **Desktop host** (`assistant_trust/host.rs`): `TrustBroker` keeps one in-process session per endpoint session. `open` and `handle` forward to it, and `closed` drops it. A session that closed while it was still opening is refused, and an `initialize` answered with an error leaves no session.
   - If the saved port cannot be read, the desktop says so and starts nothing. The operator can turn sign-in on again, which chooses a new port. Trust for another address can never be used again, so starting removes it, and the desktop says that too.
   - `main.rs` hands the host `mcp_clients::trusted_links(app)` through `AssistantTrust::link` before `launch`.
   - Not built: writing endpoint events (sign-in, trust revoked, token reuse) to the paired audit. Today they reach the operator through the trust view's outcomes only.
7. **Tests:**
   - Built:
     - bridge `link::tests`: admission only through `opened_trusted`; refusal; close on drop.
     - bridge `server::session::tests`: same tools; desktop reached only through the family; send only after delivery; an unwaited response is never delivered; a released result confirmed only after delivery, and a failed delivery ending the link; malformed input.
     - endpoint `body` and `a_response_reports_its_delivery_and_an_unsent_one_does_not`.
     - desktop `mcp_clients::tests::trusted`: the sign-in name as label, the family in the audit, refused lookalike names, and ended sessions removed without pushing out paired clients.
     - desktop `assistant_trust::host_tests::a_trusted_session_reaches_the_broker_with_no_grant`: sign-in, `initialize`, `tools/list`, `get_session_context` through the real registry; labelled with the sign-in name although `initialize` sends another; paired with no grant; revocation disconnects; 401 afterwards.
     - desktop `assistant_trust::host_tests::trust_never_widens_database_access`: on a SQLite file, through the operator's commands and HTTP. A grant serves one session and not another session of the same trust, nor an app that signed in under the same name. A result still waits for review. An expired grant stops access while the session and its trust stay. Ending one session leaves the others. A new session needs no code and has no database. Revoking trust ends all its sessions and no others.
     - desktop `mcp_clients::tests::trusted::the_name_of_a_trusted_assistant_earns_a_companion_nothing`: a companion with the trusted name still has to pair.
     - browser suites `assistant-sign-in` and `trusted-assistants`.
     - The run with the desktop app and Codex is in the [verification record](../verification/mcp-grant-lifecycle.md#trusted-assistants).
   - Still planned:
     - Revoking the session or the trust during a running database statement in the desktop. The endpoint crate covers cancellation of a running call with a test broker.
     - One test per binding rule once remembered approvals are offered to trusted assistants.
8. **Screens** (`ai-trusted-assistants.tsx`, `ai-sign-in-review.tsx`, `ai-trust.ts`), through six commands in the `main-shell` capability:
   - **Trusted assistants** turns sign-in on and off, lists each trust with its sessions, ends one session and revokes trust. It shows an unsaved revocation until it is saved, a taken port with its warning, and a store that cannot be read.
   - A waiting sign-in shows a notice in every window. It never opens its review or takes focus. The review needs the typed code and a choice of duration; neither is filled in.
   - The typed code goes to the host with the decision. It is not kept in renderer state or markup. The renderer never receives the expected code.
   - A signed-in session is ended through the endpoint, not through **Revoke client access…**. Revoking only the registry client would leave the assistant with an HTTP session that answers `invalid_session` and never reopens.

## Verification for stage 2

Exercise the installed Codex CLI with an isolated `CODEX_HOME` and a loopback model URL through `codex mcp login --no-browser` and `codex app-server`. Cover registration, each trust level, two threads with separate database grants, two processes refreshing at once, refresh reuse outside the window, revoking one session, revoking trust during a running query, desktop restart, a changed database login, an occupied port, Host and Origin rejection and oversized requests. Prove the peer-owner check on each platform it is enabled for, including a connection from a second OS user. A Linux container with two users can provide that evidence. Record which platforms and clients were not exercised.

## Security review

An independent reviewer, an AI agent that had not written the code, read the branch on December 17, 2026 and reproduced its main finding. It found no path from trust to database access, no token or code in logs, and no way for a name, client ID, path or process to earn trust.

- **High, fixed**: a refresh whose client disconnected gave up its write slot while its save still ran. A revocation could finish first, and the late save then stored the trust again, so it was live after a restart. A dropped sign-in could leave stored trust nobody listed. See the write slot and final removals under [Store writes](#store-writes). The reviewer checked the fix with 40 combinations of save time and disconnect time.
- **Low, fixed**: reports that stayed or vanished at the wrong time, an unreadable port, a failed `initialize` that kept its session, HTTP sessions that outlived their desktop link, a revocation that held up other decisions, and a session that closed while opening.
- **Found while checking the fixes, fixed**: a client that reused a cancelled request's ID at once could get that request's answer, within its own session.
- **Accepted**: a request ID has no length limit of its own, only the 256 KiB body limit. An assistant that keeps cancelling requests with very long IDs could make its session hold up to about 256 MiB until it ends.
- **Result**: the last check, of commit `79f29178`, passed with no finding above informational.
- **Not covered by the review**: a second macOS user, Windows, a real power loss and a real Time Machine restore. The reviewer did not run the desktop app.

## Alternatives

- **Option B**, a provisioned secret for the STDIO companion, is rejected for the reasons above.
- **Client ID Metadata Documents** would require fetching the client vendor's URL and authenticate nothing for loopback redirects.
- **A static bearer token** in `bearer_token_env_var` or `http_headers` has the weaknesses of Option B over a TCP surface.
- **Waiting for clients to adopt the signing-key extension** keeps the current friction indefinitely. The extension remains supported.
