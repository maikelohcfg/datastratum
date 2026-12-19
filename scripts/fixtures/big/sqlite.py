#!/usr/bin/env python3
"""Create the large SQLite browsing tables in a new database file.

Four narrow tables (about 60 bytes of data per row), 10,000,000 rows each:

- numeric_key   INTEGER PRIMARY KEY (the rowid)
- uuid_key      TEXT UUID primary key, in random key order
- composite_key PRIMARY KEY (region, account, seq), WITHOUT ROWID
- no_key        no declared key, so Table Data pages by rowid

"amount" holds whole cents from 0 to 99,999. "note" is NULL on every seventh row and
"label" and "region" repeat, so sorts and filters on other columns have ties and empty
values. The values are deterministic. ANALYZE fills sqlite_stat1 for the estimates.

    python3 scripts/fixtures/big/sqlite.py create fixtures/.local/big/big.sqlite
    python3 scripts/fixtures/big/sqlite.py sizes fixtures/.local/big/big.sqlite

`--scale 0.01` makes every table 100 times smaller. At full size the file takes about
3 GiB. Delete it after measuring.
"""

import argparse
from pathlib import Path
import shutil
import sqlite3
import sys
import time

ROWS = 10_000_000
BATCH = 1_000_000
FLOOR = 15 * 2**30
NOTE = "CASE WHEN n % 7 = 0 THEN NULL ELSE 'note ' || (n % 97) END"
WHEN = "datetime(1577836800 + n, 'unixepoch')"
# A bijection on n below 2**32 for the first group keeps the UUIDs unique.
UUID = ("printf('%08x-%04x-%04x-%04x-%012x', (n * 2654435761) % 4294967296, (n * 40503) % 65536, "
        "(n * 48271) % 65536, (n * 69621) % 65536, (n * 1000003 + 12345) % 281474976710656)")
NUMBERS = "(WITH RECURSIVE s(n) AS (SELECT {start} UNION ALL SELECT n + 1 FROM s WHERE n < {stop}) SELECT n FROM s)"

TABLES = {
    "numeric_key": (
        "CREATE TABLE numeric_key (id INTEGER PRIMARY KEY, label TEXT NOT NULL, amount INTEGER NOT NULL, "
        "created_at TEXT NOT NULL, note TEXT)",
        f"INSERT INTO numeric_key SELECT n, 'label-' || (n % 1000), n % 100000, {WHEN}, {NOTE} FROM {NUMBERS}",
    ),
    "uuid_key": (
        "CREATE TABLE uuid_key (id TEXT NOT NULL PRIMARY KEY, label TEXT NOT NULL, amount INTEGER NOT NULL, "
        "created_at TEXT NOT NULL, note TEXT)",
        f"INSERT INTO uuid_key SELECT {UUID}, 'label-' || (n % 1000), n % 100000, {WHEN}, {NOTE} FROM {NUMBERS}",
    ),
    "composite_key": (
        "CREATE TABLE composite_key (region TEXT NOT NULL, account INTEGER NOT NULL, seq INTEGER NOT NULL, "
        "amount INTEGER NOT NULL, created_at TEXT NOT NULL, note TEXT, PRIMARY KEY (region, account, seq)) "
        "WITHOUT ROWID",
        "INSERT INTO composite_key SELECT CASE n % 5 WHEN 0 THEN 'north' WHEN 1 THEN 'south' WHEN 2 THEN 'east' "
        f"WHEN 3 THEN 'west' ELSE 'central' END, (n / 5) % 20000, n / 100000, n % 100000, {WHEN}, {NOTE} "
        f"FROM {NUMBERS}",
    ),
    "no_key": (
        "CREATE TABLE no_key (id INTEGER NOT NULL, label TEXT NOT NULL, amount INTEGER NOT NULL, "
        "created_at TEXT NOT NULL, note TEXT)",
        f"INSERT INTO no_key SELECT n % 2500000, 'label-' || (n % 1000), n % 100000, {WHEN}, {NOTE} FROM {NUMBERS}",
    ),
}


def create(path, scale):
    if path.exists():
        sys.exit(f"{path} exists. Delete it first.")
    path.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(path, isolation_level=None)
    db.executescript("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF; PRAGMA cache_size = -1000000;")
    total = max(1, int(ROWS * scale))
    for name, (ddl, insert) in TABLES.items():
        began = time.monotonic()
        db.execute(ddl)
        for start in range(1, total + 1, BATCH):
            if shutil.disk_usage(path.parent).free < FLOOR:
                sys.exit(f"Less than 15 GiB is free; stopped {name} at {start - 1:,} rows. Delete {path}.")
            stop = min(total, start + BATCH - 1)
            db.execute("BEGIN")
            db.execute(insert.format(start=start, stop=stop))
            db.execute("COMMIT")
            print(f"sqlite {name}: {stop:,} of {total:,} rows", flush=True)
        print(f"sqlite {name}: done in {time.monotonic() - began:.0f} s", flush=True)
    db.execute("ANALYZE")
    db.close()


def sizes(path):
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    for name, stat in db.execute("SELECT tbl, stat FROM sqlite_stat1 GROUP BY tbl ORDER BY tbl"):
        print(name, stat)
    print(f"{path.stat().st_size / 2**20:,.0f} MiB")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("action", choices=("create", "sizes"))
    parser.add_argument("path", type=Path)
    parser.add_argument("--scale", type=float, default=1.0, help="multiply every row count, e.g. 0.01")
    args = parser.parse_args()
    if args.action == "create":
        create(args.path, args.scale)
    else:
        sizes(args.path)


if __name__ == "__main__":
    main()
