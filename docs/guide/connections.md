# Connect to databases

Open a server through a saved connection profile, choose its encryption and login, and optionally route it through an SSH bastion. Local SQLite, DuckDB and Parquet files are described in [local files](local-files.md).

## Work with several connections

On first launch, choose **Create a connection** on Home or **New connection** in Explorer. If you already saved a connection, select its name in Home or Explorer and press **Enter**, or click **Connect**. Check the server and environment first. Connecting opens the session without running an editor statement. If setup needs attention, check the error and open **Edit profile**.

Right-click a connection or use **…** or **Shift+F10** to manage it. Disconnect before changing the profile, renaming it or removing it. **Remove saved connection** asks for confirmation before it removes the local profile and its attached credential. The database and its contents stay intact.

Use **SQL** to switch editors or choose **New SQL** for a database. **Activity** shows local export jobs and transfer receipts. Running jobs can outlive the tab where you started them. Check the target, progress and outcome before repeating a task.

Use **Find a command** or the desktop menus to open less frequent tools. **Tools → Join DuckDB & Parquet** combines two local copies and can chart totals. **Tools → Export formatters** manages optional export packages. **Tools → AI integrations** lets you pair an app and review or revoke access. Pairing alone grants no database access.

Drag the right edge of Explorer to see longer names. You can also focus the **Explorer width** separator and use the arrow keys. The workbench remembers the width and adjusts it to fit smaller windows.

Explorer shows the saved servers in one tree. Connect a server and expand it to see the databases visible to the login. Expand a database to browse its schemas, tables, collections or keys, as supported by the engine. If a login can use a known database but cannot list it, enter its name directly. Standalone Redis and Valkey take a logical database number.

On PostgreSQL, a connection opened with `--connect-env` browses the schema selected at launch. Connect through a saved profile to discover and capture other schemas from the same workbench.

If two files share a name, check the displayed path before you edit or run a query. Opening a query or data view creates a document for that server and database. Selecting a different node in Explorer chooses the target for new work. Look at the document's target before running SQL or applying a change. Its session, transaction and pending edits stay attached to that target while you browse elsewhere. Choose **Open in New Window** when you want another workbench.

A failed lookup in Explorer checks the affected session. If it is still open, **Retry** repeats the lookup and returns focus to the search or branch. If the server connection has closed, look under **Database sessions** for databases that still have their own sessions. Check the server and environment below each database name. Open the saved profile and choose **Connect** to restore the server tree. To release an individual session instead, use the disconnect button beside that database and review which documents will close.

Choosing **Disconnect** on a server ends its database sessions. A PostgreSQL close is confirmed when the server acknowledges the end of the session. If a connection drops with a statement in flight, inspect its outcome before retrying. The desktop shares its PostgreSQL editor and background job limits across open connections. [Session lifecycle](../adr/0022-sessions-and-transactions.md) · [Server profiles](../adr/0023-server-explorer.md)

When you close a window, DataStratum checks for unfinished work across its open connections. **Keep editing** or **Escape** returns to the draft. **Discard and close** abandons unsaved work. Quitting the whole app can affect other windows too. On macOS, **⌘Q**, **Quit DataStratum** in the app menu, **Quit** in the Dock and logging out ask the same questions. With unfinished work or running scheduled jobs, macOS cancels the logout or restart so that you can decide. If the window does not show the question within a few seconds, because it stopped responding, DataStratum asks in a system dialog. Its default answer keeps your work. Running scheduled jobs have a separate prompt. Open transactions may roll back on disconnect. If you lose the connection while saving, check the database before trying again. This prompt cannot protect against a crash.

### Choose encryption and authentication

Saved network profiles default to verified TLS, which checks the server certificate and hostname. Select **Plain text** for a server that expects an unencrypted database connection; the form then says the connection sends traffic over **Unencrypted TCP**, or that only the SSH leg is encrypted when you use a bastion. For SQL Server, plain text still uses encryption when the server requires it. Test and Connect use the same selection. Configure the SSH route separately when you connect through a bastion.

Select the authentication your server expects. MongoDB, Redis and Valkey support **No authentication**. PostgreSQL, MySQL and MariaDB keep the database username for passwordless connections. SQL Server uses SQL login passwords. Enter required passwords through the native prompt.

Connect to a saved server once, then open any database your account can access from the Explorer. Existing profiles reuse their saved login automatically. If the server denies access to a database, your other open databases stay connected.

## Use a saved PostgreSQL profile

