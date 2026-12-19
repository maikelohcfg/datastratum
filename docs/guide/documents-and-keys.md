# MongoDB, Redis and Valkey

Document and key-value databases have their own browsing and editing rules. Every edit is staged and reviewed before it is written.

## Browse a MongoDB collection

Choose a visible collection in **Explorer**. Views and time series collections are not listed, and Table Data refuses one opened by name, for example from an approved assistant request: their `_id` need not be unique, so paging by it could skip documents. Select a document to see its fields, native BSON types and exact values. **Canonical Extended JSON** opens the textual projection. The **Fields** view uses the original BSON to distinguish a genuine Int64 from an embedded document containing a field named `$numberLong`.

Choose **Filter…** for a literal top-level field and a typed Extended JSON value, or **Find _id…** for an exact document identity. For example, `{"$numberLong":"1"}` matches a BSON Int64 of value 1. A scalar `null` matches a present BSON null. **Sort field** sets the native ordering, with `_id` as the default. The pager under the documents moves **First**, **Previous**, **Next** and **Last** by `_id`, or by the sort field and `_id`, so **Last** needs no count. Documents with the same sort value follow `_id` in the sort's direction, so one index on the field and `_id`, such as `{label: 1, _id: 1}`, serves both directions. With that index every page is fast, also one far from either end reached with **Go to _id**: the read starts its index scan at the page boundary. The index must hold exactly the field and `_id`, both ascending or both descending, with the simple collation. With another index, or through a sharded cluster's `mongos`, a page far from either end still reads every index entry before it. A missing sort field sorts as null and an `undefined` value just before null, as MongoDB sorts them. A sort field that holds an array in any matching document cannot be used for paging, because MongoDB sorts an array by one of its elements; sort by `_id` or another field instead. To find out, the first page of a new order reads every matching document once, which can take seconds on a large collection. An index on the sort field that MongoDB reports as holding no arrays makes that read unnecessary, except through a sharded cluster's `mongos`: there the read always runs, even for a collection that is not sharded, so a slow first page of a sorted order is expected. **Go to _id** takes Extended JSON such as `{"$oid":"…"}`, a 24-digit ObjectId, an integer or text. The pager shows the collection's approximate size, counts small collections when they open, and **Count matching rows** counts the rest. A read that takes more than five seconds offers **Keep waiting** and **Cancel**; Cancel stops it on the server. This includes opening a collection and applying a filter or sort; a cancelled open shows **Try again**. **Refresh** starts from the beginning. A size or representation limit leaves preceding complete documents available for inspection. A session change requires reopening the read.

## Edit a MongoDB document

In the collection grid, double-click an editable cell or press **F2**. Use **Insert document…** to supply typed fields or select documents and choose **Delete selected**. Review the exact document identities and values before applying a change. The server’s grants and the supported BSON types limit the available edits.

1. Open a collection, choose a document with an ObjectId, and select an existing top-level Int64 field in **Fields**. Choose **Edit field…** and enter the signed integer in decimal digits. The editor shows the full value, including digits beyond JavaScript’s safe integer range.
2. Choose **Stage change**, then **Review change**. Check the connection, database user, collection, document ID and exact old and new values. **Apply change** updates that field only if MongoDB still finds the same document and the field retains its original BSON type and value.
3. If another writer changed the field, compare the observed and proposed values. **Reload and edit** reads the document again and keeps the proposed text for another explicit review. A known read-only grant or a confirmed MongoDB denial makes the collection read-only for that session.
4. If MongoDB’s acknowledgement is uncertain, choose **Verify on fresh session**. The workbench independently reads the same field. Finding the proposed value tells you what is stored at verification time. The original attempt retains its unknown outcome.

## Run a MongoDB aggregation

1. Open a collection and choose **Aggregation…**. The initial pipeline counts all matching documents in one group. Choose **Edit group** to group by a literal top-level field, such as `tag`. Dots and a leading dollar sign are treated as part of the name.
2. To narrow the input, choose **Add match** and supply a field and one typed value. For example, `{"$numberLong":"7"}` matches BSON Int64 7. Use **Edit sort** for count order and **Edit limit** for the maximum number of output groups, from 1 to 100. The pipeline uses simple collation and orders equal counts by ascending group key.
3. Review **Generated pipeline** and choose **Run pipeline**. Select a result to see its full canonical Extended JSON. Counts retain all Int64 digits. A size or representation boundary stops the read and keeps the complete groups already returned.
4. Changing a stage updates **Draft**. **Last run** shows the pipeline for the earlier result until you run again. Use **Cancel** during a run and wait for the native outcome. If the source session changes, reopen the aggregation on its original target before running it again.

