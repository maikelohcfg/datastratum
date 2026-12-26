# MongoDB, Redis and Valkey

Document and key-value databases have their own browsing and editing rules. Every edit is staged and reviewed before it is written.

## Recover a missing reply

If the app loses its connection to the desktop host during a grid or validator write, it looks up the original review ID. **Check for receipt** repeats only that lookup. If the host still has no receipt, the database may have made the change. Keep the ID, check the target independently and avoid resubmitting. In particular, inserting the same document again without an explicit ID could create a duplicate.

If the host recorded **Outcome unknown**, use the verification action in the receipt. You can close it and return from the affected collection or key browser in the same workspace. Redis and Valkey may need a new session for that same source. Closing the connection or quitting can remove the recovery controls. Unresolved changes stay in memory for the active workbench.

## Browse a MongoDB collection

Choose a collection on Home or in **Explorer**. Its first page opens immediately. To find a collection in a long list, search the loaded names. Press **Enter** on a single match. If there are more collections, load the next batch before ruling out a name. Views and time series collections are excluded because their `_id` values may repeat, which can cause paging to skip documents.

The grid opens at full width. Choose a cell to select its document. **Jump to column** finds a name or part of a name. When no loaded column matches, the inspector searches the selected document for that term. For a unique name it can jump to another field page. If the name is ambiguous, narrow the search or use **Next fields**. Use **Grid layout…** to show or hide loaded fields and switch to compact rows. Drag a header edge to resize it. The checkbox and `_id` stay visible as you scroll. Arrow keys move between available cells, and Home and End go to the first and last available cells in the row.

Choose **Inspect document**, press Enter on a cell or click its `_id` to see fields, native BSON types and exact values. Use **Previous document** or **Next document** to step through this page without returning to the grid. On a large screen you can drag the divider or focus it and press the arrow keys. On smaller screens the document fills the workspace. **Back to documents** or Escape returns to the grid.

The grid previews up to 48 distinct field names from the page. Each document contributes eligible names from its first 13 BSON entries, typically `_id` and 12 other fields. A dash means the preview has no value for that cell. Inspect the document to check whether the field exists. **Find a field** searches the current group of up to 100 fields. For longer documents, move through the groups with **Previous fields** and **Next fields**. The edit controls remain at the top as you scroll through the values. **Canonical Extended JSON** opens the textual projection. **Fields** uses the original BSON to distinguish an Int64 from an embedded document with a field named `$numberLong`.

Choose **Filter…** and pick a field from the page or type a literal top-level field name. In **Simple**, check the BSON type and enter the value directly. Use `paid` for a String or `1` for an Int64. If a field has different types across the page, choose the one you want. **Null** matches a present BSON null. Apply the filter to read the matching documents. **Find _id…** accepts an identity in its displayed type, including the 24 hexadecimal characters of an ObjectId.

Choose **Extended JSON** for an exact value such as `{"$numberLong":"1"}`, a binary subtype or a quoted string with escaped line endings. Switching back to **Simple** is available when the value can be represented there without losing information. For an exact `bson:` identity from a row, use **Extended JSON** in **Find _id…**.

**Sort field** sets the native ordering, with `_id` as the default. The pager under the documents moves **First**, **Previous**, **Next** and **Last** by `_id`, or by the sort field and `_id`, so **Last** needs no count. Documents with the same sort value follow `_id` in the sort's direction, so one index on the field and `_id`, such as `{label: 1, _id: 1}`, serves both directions. With that index every page is fast, also one far from either end reached with **Go to _id**: the read starts its index scan at the page boundary. The index must hold exactly the field and `_id`, both ascending or both descending, with the simple collation. Each such page first asks MongoDB whether the index can still be used. If it was dropped or replaced, or a document now holds an array in the field, that page and the later ones read as without the index, and deep pages are slow again until you change the sort or filter. With another index, or through a sharded cluster's `mongos`, a page far from either end still reads every index entry before it. A missing sort field sorts as null and an `undefined` value just before null, as MongoDB sorts them. A sort field that holds an array in any matching document cannot be used for paging, because MongoDB sorts an array by one of its elements; sort by `_id` or another field instead. To find out, the first page of a new order reads every matching document once, which can take seconds on a large collection. An index on the sort field that MongoDB reports as holding no arrays makes that read unnecessary, except through a sharded cluster's `mongos`: there the read always runs, even for a collection that is not sharded, so a slow first page of a sorted order is expected. **Go to _id** takes Extended JSON such as `{"$oid":"…"}`, a 24-digit ObjectId, an integer or text. The pager shows the collection's approximate size, counts small collections when they open, and **Count matching rows** counts the rest. A read that takes more than five seconds offers **Keep waiting** and **Cancel**; Cancel stops it on the server. This includes opening a collection and applying a filter or sort; a cancelled open shows **Try again**. **Refresh** starts from the beginning. A size or representation limit leaves preceding complete documents available for inspection. A session change requires reopening the read.

