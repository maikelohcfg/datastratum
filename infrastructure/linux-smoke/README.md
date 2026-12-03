# Local Debian package verification

Run `python3 infrastructure/linux-smoke/check.py --arch amd64` from a checkout with Docker, Buildx and Git. Use `--arch arm64` to exercise the Linux ARM64 payload. Docker Desktop on Apple Silicon runs the amd64 environment under emulation.

The checker builds a cached Debian Bookworm toolchain image, snapshots the source files needed to package the desktop, then launches a detached build container with one Cargo job and a 9 GiB memory limit for the PostgreSQL grammar. It verifies the JavaScript and Rust lockfiles, extracts the generated DEB and starts the application as an unprivileged user under Xvfb. The React mount must invoke its Rust readiness command and exit with the expected code.

To qualify a specific revision, pass `--source-root /path/to/clean/checkout`. The source archive and manifest then identify that checkout while the build reuses this project's dependency caches. For incremental builds with sufficient memory use `--jobs 2`.

For amd64, `target/linux-x86_64/bundle/deb/` contains the verified DEB. For arm64, the output is under `target/linux-aarch64/`. Each run retains the source manifest, verification log and container ID under its `runs/` directory. A failed container is retained for inspection. Successful containers are removed. Architecture-specific dependency and Cargo build caches remain available for the next check.

The same compilation packages a Fedora RPM under `target/linux-x86_64/bundle/rpm/`. The Debian smoke records DEB launch evidence. Install the RPM on Fedora using the clean distribution check in the [release record](../../docs/verification/release-candidate.md).

### Verify a PostgreSQL object in the packaged explorer

After an amd64 package build, run this from the checkout. It reuses the cached Debian image and the specified DEB.

```sh
python3 scripts/check-postgres-tls.py --linux-deb target/linux-x86_64/bundle/deb/DataStratum_0.1.0_amd64.deb
```

To reuse a PostgreSQL TLS test binary already compiled from the revision under review, pass `--verified-tls-test /path/to/verified_tls-<hash>` or set `DS_VERIFIED_TLS_TEST` to that executable. The fixture verifies the named test exists and runs it against the new TLS server. The default builds the test with Cargo.

The fixture creates a fresh CA and PostgreSQL instance and grants its reader SELECT on `public.desktop_tls_sample`. The packaged WebView runs as an unprivileged user on an internal Docker network. It connects to `postgres.datastratum.test` using the fixture CA. The check requires a rendered object confirmed by the native session, a completed metadata operation in the app's private journal and a TLS session recorded by PostgreSQL. It prints the SHA-256 of the exact DEB it launched. The fixture removes its containers, networks, keys and app state after the run.

### Verify the saved profile and native credential

Add `--linux-profile-ui` to run both credential choices through the executable extracted from the DEB, using AT-SPI. For a focused run, use `--linux-profile-ui session` or `--linux-profile-ui device`. The existing environment-launch check runs first.

Each profile test gets a fresh Linux desktop, a private D-Bus session and a private app state directory. It enters a generated database password into the native GTK control, tests and saves the profile, connects, opens the fixture table and disconnects. The session-only case also opens a SQL tab, formats and restores a pasted query, runs the current statement, two selected statements, and the whole tab, and inspects the stored values. It then opens the query builder from Table Data, edits the generated SQL in a second editor and runs it once. After restart it checks that the session credential expired. The device case initializes an empty, unlocked GNOME Secret Service collection and checks that Save adds one item. It restarts the app, reconnects without another password entry and opens the same table. PostgreSQL reports the number and TLS protocol of authenticated sessions, and the activity journal confirms which desktop sessions read metadata.

The earlier connection-profile run at `4114782` passed on Debian 12 amd64 with WebKitGTK 2.50.6-1~deb12u2, GNOME Keyring 42.1-1+b2 and PostgreSQL 16.16. The DEB SHA-256 was `387bb1ea00c845d06e1a9ed8a408e9341dc9e01b672ca33d640b044305d0a670`. The session-only workflow finished in 17.6 seconds and made two TLS 1.3 connections. The device workflow finished in 18.3 seconds and made three TLS 1.3 connections. Its journal confirmed metadata reads in two distinct desktop sessions. The independent launcher check made one TLS 1.3 connection.

Opening the fixture table also checks its native `sample_id` column and the value 74041 in the grid. The session-only workflow filters to an empty result, checks its accessible row count and clears the filter to recover the original row. The journal must confirm all three reads in the same Data session. The device workflow opens another Data session after restart. [Table Data verification](../../docs/verification/table-data.md) · [SQL workspace verification](../../docs/verification/sql-workspace.md)

The session-only case also exports the table to JSON through the native GTK Save As dialog. It independently reads the private file and checks the row count, exact byte count and separate export session against the local job record. [Export verification](../../docs/verification/export-jobs.md)

In the SQL tab the session-only case enters `9007199254740993.0700`, chooses empty text and SQL NULL, dismisses the review and explicitly runs both statements from a fresh review. PostgreSQL returns the exact digits twice. A separate ambiguous expression produces SQLSTATE `42P18` and skips the next statement. The journal distinguishes the eight completed editor statements, the failed statement, the skipped statement and the builder’s independent execution. Use `--linux-screenshot path.png` to save the populated inspector from the disposable display. [SQL parameters verification](../../docs/verification/sql-parameters.md)

The same editor estimates a selected query with bound values, opens the plan tree and checks the original SQL. A second estimate supplies invalid integer text and checks PostgreSQL's `22P02` outcome. Both checks reopen Results and read the values from the earlier run. The journal must contain the two estimate outcomes on the original editor session. Use `--linux-estimate-screenshot path.png` to capture the Plan tab. [Estimated plan verification](../../docs/verification/sql-estimate.md)