## Browse Redis and Valkey keys

Choose **Start scan**. **Scan next** requests one more server batch. A batch can be empty and still have a continuation. A key can appear again in a later batch. **Restart scan** begins a new iteration. At a size limit the browser keeps the complete keys it has read while the session is usable. When the account lacks permission for `INFO server`, a sufficiently large unread reply can end the session. A lost session clears its batch and selections. Choose **Open new session**, then **Start scan** to continue on a fresh connection.

Select a key to inspect its exact bytes. **Native type** and **Time to live** show separate server observations. A positive or zero `PTTL` is the remaining time in milliseconds at the time of the read. `-1` means persistent and `-2` means absent. **Inspect again** reads the selected key again. A string preview retains up to 4 KiB. Hex and Base64 preserve every displayed byte, including NUL and invalid UTF-8. The UTF-8 view becomes available when the retained bytes decode strictly.

Use **Filter…** for a native glob, **Find exact…** for a byte-exact name and **Sort this batch** to order the names already returned. **Insert string…** and **Delete selected** open a review before writing. The **Hash fields** tab offers the same lookup and batch sorting controls for field names, plus **Insert field…** and reviewed field edits and deletions.

The desktop uses `SCAN`, `TYPE`, `PTTL` and `GETRANGE` under the configured account. Permission errors identify the affected observation. If the account can read `INFO server`, the workbench displays the detected engine and version. Otherwise it labels the engine as configured.

## Edit a Redis or Valkey string

1. Open **Keys**, start a scan and inspect an existing string. **Edit string…** becomes available when the inspector has the complete value, up to 4,096 bytes, and the account has no known write restriction on that key.
2. Enter the replacement as Hex or Base64. To deliberately write zero bytes, select **Use empty string**. Choose **Stage change**, then **Review change**. Compare the exact key and both byte sequences, and check the environment, endpoint, database, ACL user and session.
3. Choose **Apply change** once. DataStratum watches the key, rechecks its type and original bytes, then replaces it on the same connection. The write retains the expiry in effect when it runs. A persistent key stays persistent. A competing change can abort the write.
4. For a conflict, choose **Inspect again**. An eligible fresh read lets you stage and review a new change. If the connection ended before Apply, open a new session and review the key there. If the server’s acknowledgement was lost, **Verify in fresh session** reads the current bytes independently. The original write keeps its unknown outcome. The fresh read requires the original server run ID to match when available.

Native ACLs govern every command. The guarded edit uses `WATCH`, `TYPE`, `GETRANGE`, `MULTI`, `SET … XX KEEPTTL` and `EXEC`. Conflict cleanup may use `UNWATCH` or `DISCARD`. A fresh observation groups `TYPE` and bounded `GETRANGE` in a read-only transaction so an empty string can be distinguished from an absent key. The same socket then checks `PTTL`. An ACL denial for the expiry leaves the observed bytes available.

## Browse Redis or Valkey hash fields

1. In **Keys**, inspect an existing hash, then choose **Browse fields**. The new **Hash fields** tab requests one batch of field names. You can return to Keys and inspect another key while the tab retains its original hash. **Source** shows the exact binary key, database, connection revision, account and session.
2. Use **Scan next** to continue, including after an empty batch with a continuation. **Restart scan** begins again at cursor zero. Results follow server order, and an iteration can return a field more than once. A scan retains up to 256 names, 128 KiB of name bytes, and 4 KiB per name.
3. Click a field or focus it and press Enter to read its current value. The arrow keys move focus without issuing a read. Use Hex, Base64 or UTF-8 for valid text. **Read again** checks the field again. An empty value contains zero bytes. A nil reply means the field or its parent hash may have disappeared.
4. Values over 4,096 bytes show the declared size. With a verified server identity, the list stays usable after the oversized value's dedicated connection closes. If the account could not establish server identity, an oversized reply closes the shared session. **Reopen key session** restores the pinned key and waits for **Start field scan**.

A server must accept `HSCAN … NOVALUES` for field discovery. The account needs `HGET` to read a selected value. Both permissions are evaluated at the time of the request.