1. In **Explorer**, choose **New connection → PostgreSQL**. Enter a profile name, environment, database host, port and user. You can also set an initial database. **Transport & trust** shows the logical hostname that PostgreSQL TLS must verify against the operating system’s trust store.
2. For a tunneled connection, enable **Use bastion** and enter its host, port and SSH user. Install OpenSSH’s `ssh` and `ssh-keyscan` and load the login key into your local SSH agent. On first use, choose **Test connection** to inspect the presented ED25519 host key. Obtain the full SHA256 fingerprint independently from the bastion administrator, then use **Compare and trust this host**. The pin applies to that bastion host and port on this device. A changed key blocks the connection. With verified TLS, PostgreSQL checks the logical database hostname through the tunnel.
3. **Test connection** reads catalog metadata, reports any error and closes its temporary session. **Save profile** persists the settings locally. Choose **Connect** to open the saved revision. Explorer lists visible objects, and the footer shows the active session and transaction state.
4. Open the **…** menu beside a saved connection and choose **Edit profile** to inspect or edit it. **Disconnect** releases its active session and enables editing. The command palette also offers **Disconnect current session**, including for sessions opened from the launcher. Each open connection holds a separate database session for each SQL or Data tab. Up to 20 such PostgreSQL sessions are shared by all open connections.

**Open native entry** opens the operating system’s protected password field for the displayed database target. Choose device storage or **This session only**. A new or edited draft shows **Credential ready for this target** until you save it. An unchanged saved profile can receive an immediate credential update or a session-only override that expires when the app exits. When the profile reports **Credential outcome unconfirmed**, choose **Check status** to reconcile the original native item.

## Use a saved MySQL or MariaDB profile

1. In **Explorer → New connection**, choose **MySQL** or **MariaDB**. Enter the hostname, port and database user, plus an initial database if desired. The default port is 3306.
2. Open **Transport & trust** to select plain text or verified TLS. For TLS, use public certificate authorities or select a PEM file of private trust roots. Check the displayed filename and SHA-256 fingerprint. DataStratum saves those certificate bytes locally with the profile.
3. For password authentication, choose **Open native entry** and verify the family, endpoint, database and account in the protected prompt. Choose device storage or **This session only**. A session credential expires when you quit the app.
4. **Test connection** opens a temporary connection with the selected encryption. Expand **Identity details** to inspect the server’s version, distribution comment and selected database. Unknown or conflicting software identity, another database family, or a different selected database blocks admission. The diagnostic includes the native database code and SQLSTATE when available.
5. **Save profile** stores the settings locally. **Connect** opens a fresh session and repeats the checks. The connection receipt shows the server-reported software, hostname, account and saved revision. Choose **Connection profile → Disconnect** to close the session.

## Connect to SQL Server

Choose **New connection**, then **SQL Server**. Enter the database host and port, an optional database name and your SQL login. An empty database field starts in `master`. Enter the password through **Open native entry**, then choose **Test connection**, **Save profile** and **Connect**. Verified TLS checks the database certificate and hostname. Choose a private CA under **Transport & trust** when needed. **Plain text** requests an unencrypted database connection, subject to the server’s encryption policy. The test and connection show the transport negotiated with the server.

Expand the connected server in Explorer to choose an accessible database. Opening another database or choosing **Open in New Window** uses the saved login while its credential is available. SQL editors and Table Data open their own sessions for the selected database. Each editor tracks its own transaction and supports T-SQL batches, ordered result sets and cancellation.

## Use a saved MongoDB profile

1. Choose **Explorer → New connection → MongoDB**. Enter a profile name, environment, host and port. The default port is 27017. Set an initial database if desired. For a local server without authentication, choose **No authentication**. For a password login, enter its database user. If the user was created in another database, clear **Same as database** and enter its authentication database.
2. Open **Transport & trust** and choose the encryption the server expects. Verified TLS checks the certificate chain and hostname using the driver’s default trusted roots. For a private CA, choose **Choose CA file…** and select a certificate-only PEM file. Inspect its name and full SHA-256 digest. Saving keeps the selected contents locally, so moving the source file later does not break the connection.
3. For password authentication, click **Open native entry**. Check the endpoint, login database, account and trust identity in the native window. Choose device storage to reconnect after restarting the app, or **This session only** to keep the password in memory until exit.
4. **Test connection** authenticates and closes its temporary session. **Save profile** stores the profile locally and works offline. **Connect** starts a fresh session. Expand the server and a database to browse collections. Disconnect before editing the active profile. Changes to the endpoint, user, authentication database, transport or CA require a matching credential for the new target. Display-name and environment changes preserve a matching attachment.

If another app instance changes this profile, reload its current revision before testing or connecting again. A read tied to the earlier revision expires, including its cached document details.

## Use a saved Redis or Valkey profile

