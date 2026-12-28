# Parquet

[Query Parquet files and join them with DuckDB tables](https://www.youtube.com/watch?v=ve5TJlH2R5k) (YouTube, 6:00)

## Open a file and inspect rows

Choose **Parquet → Choose file…**, check the path and choose **Open Parquet**. Select **Browse data** for rows, filters and sorting. For a quick sample choose **Preview rows** on the connection receipt. The selected file stays read-only.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/parquet-dark.png">
  <img src="../images/parquet-light.png" width="1280" alt="Parquet file open in the read-only grid with columns and page controls.">
</picture>

## Run a query

Choose **New query** from the file's connection receipt. The editor uses the relation `selected_file` for that file. Try this statement, then choose **Run statement**.

```sql
SELECT * FROM selected_file LIMIT 10;
```

Check the path on the tab before interpreting the first ten rows. A second file needs its own query tab. If the original file moves, choose the file again and verify the draft before running it.

## Check the file schema

Choose **File diagram** to inspect native field types before writing a projection. Parquet files have no editable table relationships here.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../images/parquet-diagram-dark.png">
  <img src="../images/parquet-diagram-light.png" width="1280" alt="Parquet schema view showing fields for the selected file and their native types.">
</picture>

- [Query columns and aggregates](../guide/local-files.md#query-a-duckdb-table-or-parquet-file)
- [Browse wide files](../guide/table-data.md#large-duckdb-tables-and-parquet-files)
- [Join a copy with a DuckDB table](../guide/local-files.md#join-a-duckdb-table-with-a-parquet-file)
