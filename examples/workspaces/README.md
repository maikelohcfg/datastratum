# Example workspaces

These folders are portable DataStratum workspaces with fictional data. Open one from the desktop app or pass it to the CLI. Tests and release checks also use them, so keep their contents stable.

| Folder | Contents |
| --- | --- |
| [`ecommerce-database`](ecommerce-database) | The smallest workspace: one connection profile without credentials and one saved query. |
| [`ecommerce-jobs`](ecommerce-jobs) | The same connection and query plus a scheduled backup job, a model, a schema baseline, a migration, a chart definition and a document. |

Connection files contain only an identifier, a driver and an environment label. They hold no host, user or password, so each person binds the profile to their own server and credentials.
