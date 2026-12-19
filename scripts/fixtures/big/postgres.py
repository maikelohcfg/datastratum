#!/usr/bin/env python3
"""Create or drop the large PostgreSQL browsing tables in this checkout's development fixture.

Four narrow tables (about 60 bytes of data per row) in schema "big":

- numeric_key   bigint primary key,           50,000,000 rows
- uuid_key      uuid primary key,             10,000,000 rows
- composite_key (region, account, seq) key,   10,000,000 rows
- no_key        no primary or unique key,     10,000,000 rows

Every table has empty values (NULL) in "note" and repeated values in "label" so sorts and
filters on non-key columns have ties and NULLs. Values are deterministic.

Run through the fixture manager so the generated owner credentials are used:

    python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py create
    python3 scripts/fixtures/manage.py exec -- python3 scripts/fixtures/big/postgres.py drop

`--scale 0.01` makes every table 100 times smaller for a quick check. The data takes about
8 GiB on disk at full size; check free space first and drop the tables after measuring.
"""

import argparse
import os
import shutil
import subprocess
import sys
import time

PSQL = shutil.which("psql", path="/opt/homebrew/opt/postgresql@16/bin:" + os.environ.get("PATH", ""))
BATCH = 5_000_000

TABLES = {
    "numeric_key": (50_000_000, """
CREATE TABLE big.numeric_key (id bigint NOT NULL, label text NOT NULL, amount numeric(12,2) NOT NULL,
  created_at timestamptz NOT NULL, note text)""",
        """INSERT INTO big.numeric_key
SELECT n, 'label-' || (n % 1000), (n % 100000) / 100.0, timestamptz '2020-01-01 00:00:00+00' + n * interval '1 second',
  CASE WHEN n % 7 = 0 THEN NULL ELSE 'note ' || (n % 97) END
FROM generate_series({start}, {stop}) AS n""",
        "ALTER TABLE big.numeric_key ADD PRIMARY KEY (id)"),
    "uuid_key": (10_000_000, """
CREATE TABLE big.uuid_key (id uuid NOT NULL, label text NOT NULL, amount numeric(12,2) NOT NULL,
  created_at timestamptz NOT NULL, note text)""",
        """INSERT INTO big.uuid_key
SELECT md5('uuid-' || n)::uuid, 'label-' || (n % 1000), (n % 100000) / 100.0,
  timestamptz '2020-01-01 00:00:00+00' + n * interval '1 second',
  CASE WHEN n % 7 = 0 THEN NULL ELSE 'note ' || (n % 97) END
FROM generate_series({start}, {stop}) AS n""",
        "ALTER TABLE big.uuid_key ADD PRIMARY KEY (id)"),
    "composite_key": (10_000_000, """
CREATE TABLE big.composite_key (region text NOT NULL, account integer NOT NULL, seq integer NOT NULL,
  amount numeric(12,2) NOT NULL, created_at timestamptz NOT NULL, note text)""",
        """INSERT INTO big.composite_key
SELECT (ARRAY['north','south','east','west','central'])[1 + n % 5], (n / 5) % 20000, n / 100000,
  (n % 100000) / 100.0, timestamptz '2020-01-01 00:00:00+00' + n * interval '1 second',
  CASE WHEN n % 7 = 0 THEN NULL ELSE 'note ' || (n % 97) END
FROM generate_series({start}, {stop}) AS n""",
        "ALTER TABLE big.composite_key ADD PRIMARY KEY (region, account, seq)"),
    "no_key": (10_000_000, """
CREATE TABLE big.no_key (id bigint NOT NULL, label text NOT NULL, amount numeric(12,2) NOT NULL,
  created_at timestamptz NOT NULL, note text)""",
        """INSERT INTO big.no_key
SELECT n % 2500000, 'label-' || (n % 1000), (n % 100000) / 100.0,
  timestamptz '2020-01-01 00:00:00+00' + n * interval '1 second',
  CASE WHEN n % 7 = 0 THEN NULL ELSE 'note ' || (n % 97) END
FROM generate_series({start}, {stop}) AS n""",
        None),
}


def psql(sql):
    subprocess.run([PSQL, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-c", "SET synchronous_commit = off", "-c", sql],
                   check=True)


def require_fixture():
    """Refuse to write anywhere but the project's own loopback development fixture."""
    host, database = os.environ.get("PGHOST", ""), os.environ.get("PGDATABASE", "")
    if host not in ("127.0.0.1", "::1", "localhost") or database != "datastratum_fixture":
        sys.exit(f"Refusing: PGHOST={host!r} PGDATABASE={database!r} is not the loopback datastratum_fixture database.")
    marker = subprocess.run([PSQL, "-X", "-At", "-c", "SELECT target FROM ds_fixture_control.identity"],
                            capture_output=True, text=True)
    if marker.returncode != 0 or marker.stdout.strip() != "development":
        sys.exit("Refusing: this server has no DataStratum development fixture marker.")


def create(scale, only):
    psql("CREATE SCHEMA IF NOT EXISTS big")
    for name, (rows, ddl, insert, key) in TABLES.items():
        if only and name not in only:
            continue
        total = max(1, int(rows * scale))
        began = time.monotonic()
        psql(f"DROP TABLE IF EXISTS big.{name}")
        psql(ddl)
        for start in range(1, total + 1, BATCH):
            psql(insert.format(start=start, stop=min(total, start + BATCH - 1)))
            print(f"{name}: {min(total, start + BATCH - 1):,} of {total:,} rows", flush=True)
        if key:
            psql(key)
        psql(f"VACUUM (ANALYZE) big.{name}")
        print(f"{name}: done in {time.monotonic() - began:.0f} s", flush=True)


def main():
    if not PSQL:
        sys.exit("psql was not found. Install the PostgreSQL 16 client.")
    if not os.environ.get("PGHOST"):
        sys.exit("Run this through `python3 scripts/fixtures/manage.py exec --`.")
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("action", choices=("create", "drop", "sizes"))
    parser.add_argument("--scale", type=float, default=1.0, help="multiply every row count, e.g. 0.01")
    parser.add_argument("--table", action="append", choices=TABLES, help="create or drop only these tables")
    args = parser.parse_args()
    if args.action != "sizes":
        require_fixture()
    if args.action == "create":
        create(args.scale, args.table)
    elif args.action == "drop" and args.table:
        for name in args.table:
            psql(f"DROP TABLE IF EXISTS big.{name}")
    elif args.action == "drop":
        psql("DROP SCHEMA IF EXISTS big CASCADE")
    else:
        psql("""SELECT c.relname, c.reltuples::bigint AS estimate, pg_size_pretty(pg_total_relation_size(c.oid)) AS size
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace WHERE n.nspname = 'big' AND c.relkind = 'r' ORDER BY 1""")


if __name__ == "__main__":
    main()
