# datastratum-ssh

Per-connection SSH routes for saved database profiles. The desktop app implements `Route` with a pinned OpenSSH `ssh -W` process. This crate is the shared interface the engine drivers use.

- `Route::open` returns one `Channel`: a private OpenSSH child whose stdin and stdout carry exactly one database connection. Drivers that accept a caller-supplied stream use it directly: PostgreSQL connections and cancellation, Redis and Valkey sockets, and `datastratum-sqlserver` through `Session::connect_via`.
- `Forward::plain` serves drivers that can only dial TCP, such as `mysql_async`. It binds an IPv4 loopback port, admits only sockets owned by this process and gives each accepted socket its own channel. At most 32 channels can be open on one forward.
- `Forward::socks5` serves the MongoDB driver's SOCKS5 proxy setting. The driver must present a random per-forward username/password, and the proxy accepts only one exact host and port. Server discovery therefore cannot reach other hosts through the bastion.

The driver keeps the logical database hostname for TLS in every case. Nothing retries, buffers for replay or reconnects. When a channel ends, the database connection it carried ends. Dropping a forward closes its listener and every channel it opened. `live_forwards()` reports the listeners still open in this process.

The live proof for MySQL, MariaDB, MongoDB, Redis and Valkey is `scripts/check-ssh-engines.py`. [Verification](../../docs/verification/ssh-all-engines.md)