## Edit a MongoDB document

Use the pencil next to the document ID, or select a cell and choose **Edit document…**. The form focuses the selected field when possible. Search the loaded editable fields and change one or more values. The ID is read-only. The form includes eligible scalar fields from the grid and a page of up to 100 top-level fields from this document. **Next fields** and **Previous fields** let you edit beyond the preview. Changing pages or the search keeps your input. When the form offers **Find on field page**, press **Enter** in the search box or choose that button to check the field’s native type and editability.

Choose **Review changes…** or press **⌘+Enter** on macOS or **Ctrl+Enter** on Windows and Linux. Check the target, document ID, types and each old and new value. Choose **Apply change** once, then **Close and refresh**. Each review covers up to 24 changed fields in one document. **Stage changes** lets you keep the edits in this workspace for later review through **Save Document**.

For a single cell, double-click it or press **F2**. Use **⌘+Enter** or **Ctrl+Enter** to review directly, or **Stage** to keep a local draft. In a string cell, Shift+Enter adds a line break. Strings containing a carriage return or NUL open as quoted JSON to preserve those characters.

Dates accept a UTC date such as `2026-10-31` (midnight UTC), an ISO timestamp such as `2026-10-31T09:15:00.125Z` or signed 64-bit epoch milliseconds. Dates that cannot round-trip through the timestamp display keep their exact milliseconds.

Before applying a change, check the exact field names. The review escapes ambiguous spaces, so `cost` and `"cost\u0020"` refer to different fields. A typed Double such as `1e2` appears as `100.0` for review. If a number would lose significant digits, use an appropriate exact BSON type instead.

For a new document use **Insert document…**. Give each field a unique name and choose its BSON type. Leaving out `_id` generates an ObjectId. If every field is blank the document contains only that ID. To remove documents, check the rows, choose **Delete selected** and verify the identities before confirming deletion.

If the document grid reports **Outcome unknown**, choose **Verify current documents** before considering any more changes. If you closed the receipt first, choose **View uncertain document write** to return to it. Verification reads what is present now. The original outcome can remain unknown even if a document matches your proposal. Refreshing may ask you to clear drafts on this page. This only discards the local edits.

For a guarded edit to an Int64 field, use the document inspector.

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

Choose **Browse keys** on Home or in Explorer to start one scan. If you opened an idle browser, choose **Start scan**. **Scan next** requests one more server batch. A batch can be empty and still have a continuation. A key can appear again in a later batch. **Restart scan** begins a new iteration. At a size limit the browser keeps the complete keys it has read while the session is usable. When the account lacks permission for `INFO server`, a sufficiently large unread reply can end the session. A lost session clears its batch and selections. Choose **Open new session**, then **Start scan** to continue on a fresh connection.

Select a key to inspect its exact bytes. **Native type** and **Time to live** show separate server observations. A positive or zero `PTTL` is the remaining time in milliseconds at the time of the read. `-1` means persistent and `-2` means absent. **Inspect again** reads the selected key again. A string preview retains up to 4 KiB. Hex and Base64 preserve every displayed byte, including NUL and invalid UTF-8. The UTF-8 view becomes available when the retained bytes decode strictly.

Type part of a name in **Find keys…** and press Enter to search for that literal text. Use **Filter…** for a native glob or **Find exact…** for a byte-exact name. **Scan by prefix…** starts a new scan for a repeated prefix when one is available. Counts in this menu describe the current batch.

A filtered search skips empty batches until one contains matches. It checks up to 20 batches per action and stops starting new reads after two seconds. A batch already in flight can take longer. **Search more** continues from the current cursor. **Stop search** or leaving the keys view stops after the current batch. An empty batch with a continuation means there may still be matches. A normal unfiltered scan still returns one batch. Searching never reads the values of the matching keys.

In **Find exact…** and **Filter…**, press **Enter** to search. Use **Shift+Enter** for a line break. Switching among UTF-8, Hex and Base64 converts the same bytes. Finish an incomplete sequence before switching. When a name cannot be displayed losslessly as text, use one of the byte formats.

**Sort this batch** and **Group prefixes** rearrange the names you already have. Grouping uses repeated, colon-delimited prefixes near the beginning of a key. Checked groups stay open. Selecting all while grouped includes only expanded keys. **Wrap names** shows long names across multiple lines. Open a key to see its full escaped name and bytes. Use **Previous key** or **Next key** to inspect another visible key in the current batch. Drag the divider to adjust the list width, or choose **Back to keys** to close the inspector.

