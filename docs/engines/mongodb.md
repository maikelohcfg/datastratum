# MongoDB

[Find fields and edit MongoDB documents](https://www.youtube.com/watch?v=vugNSU9ItAs) (YouTube, 7:59)

## Find a field in a wide collection

1. Choose **MongoDB** and check [which database authenticates the user](../guide/connections.md#use-a-saved-mongodb-profile). Choose **Save and connect**, then open a collection. The first page loads when you select it.
2. Use **Jump to column** to find a loaded field. For more options open **Grid layout…**. Type the field name into **Find loaded columns**.
3. If the preview missed a field, choose **Search selected document**. Check the selected `_id` and inspect the field's exact BSON type. Different documents can have different fields.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-fields-dark.png">
  <img src="../images/mongodb-fields-light.png" width="1280" alt="The field label_132 found in Document details beyond the preview of a wide MongoDB collection.">
</picture>

## See the shape of a collection

Choose **Collection diagram** to see fields and types from a small sample. Inspect individual documents when a field is missing or has different types across records. [Diagram coverage](../guide/table-data.md#explore-the-live-database-diagram) explains what the sample includes.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/mongodb-diagram-dark.png">
  <img src="../images/mongodb-diagram-light.png" width="1280" alt="Collection diagram with sampled MongoDB fields and the collection inspector.">
</picture>

## Edit a document

Press **F2** on a supported cell for one value. For several values choose the pencil beside the document ID. Search the fields, change the values and choose **Review changes**. Check the document ID, types and values before applying once. The `_id` itself stays fixed.

- [Page, filter and sort a collection](../guide/documents-and-keys.md#browse-a-mongodb-collection)
- [Edit, add or delete documents](../guide/documents-and-keys.md#edit-a-mongodb-document)
- [Build an aggregation](../guide/documents-and-keys.md#run-a-mongodb-aggregation)
