# MongoDB, Redis and Valkey

After connecting, choose a collection or **Browse keys** to load the first page. Review the target and the proposed changes before you apply them.

If you press **Tab** on an invalid MongoDB cell or Redis or Valkey hash value, the editor keeps your input and focuses **Stage**. The change stays unstaged. Click back into the value to correct it, or press **Escape** to cancel the edit.

| Task | MongoDB | Redis and Valkey |
| --- | --- | --- |
| Find data | [Jump to column](#browse-a-mongodb-collection) by name. | [Search keys](#browse-redis-and-valkey-keys) or choose **Group prefixes**. |
| Add | **Insert document…** | **Add string key…** |
| Edit | Use the [pencil beside the ID](#edit-a-mongodb-document) for several fields or **F2** on an editable cell. | Choose **Edit** on the row or press **F2** for a [string](#edit-a-redis-or-valkey-string) or [hash](#browse-redis-or-valkey-hash-fields). |
| Delete | Check up to 24 rows and choose **Delete selected**. | Open one key for **Delete key…**, or check up to 24 rows and choose **Delete selected**. |

If a write loses its reply, [check for a receipt](#recover-a-missing-reply) before doing anything else.

## Recover a missing reply

If the app loses its connection to the desktop host during a grid or validator write, it looks up the original review ID. **Check for receipt** repeats only that lookup. If the host still has no receipt, the database may have made the change. Keep the ID, check the target independently and avoid resubmitting. In particular, inserting the same document again without an explicit ID could create a duplicate.

If the host recorded **Outcome unknown**, use the verification action in the receipt. You can close it and return from the affected collection or key browser in the same workspace. Redis and Valkey may need a new session for that same source. Closing the connection or quitting can remove the recovery controls. Unresolved changes stay in memory for the active workbench.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/recovery-dark.png">
  <img src="../images/recovery-light.png" width="1280" alt="A simulated Redis write with an unknown outcome and the Verify current state action.">
</picture>

## Browse a MongoDB collection

[Find a field in a wide collection](https://www.youtube.com/shorts/jredufui5ds) (YouTube, 0:37)

Choose a collection on Home or in **Explorer**. Its first page opens immediately. To find a collection in a long list, search the loaded names. Press **Enter** on a single match. If there are more collections, load the next batch before ruling out a name. Views and time series collections are excluded because their `_id` values may repeat, which can cause paging to skip documents.

The grid opens at full width. Choose a cell to select its document.

- Enter a field name in **Jump to column**. An exact match takes you to the column. If the grid has no preview for that field in the selected row, the inspector checks the document and can take you to another field page.
- When the grid shows only similar names, choose **Jump** beside a column or press Enter in **Grid layout…** to search the selected document. For example, another row might show `price_history` while this one contains `price`. If a fresh search finds only partial matches, check the highlighted name before editing.
- **Grid layout…** also lets you show or hide loaded fields and switch to compact rows. Drag a header edge to resize. The checkbox and `_id` stay visible as you scroll.
- Use the arrow keys to move between available cells. **Home** and **End** go to the first and last available cells in the row.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-browse-dark.png">
  <img src="../images/mongodb-browse-light.png" width="1280" alt="MongoDB orders grid with the pencil beside the selected document ID and Jump to column above the grid.">
</picture>

*To edit an order, choose the pencil beside its ID. To compare a field across orders, use **Jump to column**. This browser example uses fictional documents.*

Choose **Inspect document**, press Enter on a cell or click its `_id` to see fields, native BSON types and exact values. On a large screen you can drag the divider or focus it and press the arrow keys. On smaller screens the document fills the workspace. **Back to documents** or Escape returns to the grid and its page controls.

The grid previews up to 48 distinct field names from the page. Each document contributes eligible names from its first 13 BSON entries, typically `_id` and 12 other fields. A dash means the preview has no value for that cell. Click the dash to check whether the field exists.

To compare a field, search for its name and choose **Previous document** or **Next document**. The search follows you through the current page of documents. An exact lookup for `status` stays on that name even if the next document only has `status_history`. **Clear search** shows the other fields in the current group.

**Find a field** filters the current group of up to 100 fields. For several matches, narrow the search or use **Previous fields** and **Next fields**. The edit controls remain at the top as you scroll through the values. **Canonical Extended JSON** opens the textual projection. **Fields** uses the original BSON to distinguish an Int64 from an embedded document with a field named `$numberLong`.

Choose **Filter…** and pick a field from the page or type a literal top-level field name. In **Simple**, check the BSON type and enter the value directly. Use `paid` for a String or `1` for an Int64. If a field has different types across the page, choose the one you want. **Null** matches a present BSON null. Apply the filter to read the matching documents. **Find _id…** accepts an identity in its displayed type, including the 24 hexadecimal characters of an ObjectId.

Choose **Extended JSON** for an exact value such as `{"$numberLong":"1"}`, a binary subtype or a quoted string with escaped line endings. Switching back to **Simple** is available when the value can be represented there without losing information. For an exact `bson:` identity from a row, use **Extended JSON** in **Find _id…**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-filter-dark.png">
  <img src="../images/mongodb-filter-light.png" width="1280" alt="MongoDB filter using the top-level status field and the text paid.">
</picture>

### Move through large collections

**First**, **Previous**, **Next** and **Last** use the sort field and `_id` to move between pages. The default order is `_id`. **Last** works without a count. To jump to a known record, **Go to _id** accepts a 24-character hexadecimal ObjectId, an integer, text or Extended JSON such as `{"$oid":"000000000000000000000001"}`.

If you see **about** next to the total, you can keep paging. DataStratum counts matches automatically when the collection size estimate is at most 100,000 documents. For larger collections or an unavailable estimate, choose **Count matching rows** when you need an exact total. A filter hides the unfiltered estimate.

After five seconds a slow read offers **Keep waiting** and **Cancel**. Cancel requests a stop on the server. A cancelled open offers **Try again**. **Refresh** goes back to the beginning. If a page reaches a byte or representation limit, you can still inspect the complete documents that arrived. After a session change, reopen the collection.

### Choose a sort field

**Sort field** orders documents by a top-level field. Ties use `_id` in the same direction. Missing values sort as null, and `undefined` sorts just before null. If any matching document has an array in the sort field, use `_id` or another field.

- **A slow first page after sorting** can mean the app is checking for arrays. This can read all matching documents once. An index that MongoDB reports as free of arrays can avoid the check. A connection through `mongos` always does the check, including for unsharded collections.
- **Slow pages deep in a collection** can indicate an index mismatch. With an index on exactly the sort field and `_id`, such as `{label: 1, _id: 1}`, the read can start at the page boundary. Use simple collation and both fields ascending or both descending. One such index supports both directions. Other indexes and connections through `mongos` can require reading the entries before that page.
- **A change in paging speed** can follow an index replacement or an array appearing in the field. DataStratum rechecks index eligibility on each page. If the index stops qualifying, the app uses the fallback for subsequent pages until you change the sort or filter.

## Edit a MongoDB document

[Edit a MongoDB document](https://www.youtube.com/shorts/OVo0TZ4UmYs) (YouTube, 0:37)

1. Choose the pencil next to the document ID. You can also select a cell and choose **Edit document…** to start on that field when possible.
2. Change one or more supported fields. The ID stays read-only. Search the loaded fields or use **Next fields** and **Previous fields**. The form keeps your edits as you search and change pages.
3. Choose **Review changes…** or press **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux. Check the target, document ID, types and each old and new value. A review can contain up to 24 changes in one document.
4. Choose **Apply change** once, then **Close and refresh**.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-edit-dark.png">
  <img src="../images/mongodb-edit-light.png" width="1280" alt="Edit document form with the order status changed to packed and the immutable ID displayed.">
</picture>

The form includes eligible scalar fields from the grid and a page of up to 100 top-level fields from this document. When you see **Find on field page**, press **Enter** in the search box or choose that button to check a field’s native type and editability. To review later, use **Stage changes**, then **Save Document** followed by the document number.

For a single cell, double-click it or press **F2**. Use **⌘+Enter** or **Ctrl+Enter** to review directly, or **Stage** to keep a local draft. In a string cell, Shift+Enter adds a line break. Strings containing a carriage return or NUL open as quoted JSON to preserve those characters.

Dates accept a UTC date such as `2026-10-31` (midnight UTC), an ISO timestamp such as `2026-10-31T09:15:00.125Z` or signed 64-bit epoch milliseconds. Dates that cannot round-trip through the timestamp display keep their exact milliseconds.

Before applying a change, check the exact field names. The review escapes ambiguous spaces, so `cost` and `"cost\u0020"` refer to different fields. A typed Double such as `1e2` appears as `100.0` for review. If a number would lose significant digits, use an appropriate exact BSON type instead.

### Insert or delete a document

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-insert-dark.png">
  <img src="../images/mongodb-insert-light.png" width="1280" alt="Insert document form with a large integer stored as Int64 and a string status.">
</picture>

For a new document use **Insert document…**. Give each field a unique name and choose its BSON type. Leaving out `_id` generates an ObjectId. If every field is blank the document contains only that ID. To remove documents, check the rows, choose **Delete selected** and verify the identities before confirming deletion.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-delete-dark.png">
  <img src="../images/mongodb-delete-light.png" width="1280" alt="Review document deletion with the selected MongoDB document ID and database visible.">
</picture>

If the document grid reports **Outcome unknown**, choose **Verify current documents** before considering any more changes. If you closed the receipt first, choose **View uncertain document write** to return to it. Verification reads what is present now. The original outcome can remain unknown even if a document matches your proposal. Refreshing may ask you to clear drafts on this page. This only discards the local edits.

### Edit an exact Int64 value

For a guarded edit to an Int64 field, use the document inspector.

1. Open a collection, choose a document with an ObjectId, and select an existing top-level Int64 field in **Fields**. Choose **Edit field…** and enter the signed integer in decimal digits. The editor shows the full value, including digits beyond JavaScript’s safe integer range.
2. Choose **Stage change**, then **Review change**. Check the connection, database user, collection, document ID and exact old and new values. **Apply change** updates that field only if MongoDB still finds the same document and the field retains its original BSON type and value. Choose **Reload document** after a successful change. When the new page confirms the same ObjectId, the inspector looks for the exact field name. In 0.1.1, choose **Inspect document** after reloading. To change several fields at once, use the pencil beside the document ID.
3. If another writer changed the field, compare the observed and proposed values. **Reload and edit** reads the document again and keeps the proposed text for another explicit review. A known read-only grant or a confirmed MongoDB denial makes the collection read-only for that session.
4. If MongoDB’s acknowledgement is uncertain, choose **Verify on fresh session**. The workbench independently reads the same field. Finding the proposed value tells you what is stored at verification time. The original attempt retains its unknown outcome.

## Run a MongoDB aggregation

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-aggregation-dark.png">
  <img src="../images/mongodb-aggregation-light.png" width="1280" alt="Aggregation builder with a grouping stage and the generated pipeline.">
</picture>

1. Open a collection and choose **Aggregation…**. The initial pipeline counts all matching documents in one group. Choose **Edit group** to group by a literal top-level field, such as `tag`. Dots and a leading dollar sign are treated as part of the name.
2. To narrow the input, choose **Add match** and supply a field and one typed value. For example, `{"$numberLong":"7"}` matches BSON Int64 7. Use **Edit sort** for count order and **Edit limit** for the maximum number of output groups, from 1 to 100. The pipeline uses simple collation and orders equal counts by ascending group key.
3. Review **Generated pipeline** and choose **Run pipeline**. Select a result to see its full canonical Extended JSON. Counts retain all Int64 digits. A size or representation boundary stops the read and keeps the complete groups already returned.
4. Changing a stage updates **Draft**. **Last run** shows the pipeline for the earlier result until you run again. Use **Cancel** during a run and wait for the native outcome. If the source session changes, reopen the aggregation on its original target before running it again.

## Browse Redis and Valkey keys

[Continue a Redis search after an empty batch](https://www.youtube.com/shorts/_FKfDTl2b9s) (YouTube, 0:35)

Choose **Browse keys** on Home or in Explorer to start one scan. If you opened an idle browser, choose **Start scan**. **Scan next** requests one more server batch. A batch can be empty and still have a continuation. A key can appear again in a later batch. **Restart scan** begins a new iteration. At a size limit the browser keeps the complete keys it has read while the session is usable. When the account lacks permission for `INFO server`, a sufficiently large unread reply can end the session. A lost session clears its batch and selections. Choose **Open new session**, then **Start scan** to continue on a fresh connection.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-browse-dark.png">
  <img src="../images/redis-browse-light.png" width="1280" alt="Redis names grouped by prefix with the selected pickup key, native type, time to live and value.">
</picture>

Select a key to inspect its exact bytes. **Native type** and **Time to live** show separate server observations. A positive or zero `PTTL` is the remaining time in milliseconds at the time of the read. `-1` means persistent and `-2` means absent. **Inspect again** reads the selected key again. A string preview retains up to 4 KiB. Hex and Base64 preserve every displayed byte, including NUL and invalid UTF-8. The UTF-8 view becomes available when the retained bytes decode strictly.

Type part of a name in **Find keys…** and press Enter to search for that literal text. Use **Filter…** for a native glob or **Find exact…** for a byte-exact name. **Scan by prefix…** starts a new scan for a repeated prefix when one is available. Counts in this menu describe the current batch.

A filtered search skips empty batches until one contains matches. It checks up to 20 batches per action and stops starting new reads after two seconds. A batch already in flight can take longer. **Search more** continues from the current cursor. **Stop search** or leaving the keys view stops after the current batch. An empty batch with a continuation means there may still be matches. A normal unfiltered scan still returns one batch. Searching never reads the values of the matching keys.

In **Find exact…** and **Filter…**, press **Enter** to search. Use **Shift+Enter** for a line break. Switching among UTF-8, Hex and Base64 converts the same bytes. Finish an incomplete sequence before switching. When a name cannot be displayed losslessly as text, use one of the byte formats.

**Sort this batch** and **Group prefixes** rearrange the names you already have. Grouping uses repeated, colon-delimited prefixes near the beginning of a key. Checked groups stay open. Selecting all while grouped includes only expanded keys. **Wrap names** shows long names across multiple lines. Open a key to see its full escaped name and bytes. Use **Previous key** or **Next key** to inspect another visible key in the current batch. Drag the divider to adjust the list width, or choose **Back to keys** to close the inspector.

Choose **Add string key…** to enter a name and value. **⌘+Enter** or **Ctrl+Enter** opens the review. Check both byte strings, including any empty value, before applying. To remove one key, open it and choose **Delete key…**. To remove several, check up to 24 keys and choose **Delete selected**. Check the database and full key names before confirming. Use **Browse fields** on a hash to open **Hash fields**. There you can search and sort field names, insert a field and review edits or deletions.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-add-dark.png">
  <img src="../images/redis-add-light.png" width="1280" alt="Add string key form with the name shop:shipping:zone and proposed value West.">
</picture>

If a grid change returns **Outcome unknown**, use **Verify current state** to read the current data. A second verification attempt after an error is another read. To return to a closed, unverified receipt, choose **View uncertain key write** or **View uncertain field write** in the same workspace. Check the observation before deciding whether to make any further change.

To check which server reported its version, open **Connection profile** and look under **Server identity**. When the account can read `INFO server`, the profile shows the engine and version. **Configured only · INFO denied** means DataStratum can show only the engine you chose.

The workbench requests `SCAN`, `TYPE`, `PTTL` and `GETRANGE` under the connected account. A permission error identifies the operation that the server denied.

## Edit a Redis or Valkey string

[Edit a Redis string in the key list](https://www.youtube.com/shorts/7YHbRFXNLio) (YouTube, 0:39)

1. Choose **Edit** on the key’s row, double-click the key or focus it and press **F2**.
2. Enter the replacement. Choose **Review change…** or press **⌘+Enter** or **Ctrl+Enter**. Check the exact key, both byte sequences, the environment, endpoint, database, ACL user and session.
3. Choose **Apply change** once. DataStratum checks the type and original bytes on the same connection. It preserves the expiry in effect at write time. Persistent keys stay persistent.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/redis-edit-dark.png">
  <img src="../images/redis-edit-light.png" width="1280" alt="Redis key list grouped by prefix, with an editor showing the selected key, replacement pickup time and original value.">
</picture>

*Here the pickup time for `shop:shipping:next-pickup` changes from `Monday, 08:30` to `Monday, 09:30`. **Review change…** takes you to the comparison before anything is written. This browser example uses fictional keys.*

**After saving.** Choose **Inspect again** to read the current bytes and expiry. When the same session returns a complete editable string for the same key, you can edit it again or choose **Delete key…**. In 0.1.1, choose **Back to keys** and reopen the key to delete it. To remove several keys, return to the list, check the rows and choose **Delete selected**.

**When Edit opens the inspector.** A string needs a complete value of up to 4,096 bytes and no known write restriction. A hash opens its fields. Inspect other types or incomplete values to see what the server returned.

**Text and binary values.** Readable strings open as UTF-8. Binary data and text with controls that could change during editing open as Hex. Hex or Base64 preserve exact bytes such as carriage returns. To write zero bytes, select **Use empty string**.

**Cancel or review later.** Choose **Back to edit** or press Escape in a direct review to keep the replacement in the editor. **Cancel** there returns to the original value without a pending change. Choose **Stage change** for later review. Escape from that review returns to the staged proposal.

**If the key changes.** A competing write can abort the edit. Choose **Inspect again** and review any new proposal against the fresh read. If the connection ended before Apply, open a new session and review the key there.

**If the server’s acknowledgement was lost.** Choose **Verify in fresh session** to read the current bytes independently. The original write keeps its unknown outcome. Verification requires the same server run ID when available.

Native ACLs govern every command. The guarded edit uses `WATCH`, `TYPE`, `GETRANGE`, `MULTI`, `SET … XX KEEPTTL` and `EXEC`. Conflict cleanup may use `UNWATCH` or `DISCARD`. A fresh observation groups `TYPE` and bounded `GETRANGE` in a read-only transaction so an empty string can be distinguished from an absent key. The same socket then checks `PTTL`. An ACL denial for the expiry leaves the observed bytes available.

## Browse Redis or Valkey hash fields

[Change one field in a Valkey hash](https://www.youtube.com/shorts/MCNXH7luciQ) (YouTube, 0:37)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/hash-dark.png">
  <img src="../images/hash-light.png" width="1280" alt="The Hash fields tab with the field names for one selected Valkey key.">
</picture>

1. Use **Edit** on a hash row or inspect the hash and choose **Browse fields**. The new **Hash fields** tab requests one batch of field names. You can return to Keys and inspect another key while the tab retains its original hash. **Source** shows the exact binary key, database, connection revision, account and session.
2. Use **Scan next** to continue, including after an empty batch with a continuation. **Restart scan** begins again at cursor zero. Results follow server order, and an iteration can return a field more than once. A scan retains up to 256 names, 128 KiB of name bytes, and 4 KiB per name.
3. Click a field or focus it and press Enter to read its current value. The arrow keys move focus in the list without issuing a read. In the inspector, **Previous field** and **Next field** read adjacent fields in this batch. Use Hex, Base64 or UTF-8 for valid text. **Read again** checks the field again. An empty value contains zero bytes. A nil reply means the field or its parent hash may have disappeared.
4. Values over 4,096 bytes show the declared size. With a verified server identity, the list stays usable after the oversized value's dedicated connection closes. If the account could not establish server identity, an oversized reply closes the shared session. **Reopen key session** restores the pinned key and waits for **Start field scan**.

To change a field, use the pencil in its row or press **F2**. The editor reads that field first. Readable text opens as UTF-8 and binary data opens as Hex. Choose **Review…** or press **⌘+Enter** or **Ctrl+Enter** to check the change. To prepare multiple fields, stage up to 24 and use **Save hash fields**. Check the key and field names before applying.

Choose **Source** to confirm the connection, logical database and exact key bytes. Press **Escape** or choose **Close** to return to **Source**.

A server must accept `HSCAN … NOVALUES` for field discovery. The account needs `HGET` to read a selected value. Both permissions are evaluated at the time of the request.
