# Troubleshooting and recovery

Keep the affected tab open. Check its target, environment and last confirmed result. If a change may have reached the database, **verify the current state before trying again**.

[Diagnose connection, permission, TLS and SSH problems](https://www.youtube.com/watch?v=zY-e0K_i61g) (YouTube, 6:00)

## I cannot connect

1. Open the profile. Check the engine, host, port, database and account. For MongoDB check the authentication database too. For Redis and Valkey check the logical database number.
2. Check **Transport & trust** with the server administrator. For a certificate error, verify the hostname and trusted CA. For a changed SSH key, compare the complete fingerprint independently before trusting it.
3. Choose **Test connection**. Look for the native error code. A successful test ends its temporary session. Choose **Save and connect** to work with the database.
4. If you changed the target or sign-in details, use the native password prompt for that target. A session-only password expires on exit.

See [connections and authentication](connections.md#choose-encryption-and-authentication). For a local file, check [file access, locks and moved files](local-files.md).

In this SQL Server example, **Server code 18456** points to a rejected login. Check the login and account status with your administrator. Keep the certificate settings in place.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/connection-error-dark.png">
  <img src="../images/connection-error-light.png" width="1280" alt="The connection test reports Database authentication failed with server code 18456.">
</picture>

## Saved profiles and the sample database fail on Windows

The Microsoft Store build of 0.1.4 can reject Windows permissions on its own app data. A SQLite file that you choose yourself can still open. A new file starts with no tables. See [Create your first SQLite table](local-files.md#create-your-first-sqlite-table).

1. Keep the app installed. Resetting or uninstalling can remove settings and history. Keep your folder permissions private.
2. Check the [Microsoft Store edition](install.md#microsoft-store-package-on-windows) for updates. After updating, reopen DataStratum and choose **Reload profiles** if the message remains.
3. If the error persists, check free space and whether your Windows account can use its local app data and temporary folders. When reporting the issue, include your app version and the message, with personal paths and connection details removed.

## I cannot open a file

1. Confirm the path and format. If the file changed or moved, choose it again. For SQLite, choose **Open existing** when checking whether a previous create attempt succeeded.
2. If a database is busy, check for another writer before trying again. When you only need to inspect a file, select **Read only** where offered. Parquet is always read-only.
3. For a DuckDB write permission error, check the database and its parent folder. In the example, **Read only** lets you try browsing without opening the database for writes. See [local files and access modes](local-files.md).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/file-error-dark.png">
  <img src="../images/file-error-light.png" width="1280" alt="DuckDB refuses a writable open and offers a read-only retry after a permission error.">
</picture>

## I connected but cannot find my data

| Symptom | What to check |
| --- | --- |
| A table is missing | Expand the right database and schema. **Find data** covers loaded names. Confirm the login can list the object. |
| A grid looks empty | Check active filters and the current page. An edited value can move a row out of the filter. |
| A MongoDB field is missing | Use **Jump to column**, then **Search selected document**. Open the document to inspect its exact fields. A preview can omit fields. |
| Redis returns an empty batch | Check for a continuation. Choose **Search more** or **Scan next**. For a known key use **Find exact…**. |
| A result seems incomplete | Check the row and byte limits. A loaded page can cover a small part of the result. Review [export options](sql-editor.md#export-sql-results). |

## An edit is unavailable

Check the connection's access mode, the selected value's type and whether the row has a stable key. A query result or a generated column may be read-only. In MongoDB, leave `_id` unchanged and choose the pencil beside it. Parquet always opens read-only. For a database file you control, choose **Read and write** before opening it if you intend to edit.

## A save or transfer lost its reply

- **Rows and SQL** — Keep the original tab. Use the offered verification action or read the exact key from a fresh session. Check transaction state and compare the result with the proposed change. A matching current value alone cannot prove which transaction wrote it.
- **Documents and keys** — Open the [uncertain write receipt](documents-and-keys.md#recover-a-missing-reply) and choose **Verify current state** where available. Check the document ID or full key and database.
- **Transfers and jobs** — Check **Activity**, the [transfer receipt](data-movement.md) or [job history](workspaces.md#run-and-inspect-a-workspace-schedule). Verify each destination independently before repeating a step. An append can create duplicates.

If the outcome remains unclear, share the operation and sanitized error code with the database owner. Avoid sending credentials, private queries, customer records or unredacted screenshots.

## An assistant cannot see my database

Pairing identifies the client. Review [access, duration and revocation](mcp-clients.md#pairing-is-not-database-access) separately. For the built-in assistant, check the [provider and request preview](assistant.md) before sending anything.

## Get more help

Check [your version](versions.md) first. For a reproducible problem, [open an issue](https://github.com/maikelohcfg/datastratum/issues) with the app version, operating system, engine version and steps using fictional data. GitHub issues are public.