Choose **Add string key…** to enter a name and value. **⌘+Enter** or **Ctrl+Enter** opens the review. Check both byte strings, including any empty value, before applying. To remove one key, open it and choose **Delete key…**. To remove several, check up to 24 keys and choose **Delete selected**. Check the database and full key names before confirming. Use **Browse fields** on a hash to open **Hash fields**. There you can search and sort field names, insert a field and review edits or deletions.

If a grid change returns **Outcome unknown**, use **Verify current state** to read the current data. A second verification attempt after an error is another read. To return to a closed, unverified receipt, choose **View uncertain key write** or **View uncertain field write** in the same workspace. Check the observation before deciding whether to make any further change.

The desktop uses `SCAN`, `TYPE`, `PTTL` and `GETRANGE` under the configured account. Permission errors identify the affected observation. If the account can read `INFO server`, the workbench displays the detected engine and version. Otherwise it labels the engine as configured.

## Edit a Redis or Valkey string

1. Choose **Edit** on the key’s row or focus it and press **F2**. DataStratum checks the key before opening the editor. A string must have a complete value of up to 4,096 bytes and no known write restriction. A hash opens its fields. For other types or incomplete values, check the inspector.
2. Enter the replacement as UTF-8, Hex or Base64. Readable strings open as text. Binary values and text with controls that could change during editing open as Hex. Use Hex or Base64 to preserve exact bytes such as carriage returns. To deliberately write zero bytes, select **Use empty string**. Choose **Review change…** or press **⌘+Enter** or **Ctrl+Enter**. Use **Stage change** only if you want to review later. Compare the exact key and both byte sequences, and check the environment, endpoint, database, ACL user and session.
3. Choose **Apply change** once. DataStratum watches the key, rechecks its type and original bytes, then replaces it on the same connection. The write retains the expiry in effect when it runs. A persistent key stays persistent. A competing change can abort the write.
4. For a conflict, choose **Inspect again**. An eligible fresh read lets you stage and review a new change. If the connection ended before Apply, open a new session and review the key there. If the server’s acknowledgement was lost, **Verify in fresh session** reads the current bytes independently. The original write keeps its unknown outcome. The fresh read requires the original server run ID to match when available.

**Back to edit** or Escape from a direct review keeps the replacement in the editor. **Cancel** there returns to the original value without a pending change. If you explicitly chose **Stage change**, Escape from its review returns to that staged proposal.

Native ACLs govern every command. The guarded edit uses `WATCH`, `TYPE`, `GETRANGE`, `MULTI`, `SET … XX KEEPTTL` and `EXEC`. Conflict cleanup may use `UNWATCH` or `DISCARD`. A fresh observation groups `TYPE` and bounded `GETRANGE` in a read-only transaction so an empty string can be distinguished from an absent key. The same socket then checks `PTTL`. An ACL denial for the expiry leaves the observed bytes available.

## Browse Redis or Valkey hash fields

1. Use **Edit** on a hash row or inspect the hash and choose **Browse fields**. The new **Hash fields** tab requests one batch of field names. You can return to Keys and inspect another key while the tab retains its original hash. **Source** shows the exact binary key, database, connection revision, account and session.
2. Use **Scan next** to continue, including after an empty batch with a continuation. **Restart scan** begins again at cursor zero. Results follow server order, and an iteration can return a field more than once. A scan retains up to 256 names, 128 KiB of name bytes, and 4 KiB per name.
3. Click a field or focus it and press Enter to read its current value. The arrow keys move focus in the list without issuing a read. In the inspector, **Previous field** and **Next field** read adjacent fields in this batch. Use Hex, Base64 or UTF-8 for valid text. **Read again** checks the field again. An empty value contains zero bytes. A nil reply means the field or its parent hash may have disappeared.
4. Values over 4,096 bytes show the declared size. With a verified server identity, the list stays usable after the oversized value's dedicated connection closes. If the account could not establish server identity, an oversized reply closes the shared session. **Reopen key session** restores the pinned key and waits for **Start field scan**.

To change a field, use the pencil in its row or press **F2**. The editor reads that field first. Readable text opens as UTF-8 and binary data opens as Hex. Choose **Review…** or press **⌘+Enter** or **Ctrl+Enter** to check the change. To prepare multiple fields, stage up to 24 and use **Save hash fields**. Check the key and field names before applying.

A server must accept `HSCAN … NOVALUES` for field discovery. The account needs `HGET` to read a selected value. Both permissions are evaluated at the time of the request.
