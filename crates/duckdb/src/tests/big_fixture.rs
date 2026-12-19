//! Generates the large DuckDB browsing fixture. Run through `scripts/fixtures/big/duckdb.py`.
use super::*;

const SHAPE: &str = "'row-' || lpad(i::VARCHAR, 12, '0') AS label,
    (i % 100000)::DECIMAL(12,2) / 100 AS amount,
    TIMESTAMP '2020-01-01' + to_seconds(i % 157680000) AS created,
    i % 3 = 0 AS flag,
    CASE WHEN i % 7 = 0 THEN NULL ELSE 'n' || (i % 997)::VARCHAR END AS note";

#[test]
#[ignore = "writes several GiB; run through scripts/fixtures/big/duckdb.py"]
fn big_browsing_fixture() {
    let dir = std::env::var("DS_BIG_DUCKDB_DIR").expect("DS_BIG_DUCKDB_DIR");
    let rows: u64 = std::env::var("DS_BIG_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000_000);
    let dir = std::path::Path::new(&dir);
    let db = dir.join("big.duckdb");
    let pq = dir.join("big.parquet");
    let spill = dir.join("spill");
    std::fs::create_dir_all(&spill).unwrap();
    let engine = Engine::open(None).unwrap();
    for sql in [
        "SET memory_limit='4GB'".to_owned(),
        "SET threads=4".to_owned(),
        format!("SET temp_directory={}", literal(spill.to_str().unwrap())),
        "LOAD parquet".to_owned(),
        format!("ATTACH {} AS big", literal(db.to_str().unwrap())),
        "CREATE TABLE big.main.numeric_key(id BIGINT PRIMARY KEY, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.numeric_key SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.uuid_key(id UUID PRIMARY KEY, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.uuid_key SELECT md5(i::VARCHAR)::UUID AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.composite_key(tenant INTEGER, seq BIGINT, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR, PRIMARY KEY(tenant, seq))".to_owned(),
        format!(
            "INSERT INTO big.main.composite_key SELECT (i % 1000)::INTEGER AS tenant, i // 1000 AS seq, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CREATE TABLE big.main.no_key(id BIGINT, label VARCHAR, amount DECIMAL(12,2), created TIMESTAMP, flag BOOLEAN, note VARCHAR)".to_owned(),
        format!(
            "INSERT INTO big.main.no_key SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)"
        ),
        "CHECKPOINT big".to_owned(),
        format!(
            "COPY (SELECT i AS id, {SHAPE} FROM range(1, {rows} + 1) t(i)) TO {} (FORMAT PARQUET)",
            literal(pq.to_str().unwrap())
        ),
        "DETACH big".to_owned(),
    ] {
        engine
            .execute(&sql)
            .unwrap_or_else(|e| panic!("{e:?}: {sql}"));
    }
    drop(engine);
    std::fs::remove_dir_all(&spill).ok();
}
