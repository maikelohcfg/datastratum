# SSH routes for MySQL, MariaDB, MongoDB, Redis and Valkey profiles

Saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles can now use a bastion, with the same agent-only OpenSSH login and pinned ED25519 host-key trust as PostgreSQL. Each database session gets its own `ssh -W` channel to the saved database host and port. TLS still verifies the database certificate against that hostname and the selected CA. [Desktop instructions](../../apps/desktop/README.md#route-a-mysql-mariadb-mongodb-redis-or-valkey-profile-through-ssh) · [Shared route crate](../../crates/ssh/README.md)

## How each engine uses the route

| Engine | Transport through the bastion | Sessions per saved-profile connection |
| --- | --- | --- |
| PostgreSQL | Unchanged. The driver receives one channel per connection and one per cancellation. | Same as before |
| MySQL, MariaDB | Each saved-profile session owns one loopback forward. `mysql_async` dials it with the logical hostname kept for TLS. Each accepted socket gets its own channel. | Query tabs, Data tabs and control connections each open their own channel |
| MongoDB | The driver's SOCKS5 proxy setting points at a per-session forward. It requires a random credential and accepts only the saved host and port. The client uses a direct connection. | The monitoring, RTT and pooled sockets each open their own channel |
| Redis, Valkey | The connection opens a channel directly and runs TLS over it. Each reopened socket opens a new channel. | One channel per socket |
| SQL Server | `Session::connect_via` accepts the same route. There is no saved SQL Server profile on this branch, so nothing calls it yet. | One channel per editor connection |

Each forward binds an IPv4 loopback port. It admits only sockets that belong to the app's own process and opens at most 32 channels. Dropping the session closes the forward and its channels. The route never retries, buffers or resends anything. When the bastion goes away, the session's next call fails, and the server sees no new session.

## Live proof

On macOS 27.2.1 (26B131) arm64 with Docker 29.9.2 and the system OpenSSH 10.5p1 client, `python3 scripts/check-ssh-engines.py --bastion-port 24090` ran these steps once for each engine. All five passed.

Setup:

- Each database ran from the project's digest-pinned compose image: MySQL 8.4.13, MariaDB 11.4.8, MongoDB 8.0.20, Redis 7.4.12 and Valkey 8.1.3.
- TLS was required, with a per-run private CA. Each certificate named only the compose service host (`mysql`, `mariadb`, `mongo`, `redis` or `valkey`) plus loopback names for the in-container observer.
- Each server ran on an internal Docker network with no published port.
- The bastion was the compose `lscr.io/linuxserver/openssh-server` image with OpenSSH 10.3p1. It used the tracked `fixtures/network/forwarding.conf`, plus one proof-only misnamed alias per engine. It was published only at `127.0.0.1:24090`.
- The proof generated an ED25519 client key and loaded it into an isolated `ssh-agent`. The user's agent was not used.

The ignored desktop test `profile_network::ssh_fixture::saved_profile_routes_every_session_through_the_pinned_bastion` ran each case through the real profile registry. It created the profile, selected the CA through the draft, entered the credential, saved, then opened sessions with `saved_material` and the same `Material::connect_*` code that Connect uses. The script observed the database side through each server's administrative interface:

1. **Unknown bastion.** The first connection was refused with `NeedsHostKey`. The refusal reported the fingerprint the script read from the bastion over Docker. No forward or SSH process was left. The test then installed the pin through the registry.
2. **Wrong TLS identity.** Selecting an unrelated CA in the draft and entering the credential again gave `TlsError`. A profile whose host was the misnamed alias of the same server, permitted through the same bastion, also gave `TlsError`.
3. **Sessions arrive from the bastion.** The server-side session lists contained only the bastion's internal address:
   - MySQL and MariaDB showed two sessions in `information_schema.PROCESSLIST`: one for the query connection and one for the editor connection.
   - MongoDB showed three sockets in `$currentOp` with idle connections.
   - Redis and Valkey showed one `ds_reader` client in `CLIENT LIST`.
   The app held two forwards for MySQL and MariaDB, one for MongoDB and none for Redis or Valkey.
4. **Disconnect.** After a normal close, no OpenSSH child or forward remained in the app process. The server showed no session.
5. **Dropped tunnel.** The bastion stopped while a second connection was open. The next call failed with a connection error:
   - MySQL and MariaDB reported that the database connection was unavailable.
   - MongoDB reported that the native read failed.
   - Redis and Valkey reported that the connection to the key server ended.
   Two seconds later the server still showed no session, so nothing had reconnected.
6. **Changed bastion key.** A replacement bastion with a new host key at the same address gave `ChangedHostKey`, with different presented and pinned fingerprints. No channel was opened.
7. **App quit.** The original bastion and its host key came back, and the test opened a new session. The test process then exited without running any destructor, as an app quit does. Within 20 seconds the server showed no session. No `ssh` process for that route remained on the host.

The proof removed only the containers, networks and volume it created, all labelled `org.datastratum.test=ssh-engines`.

Other checks:

- `python3 scripts/check-postgres-tls.py --ssh --profiles` still passed, so PostgreSQL behaviour through the shared route is unchanged.
- The compose fixtures were brought up with `scripts/fixtures/manage.py up --profile relational`, `--profile nosql` and `--profile network` on ports 24000–24011. `manage.py verify --profile network` then checked each engine through the compose bastion with strict host-key checking. It received a MySQL and a MariaDB server greeting, a MongoDB `hello` reply, and a Redis and a Valkey `NOAUTH` reply. A target outside `PermitOpen` (`toxiproxy:8474`) was refused with `administratively prohibited`. The fixtures were then stopped with `manage.py down`.
- The shared crate's unit tests use a local `cat` route. They cover owned-socket admission, refusal of foreign sockets, closure when the forward is dropped, the SOCKS5 credential and exact-endpoint checks, and refusal of SOCKS5 without password authentication.
- The SQL Server crate test shows that a routed session opens exactly one channel. A channel that ends before the server answers is reported as a connection failure.
- The profile store tests cover saving and reopening a route for every engine, the route as part of each credential target, and one pin serving several engines behind the same bastion.
- The `ssh-routes` Chromium browser group covers the bastion fields, validation, host-key comparison, a changed key blocking Connect, and a reopened route for each of the five engines.

## Limitations

- **SSH login.** Only public-key login through the local SSH agent is supported, matching PostgreSQL. SSH password and key-file logins are not.
- **Fixed host-key type.** The bastion must offer an ED25519 host key.
- **MongoDB topologies.** Only a direct connection to one server is supported. Replica-set discovery and SRV records cannot work through the route, because the proxy admits a single endpoint.
- **Redis and Valkey topologies.** These remain standalone. There is no Cluster or Sentinel support.
- **SQL Server.** It has the route API but no saved profile on this branch.
- **Platforms.** Live evidence covers macOS arm64 only. Linux and Windows desktop runs, and packaged builds, were not exercised for these engines.
- **Temporary trust file.** Quitting the app without destructors leaves the private pinned-host temporary directory in the OS temporary folder. It holds only the public host key, as on PostgreSQL.
- **Older releases.** An older DataStratum release, such as `a18ccbc`, treats a saved MySQL, MariaDB, MongoDB, Redis or Valkey profile with a bastion as damaged. Its profile list stops at the first damaged row. So in that release the whole Explorer page of up to 100 saved profiles fails to load, not only the routed profile. The older release cannot remove the profile itself, because its list does not load. Remove the routed profile from a newer release, or upgrade the app. Opening the routed profile fails the same way. That release never connects such a profile directly.