1. In **Explorer → New connection**, choose **Redis** or **Valkey**. Enter the profile name, environment, hostname and port. Choose the authentication mode and optionally enter an initial logical database. A fresh connection starts in DB 0. A nonzero index requires permission to run `SELECT` on the standalone server.
2. In **Transport & trust**, select plain text or verified TLS. For TLS, keep public certificate authorities or choose a private PEM CA through the native file picker. Verify the displayed SHA-256 fingerprint. The profile stores the selected CA contents on this device.
3. For an ACL login, choose **Open native entry**. Check the engine, endpoint, database, ACL user and trust shown in the protected window. Choose device storage or **This session only**. A session credential must be entered again after restarting the app.
4. Choose **Test connection**. A successful test closes its temporary connection. If the server permits `INFO server`, the receipt shows its reported engine and version. If the command returns `NOPERM`, the receipt identifies the engine as configured only. A server that identifies as a different engine or rejects the requested database cannot connect.
5. **Save profile** stores the settings. **Connect** opens Keys on the saved database. Choose **Start scan** when you want to read keys. Open the saved profile in Explorer to review the connected target and disconnect. Changes to the endpoint, ACL user, transport or CA require a matching credential.

## Route a MySQL, MariaDB, MongoDB, Redis or Valkey profile through SSH

Saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles can use the same bastion settings and host-key trust as PostgreSQL. SQLite and DuckDB open local files and have no SSH option.

1. Create or open the profile and enter the database **hostname as the bastion resolves it**, its port and the database credentials as usual. Choose the CA in **Transport & trust** when the server uses a private one.
2. In **Transport & trust**, turn on **Use bastion** and enter the bastion host, SSH port and SSH user. Load the SSH login key into your local SSH agent. DataStratum asks the agent for a public-key login only. It does not take SSH passwords or key files.
3. Choose **Test connection**. On first use, the receipt shows the bastion’s ED25519 fingerprint. Compare it with one obtained independently from the bastion administrator, enter it and choose **Compare and trust this host**. The pin covers that bastion host and port on this device, for every profile that uses it.
4. Test again, then save. **Connect** opens the workspace through the bastion.

Each database session opens its own private OpenSSH channel. This includes MySQL and MariaDB query and Data tabs and their control connections, SQL Server TDS sessions, MongoDB’s monitoring and pooled connections, and every Redis or Valkey socket. When using verified TLS, the driver checks the certificate against the profile’s database hostname and CA. MongoDB connects to the one saved server only, so topology discovery cannot reach other hosts through the bastion. A changed bastion key blocks every new session with **SSH host key changed** until you review the profile. If the bastion drops, the affected session reports a connection failure. Nothing is resent automatically. Disconnecting or quitting closes the session’s channels and its private loopback listener.

## Connect from environment variables

The desktop can also open one connection from variables in its process environment, without a saved profile. This is meant for scripted and test launches; a saved profile is the normal route.

### PostgreSQL

Set `PGHOST`, `PGUSER` and `PGDATABASE` in the native process environment, with `PGPORT` and `PGPASSWORD` as needed. Launch the executable with `--connect-env`. This launch path also accepts a PEM CA file through `PGSSLROOTCERT`. Saved profiles use the system trust store. With a separately managed tunnel, `PGHOSTADDR` can select its TCP address while `PGHOST` retains the certificate identity. Credential values stay outside the WebView. Set `DATASTRATUM_STATE_DIR` to use a separate private state directory for an isolated run.

### MongoDB

Start the desktop with `--connect-env --engine mongodb` and set `DS_MONGO_HOST`, `DS_MONGO_DATABASE`, `DS_MONGO_USERNAME` and `DS_MONGO_PASSWORD_FILE`. The port defaults to 27017 and the authentication database defaults to the working database. Override them with `DS_MONGO_PORT` and `DS_MONGO_AUTH_DATABASE`. Use `DS_MONGO_CA_FILE` for a private certificate authority. You can label the launcher target with `DATASTRATUM_CONNECTION_NAME` and set `DATASTRATUM_ENVIRONMENT` to `Development`, `Staging` or `Production`.

### Redis and Valkey

For an environment connection, launch the desktop executable with `--connect-env --engine redis` or `--connect-env --engine valkey` for a standalone endpoint. The release app verifies the TLS certificate and hostname. It opens logical database 0. Supply these native process settings before starting the app.

| Setting | Purpose |
| --- | --- |
| `DS_KEY_HOST` | Single server hostname or IP address covered by the certificate |
| `DS_KEY_PORT` | Server port, default 6379 |
| `DS_KEY_USERNAME` | ACL username |
| `DS_KEY_PASSWORD_FILE` | File containing the account password. A single final line ending is removed. |
| `DS_KEY_CA_FILE` | Optional PEM certificate authority for a private endpoint |

### SQL Server

The environment launcher remains available with `datastratum-desktop --connect-env --engine sqlserver`. The Linux x64 workbench fixture uses SQL Server 2022 CU20. SQL Server 2025 has not been tested. [Environment settings](../../apps/cli/README.md) · [Driver limits and conformance](../../crates/sqlserver/README.md)
