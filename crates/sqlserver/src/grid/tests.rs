//! Statement shapes for keyed paging. These run without a server; the comparisons
//! themselves are made by SQL Server.
use super::{GridPosition, GridTable, key_statement, page_statement};
use datastratum_core::{TableQuery, TableSort, Value};

fn table() -> GridTable {
    // id is the key; label is nullable text.
    GridTable::sample(
        &[("id", "bigint", false), ("label", "nvarchar", true)],
        &[0],
    )
}

fn composite() -> GridTable {
    GridTable::sample(
        &[
            ("tenant", "int", false),
            ("seq", "bigint", false),
            ("note", "nvarchar", true),
        ],
        &[0, 1],
    )
}

fn query(order: &[(i16, bool, bool)]) -> TableQuery {
    TableQuery {
        filters: Vec::new(),
        order: order
            .iter()
            .map(|&(column, descending, nulls_first)| TableSort {
                column,
                descending,
                nulls_first,
            })
            .collect(),
        limit: 25,
    }
}

fn sql(table: &GridTable, query: &TableQuery, position: Option<&GridPosition>) -> String {
    page_statement(table, query, position).unwrap().0.sql
}

fn int(value: i64) -> Value {
    Value::Int64(value.to_string())
}

#[test]
fn forward_and_backward_by_key() {
    let table = table();
    let plain = query(&[]);
    assert_eq!(
        sql(&table, &plain, None),
        "SELECT TOP (26) [id], [label] FROM [dbo].[sample] ORDER BY [id] ASC"
    );
    assert_eq!(
        sql(&table, &plain, Some(&GridPosition::Key(vec![int(40)]))),
        "SELECT TOP (26) [id], [label] FROM [dbo].[sample] WHERE (([id] > CONVERT(bigint,@P1))) ORDER BY [id] ASC"
    );
    // Previous reads the reversed order before the first row.
    assert_eq!(
        sql(&table, &plain, Some(&GridPosition::Before(vec![int(40)]))),
        "SELECT TOP (26) [id], [label] FROM [dbo].[sample] WHERE (([id] < CONVERT(bigint,@P1))) ORDER BY [id] DESC"
    );
    // Last needs no count and no offset.
    assert_eq!(
        sql(&table, &plain, Some(&GridPosition::Last)),
        "SELECT TOP (26) [id], [label] FROM [dbo].[sample] ORDER BY [id] DESC"
    );
    // Go to key includes the row itself.
    assert_eq!(
        sql(&table, &plain, Some(&GridPosition::From(vec![int(40)]))),
        "SELECT TOP (26) [id], [label] FROM [dbo].[sample] WHERE (([id] > CONVERT(bigint,@P1)) OR ([id] = CONVERT(bigint,@P1))) ORDER BY [id] ASC"
    );
}

#[test]
fn empty_values_follow_the_order_in_both_directions() {
    let table = table();
    let m = "CONVERT(nvarchar(50),@P1)";
    // label descending with empty values last (SQL Server's own DESC placement), then id.
    let sorted = query(&[(2, true, false)]);
    let after = sql(
        &table,
        &sorted,
        Some(&GridPosition::Key(vec![Value::Text("m".into()), int(4)])),
    );
    assert!(
        after.contains(&format!(
            "WHERE ((([label] < {m} OR [label] IS NULL)) OR ([label] = {m} AND [id] > CONVERT(bigint,@P2)))"
        )),
        "{after}"
    );
    assert!(
        after.ends_with("ORDER BY [label] DESC, [id] ASC"),
        "{after}"
    );
    // Backwards the order is label ascending with empty values first, so none precede a label.
    let before = sql(
        &table,
        &sorted,
        Some(&GridPosition::Before(vec![Value::Text("m".into()), int(4)])),
    );
    assert!(
        before.contains(&format!(
            "WHERE (([label] > {m}) OR ([label] = {m} AND [id] < CONVERT(bigint,@P2)))"
        )),
        "{before}"
    );
    assert!(
        before.ends_with("ORDER BY [label] ASC, [id] DESC"),
        "{before}"
    );
    // After an empty value placed last only rows with the same empty value and a later id follow.
    let null_after = sql(
        &table,
        &sorted,
        Some(&GridPosition::Key(vec![Value::Null, int(4)])),
    );
    assert!(
        null_after.contains("WHERE (([label] IS NULL AND [id] > CONVERT(bigint,@P1)))"),
        "{null_after}"
    );
    // Backwards from that empty value every non-empty label precedes it.
    let null_before = sql(
        &table,
        &sorted,
        Some(&GridPosition::Before(vec![Value::Null, int(4)])),
    );
    assert!(
        null_before.contains(
            "WHERE (([label] IS NOT NULL) OR ([label] IS NULL AND [id] < CONVERT(bigint,@P1)))"
        ),
        "{null_before}"
    );
    // Ascending with empty values last needs an explicit placement in SQL Server.
    let last_nulls = sql(&table, &query(&[(2, false, false)]), None);
    assert!(
        last_nulls.ends_with(
            "ORDER BY CASE WHEN [label] IS NULL THEN 1 ELSE 0 END, [label] ASC, [id] ASC"
        ),
        "{last_nulls}"
    );
}

