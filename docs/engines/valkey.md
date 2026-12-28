# Valkey

[Edit a field in a Valkey hash](https://www.youtube.com/watch?v=IidUHBK54aA) (YouTube, 5:00)

## Choose a logical database

Open **Valkey** and set **Logical database**. The example uses DB 1. Leave it at zero if you need the default. A nonzero index needs permission to run `SELECT` on the server.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/valkey-connection-dark.png">
  <img src="../images/valkey-connection-light.png" width="1280" alt="Valkey profile with logical database 1 and a named ACL user over verified TLS.">
</picture>

## Browse a database

1. Choose **Valkey**. Check [the server, ACL account and database](../guide/connections.md#use-a-saved-redis-or-valkey-profile). Choose **Test connection** if you want to check identity first. **Configured only · INFO denied** means the account could not read the server identity.
2. Choose **Save and connect → Browse keys**. Type part of a name in **Find keys…** and press **Enter**. Choose **Group prefixes** to shorten repeated parts.
3. Select a key and check its native type. Use **Scan next** to continue a scan even when a batch is empty and the cursor continues.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/valkey-dark.png">
  <img src="../images/valkey-light.png" width="1280" alt="Valkey key browser showing groups of keys with shared shipping prefixes.">
</picture>

## Edit a single hash field

Choose **Edit** on a hash or open **Browse fields** in its inspector. Select a field to fetch its current value. Check **Source** for the parent key and logical database. Review the field name and value before applying a change. **Delete key…** in the key browser would remove the whole hash.

For a string, use **F2** on the key. Check the complete original and replacement before applying. For binary data choose Hex or Base64 to preserve exact bytes.

## Understand a keyspace

Choose **Keyspace diagram** to see observed groups by key prefix and native type. The capture is bounded. Use **Browse keys** and **Find exact…** when you need to verify a specific name. The example below shows the same workflow on Redis.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-diagram-dark.png">
  <img src="../images/redis-diagram-light.png" width="1280" alt="Keyspace diagram showing an observed group of Redis keys and its inspector.">
</picture>

- [Browse and change fields within a hash](../guide/documents-and-keys.md#browse-redis-or-valkey-hash-fields)
- [Edit a string and check its expiry](../guide/documents-and-keys.md#edit-a-redis-or-valkey-string)
- [Add and remove keys](../guide/documents-and-keys.md#browse-redis-and-valkey-keys)
