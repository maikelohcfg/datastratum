# Redis

[Find, edit, create and delete Redis keys](https://www.youtube.com/watch?v=Np6agQ8kZVY) (YouTube, 6:59)

## Find a key

1. Choose **Redis**. Check [the ACL user and database number](../guide/connections.md#use-a-saved-redis-or-valkey-profile), then **Save and connect**. A fresh connection starts in DB 0 unless you choose another database.
2. Choose **Browse keys**. In **Find keys…**, type part of the name, for example `shipping`, and press **Enter**. Choose **Search more** while the cursor continues. Use **Find exact…** if you know the entire name.
3. Choose **Group prefixes** for repeated names or **Wrap names** to see long keys. Drag the divider to widen the list. Select a key for its type, bytes and expiry.

## Change a string

Press **F2** on a string key or choose **Edit** on its row. Enter the replacement, press **⌘+Enter** on Mac or **Ctrl+Enter** elsewhere and check the original and proposed bytes. Choose **Apply change** once. A successful change preserves the expiry in effect when written.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-edit-dark.png">
  <img src="../images/redis-edit-light.png" width="1280" alt="Grouped Redis keys with the pickup time selected for a string edit.">
</picture>

## Add or remove a key

Choose **Add string key…** for a new name and value. To delete, open a key and choose **Delete key…**. For several keys, check the names and choose **Delete selected**. Recheck the full names and database in the review. Removing a hash key removes the entire hash. To remove a single field, open **Browse fields** instead.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-delete-dark.png">
  <img src="../images/redis-delete-light.png" width="1280" alt="Review of one Redis key selected for deletion, with the full key name and logical database.">
</picture>

- [Add and delete keys, inspect binary values and continue a scan](../guide/documents-and-keys.md#browse-redis-and-valkey-keys)
- [Resolve conflicts or a lost reply](../guide/documents-and-keys.md#edit-a-redis-or-valkey-string)
- [Work with a hash](../guide/documents-and-keys.md#browse-redis-or-valkey-hash-fields)