#[test]
fn composite_keys_and_mixed_directions() {
    let table = composite();
    let mixed = query(&[(1, false, true), (2, true, true)]);
    let after = sql(
        &table,
        &mixed,
        Some(&GridPosition::Key(vec![int(3), int(90)])),
    );
    let (tenant, seq) = ("CONVERT(int,@P1)", "CONVERT(bigint,@P2)");
    assert!(
        after.contains(&format!(
            "WHERE (([tenant] > {tenant}) OR ([tenant] = {tenant} AND [seq] < {seq}))"
        )),
        "{after}"
    );
    assert!(
        after.ends_with("ORDER BY [tenant] ASC, [seq] DESC"),
        "{after}"
    );
    let before = sql(
        &table,
        &mixed,
        Some(&GridPosition::Before(vec![int(3), int(90)])),
    );
    assert!(
        before.contains(&format!(
            "WHERE (([tenant] < {tenant}) OR ([tenant] = {tenant} AND [seq] > {seq}))"
        )),
        "{before}"
    );
    assert!(
        before.ends_with("ORDER BY [tenant] DESC, [seq] ASC"),
        "{before}"
    );
    let last = sql(&table, &query(&[]), Some(&GridPosition::Last));
    assert!(
        last.ends_with("ORDER BY [tenant] DESC, [seq] DESC"),
        "{last}"
    );
}

#[test]
fn go_to_key_reads_the_order_values_of_that_row() {
    let table = table();
    let statement = key_statement(&table, &query(&[(2, true, false)]), &vec![int(7)]).unwrap();
    assert_eq!(
        statement.sql,
        "SELECT TOP (1) [label], [id] FROM [dbo].[sample] WHERE [id] = CONVERT(bigint,@P1)"
    );
}

#[test]
fn tables_without_a_key_page_by_offset_without_a_ceiling() {
    let table = GridTable::sample(&[("a", "int", true), ("b", "nvarchar", true)], &[]);
    let deep = sql(&table, &query(&[]), Some(&GridPosition::Offset(2_000_000)));
    assert!(
        deep.ends_with("OFFSET 2000000 ROWS FETCH NEXT 26 ROWS ONLY"),
        "{deep}"
    );
    for keyed in [
        GridPosition::Last,
        GridPosition::Before(vec![int(1)]),
        GridPosition::From(vec![int(1)]),
    ] {
        assert!(page_statement(&table, &query(&[]), Some(&keyed)).is_err());
    }
    let keyed = super::GridTable::sample(&[("id", "int", false)], &[0]);
    assert_eq!(keyed.seek_limit(), Some(u32::MAX as usize));
}

#[test]
fn previous_pages_without_a_key_start_on_the_page_grid() {
    use super::previous_offset;
    assert_eq!(previous_offset(25, 25), 0);
    assert_eq!(previous_offset(50, 25), 25);
    // After a jump to row 60, Previous shows rows 50–74 rather than 35–59.
    assert_eq!(previous_offset(60, 25), 50);
    assert_eq!(previous_offset(1, 25), 0);
    assert_eq!(previous_offset(2_000_000, 100), 1_999_900);
}
