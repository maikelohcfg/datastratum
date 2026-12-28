# DuckDB

[Analyze sales by region in DuckDB](https://www.youtube.com/watch?v=MfFj4OPsLt8) (YouTube, 6:00)

## Preview a database

1. Choose **DuckDB → Choose file…**. Select a local database and check its path. Leave **Read only** selected to explore. Choose **Open database**.
2. Select a table to browse it. For a quick sample, choose a table on the connection receipt and select **Preview rows**. The preview includes at most 25 rows and 128 KiB of encoded values.
3. For a query, choose **New query**. Check the table in the generated SELECT before **Run statement**. Inspect the result limits and use **Inspect value** for exact decimals and integers.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/duckdb-dark.png">
  <img src="../images/duckdb-light.png" width="1280" alt="DuckDB connection receipt with the selected local table and a two-row preview.">
</picture>

## Work with changes or a second file

Only open a database **Read and write** when you intend to change it. Eligible keyed tables support single-cell saves and reviewed inserts and deletions. If another process holds a write lock, close its connection or open a read-only copy.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/duckdb-edit-dark.png">
  <img src="../images/duckdb-edit-light.png" width="1280" alt="An exact BIGINT in the DuckDB cell editor with its row key, Save cell and Cancel.">
</picture>

Use **Tools → Join DuckDB & Parquet** to analyze copies together. Check the columns, types and amount of data before copying each source.

- [Preview a database and handle file access errors](../guide/local-files.md#preview-duckdb-databases-and-parquet-files)
- [Browse a large table](../guide/table-data.md#large-duckdb-tables-and-parquet-files)
- [Join two local datasets and chart totals](../guide/local-files.md#join-a-duckdb-table-with-a-parquet-file)
