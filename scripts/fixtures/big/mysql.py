#!/usr/bin/env python3
"""Create or drop the large MySQL or MariaDB browsing tables in this checkout's fixture.

Four narrow tables (about 60 bytes of data per row) in database "big":

- numeric_key   BIGINT primary key,                 50,000,000 rows on MySQL, 10,000,000 on MariaDB
- uuid_key      VARCHAR(36) UUID text primary key,  10,000,000 rows (random key order)
- composite_key (region, account, seq) primary key, 10,000,000 rows
- no_key        no primary or unique key,           10,000,000 rows

Every table has NULL in "note" on every seventh row and repeated values in "label" or
"region", so sorts and filters on columns other than the key have ties and empty values.
The values are deterministic. Binary logging is off for the loading session.

    python3 scripts/fixtures/big/mysql.py mysql create
    python3 scripts/fixtures/big/mysql.py mysql sizes
    python3 scripts/fixtures/big/mysql.py mysql drop

The fixture must be running (`python3 scripts/fixtures/manage.py up --profile relational`).
`--scale 0.01` makes every table 100 times smaller for a quick check. At full size the MySQL
tables take about 8 GiB in the container; check free space first and drop them after measuring.
"""

import argparse
import importlib.util
from pathlib import Path
import shutil
import sys
import time

MANAGE = Path(__file__).resolve().parents[1] / "manage.py"
BATCH = 1_000_000
ROWS = {"mysql": 50_000_000, "mariadb": 10_000_000}
OTHER_ROWS = 10_000_000
# Stop loading when the host disk has less free space than this.
FLOOR = 15 * 2**30
NOTE = "IF({n} % 7 = 0, NULL, CONCAT('note ', {n} % 97))"
WHEN = "TIMESTAMP '2020-01-01 00:00:00' + INTERVAL {n} SECOND"
UUID = ("LOWER(CONCAT_WS('-', SUBSTR({m},1,8), SUBSTR({m},9,4), SUBSTR({m},13,4), "
        "SUBSTR({m},17,4), SUBSTR({m},21,12)))")
# Rows {start}..{stop}: six digit tables give one million consecutive numbers per batch.
NUMBERS = """(SELECT {start} + a.d + 10*b.d + 100*c.d + 1000*e.d + 10000*f.d + 100000*g.d AS n
  FROM big.digits a, big.digits b, big.digits c, big.digits e, big.digits f, big.digits g
  WHERE {start} + a.d + 10*b.d + 100*c.d + 1000*e.d + 10000*f.d + 100000*g.d <= {stop}) AS s"""

TABLES = {
    "numeric_key": (
        """CREATE TABLE big.numeric_key (id BIGINT NOT NULL PRIMARY KEY, label VARCHAR(16) NOT NULL,
  amount DECIMAL(12,2) NOT NULL, created_at DATETIME NOT NULL, note VARCHAR(16) NULL) ENGINE=InnoDB""",
        f"""INSERT INTO big.numeric_key SELECT n, CONCAT('label-', n % 1000), (n % 100000) / 100,
  {WHEN.format(n='n')}, {NOTE.format(n='n')} FROM {NUMBERS}""",
        None,
    ),
    "uuid_key": (
        """CREATE TABLE big.uuid_key (id VARCHAR(36) NOT NULL, label VARCHAR(16) NOT NULL,
  amount DECIMAL(12,2) NOT NULL, created_at DATETIME NOT NULL, note VARCHAR(16) NULL) ENGINE=InnoDB""",
        f"""INSERT INTO big.uuid_key SELECT {UUID.format(m="MD5(CONCAT('uuid-', n))")},
  CONCAT('label-', n % 1000), (n % 100000) / 100, {WHEN.format(n='n')}, {NOTE.format(n='n')} FROM {NUMBERS}""",
        "ALTER TABLE big.uuid_key ADD PRIMARY KEY (id)",
    ),
    "composite_key": (
        """CREATE TABLE big.composite_key (region VARCHAR(8) NOT NULL, account INT NOT NULL,
  seq INT NOT NULL, amount DECIMAL(12,2) NOT NULL, created_at DATETIME NOT NULL, note VARCHAR(16) NULL) ENGINE=InnoDB""",
        f"""INSERT INTO big.composite_key SELECT ELT(1 + n % 5, 'north', 'south', 'east', 'west', 'central'),
  (n DIV 5) % 20000, n DIV 100000, (n % 100000) / 100, {WHEN.format(n='n')}, {NOTE.format(n='n')} FROM {NUMBERS}""",
        "ALTER TABLE big.composite_key ADD PRIMARY KEY (region, account, seq)",
    ),
    "no_key": (
        """CREATE TABLE big.no_key (id BIGINT NOT NULL, label VARCHAR(16) NOT NULL, amount DECIMAL(12,2) NOT NULL,
  created_at DATETIME NOT NULL, note VARCHAR(16) NULL) ENGINE=InnoDB""",
        f"""INSERT INTO big.no_key SELECT n % 2500000, CONCAT('label-', n % 1000), (n % 100000) / 100,
  {WHEN.format(n='n')}, {NOTE.format(n='n')} FROM {NUMBERS}""",
        None,
    ),
}


