"""Generate a small, deterministic sample for the local-file database drivers."""

import csv
from decimal import Decimal
import json
from pathlib import Path
import shutil
import sqlite3
import tempfile


ROWS = [(1, "customer-1", 9007199254740993, "123456789012345.12345678", None),
        (2, "customer-2", -9007199254740993, "-0.00000001", "")]


def verify_sqlite(path):
    # An immutable read-only URI prevents a typo from creating an empty database.
    db = sqlite3.connect(path.resolve().as_uri() + "?immutable=1&mode=ro", uri=True)
    try:
        actual = db.execute("SELECT * FROM type_samples ORDER BY id").fetchall()
        if actual != ROWS or db.execute("PRAGMA integrity_check").fetchone() != ("ok",):
            raise ValueError("SQLite fixture verification failed.")
    finally:
        db.close()


def sqlite_files(directory):
    db = sqlite3.connect(directory / "ecommerce.sqlite3")
    try:
        db.execute("""CREATE TABLE type_samples (id INTEGER PRIMARY KEY, customer TEXT NOT NULL,
                   exact_integer INTEGER NOT NULL, decimal_text TEXT NOT NULL, notes TEXT) STRICT""")
        db.executemany("INSERT INTO type_samples VALUES (?, ?, ?, ?, ?)", ROWS)
        db.commit()
    finally:
        db.close()
    columns = ("id", "customer", "exact_integer", "decimal_text", "notes")
    with (directory / "samples.csv").open("w", encoding="utf-8", newline="") as output:
        writer = csv.writer(output)
        writer.writerow(columns)
        writer.writerows([r[:-1] + (r[-1] if r[-1] is not None else r"\N",) for r in ROWS])
    with (directory / "samples.json").open("w", encoding="utf-8") as output:
        rows = [dict(zip(columns, (i, name, str(number), amount, notes))) for i, name, number, amount, notes in ROWS]
        json.dump(rows, output, indent=2)
        output.write("\n")


def duckdb_files(directory, duckdb):
    database = duckdb.connect(str(directory / "analytics.duckdb"))
    try:
        database.execute("""CREATE TABLE type_samples (id INTEGER PRIMARY KEY, customer VARCHAR,
                         exact_integer BIGINT, amount DECIMAL(30,8), notes VARCHAR)""")
        database.executemany("INSERT INTO type_samples VALUES (?, ?, ?, ?, ?)", ROWS)
        database.execute("CREATE TABLE materialized_customers (id INTEGER PRIMARY KEY, region VARCHAR)")
        database.execute("INSERT INTO materialized_customers VALUES (1, 'north'), (2, 'south')")
        database.sql("SELECT * FROM type_samples ORDER BY id").write_parquet(str(directory / "samples.parquet"))
    finally:
        database.close()


def verify_duckdb(directory, duckdb):
    database = duckdb.connect(str(directory / "analytics.duckdb"), read_only=True)
    try:
        expected = [(n, c, i, Decimal(amount), notes) for n, c, i, amount, notes in ROWS]
        actual = database.execute("SELECT * FROM type_samples ORDER BY id").fetchall()
        parquet = database.from_parquet(str(directory / "samples.parquet")).order("id").fetchall()
        joined = database.execute("SELECT count(*) FROM type_samples JOIN materialized_customers USING (id)").fetchone()
        if actual != expected or parquet != expected or joined != (len(expected),):
            raise ValueError("DuckDB/Parquet fixture verification failed.")
    finally:
        database.close()


def create_files(state, engine):
    destination = state / f"files-{engine}"
    if engine == "duckdb":
        try:
            import duckdb
        except ImportError as error:
            raise ValueError("This optional fixture needs DuckDB Python. Use the pinned uv command in fixtures/README.md.") from error
    if not destination.is_dir():
        temporary = Path(tempfile.mkdtemp(prefix=".files-", dir=state))
        try:
            if engine == "sqlite":
                sqlite_files(temporary)
                verify_sqlite(temporary / "ecommerce.sqlite3")
            else:
                duckdb_files(temporary, duckdb)
                verify_duckdb(temporary, duckdb)
            temporary.rename(destination)
        finally:
            if temporary.exists():
                shutil.rmtree(temporary)
    if engine == "sqlite":
        verify_sqlite(destination / "ecommerce.sqlite3")
        with (destination / "samples.csv").open(encoding="utf-8", newline="") as stream:
            rows = list(csv.DictReader(stream))
        json_rows = json.loads((destination / "samples.json").read_text(encoding="utf-8"))
        if ([r["notes"] for r in rows] != [r"\N", ""]
            or int(rows[0]["exact_integer"]) != ROWS[0][2]
            or [r["notes"] for r in json_rows] != [None, ""]
            or json_rows[0]["exact_integer"] != str(ROWS[0][2])):
            raise ValueError("Local text exchange fixture verification failed.")
    else:
        verify_duckdb(destination, duckdb)
    print(f"Verified {engine} native file fixture and exchange samples in {destination}.")