def manage():
    spec = importlib.util.spec_from_file_location("fixture_manage", MANAGE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sql(service, statements, capture=False):
    shell = 'export MYSQL_PWD="$(cat /run/secrets/password)"; exec "$@"'
    client = "mysql" if service == "mysql" else "mariadb"
    prefix = "SET SESSION sql_log_bin = 0; SET SESSION unique_checks = 0; SET time_zone = '+00:00';\n"
    return manage().compose("exec", "-T", service, "sh", "-ec", shell, "fixture-db", client, "--protocol=tcp",
                            "-u", "root", "-BN", stdin=prefix + statements, capture=capture)


def create(service, scale, only):
    sql(service, """CREATE DATABASE IF NOT EXISTS big;
DROP TABLE IF EXISTS big.digits;
CREATE TABLE big.digits (d TINYINT NOT NULL PRIMARY KEY);
INSERT INTO big.digits VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9);""")
    for name, (ddl, insert, key) in TABLES.items():
        if only and name not in only:
            continue
        rows = ROWS[service] if name == "numeric_key" else OTHER_ROWS
        total = max(1, int(rows * scale))
        began = time.monotonic()
        sql(service, f"DROP TABLE IF EXISTS big.{name};\n{ddl};")
        for start in range(1, total + 1, BATCH):
            if shutil.disk_usage(MANAGE.parent).free < FLOOR:
                sys.exit(f"Less than 15 GiB is free; stopped {name} at {start - 1:,} rows. Drop the tables.")
            stop = min(total, start + BATCH - 1)
            sql(service, insert.format(start=start, stop=stop) + ";")
            print(f"{service} {name}: {stop:,} of {total:,} rows", flush=True)
        if key:
            sql(service, key + ";")
        sql(service, f"ANALYZE TABLE big.{name};", capture=True)
        print(f"{service} {name}: done in {time.monotonic() - began:.0f} s", flush=True)
    sql(service, "DROP TABLE IF EXISTS big.digits;")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("service", choices=("mysql", "mariadb"))
    parser.add_argument("action", choices=("create", "drop", "sizes"))
    parser.add_argument("--scale", type=float, default=1.0, help="multiply every row count, e.g. 0.01")
    parser.add_argument("--table", action="append", choices=TABLES, help="create only these tables")
    args = parser.parse_args()
    if args.action == "create":
        create(args.service, args.scale, args.table)
    elif args.action == "drop":
        sql(args.service, "DROP DATABASE IF EXISTS big;")
    else:
        sys.stdout.write(sql(args.service, """SELECT TABLE_NAME, TABLE_ROWS,
  ROUND((DATA_LENGTH + INDEX_LENGTH) / 1048576) AS mib FROM information_schema.TABLES
  WHERE TABLE_SCHEMA = 'big' ORDER BY TABLE_NAME;""", capture=True))


if __name__ == "__main__":
    main()
