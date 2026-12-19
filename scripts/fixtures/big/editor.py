"""Create or remove the large SQL editor tables in this checkout's fixtures.

One table with a numeric key and narrow rows (about 60 bytes):
50 million rows on PostgreSQL, 10 million on MySQL or MariaDB. The rows are
synthetic and deterministic. Run from the repository root:

    python3 scripts/fixtures/big/editor.py postgres create
    python3 scripts/fixtures/big/editor.py mysql create
    python3 scripts/fixtures/big/editor.py postgres drop

`--rows N` overrides the row count. The tables live only in this checkout's
disposable fixture databases. Check free disk space first: the PostgreSQL
table with its key takes about 4 GiB.
"""

import argparse
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import manage  # noqa: E402

TABLE = "big_editor_numeric"
DEFAULT_ROWS = {"postgres": 50_000_000, "mysql": 10_000_000, "mariadb": 10_000_000}

PG_CREATE = f"""
DROP TABLE IF EXISTS public.{TABLE};
CREATE TABLE public.{TABLE} (
    id bigint NOT NULL,
    bucket integer NOT NULL,
    label text NOT NULL,
    amount numeric(12,2) NOT NULL,
    created timestamptz NOT NULL
);
INSERT INTO public.{TABLE}
SELECT g, (g % 1000)::int, 'row-' || g, ((g % 100000) / 100.0)::numeric(12,2),
       timestamptz '2026-01-01 00:00:00+00' + g * interval '1 second'
FROM generate_series(1, :rows::bigint) AS g;
ALTER TABLE public.{TABLE} ADD PRIMARY KEY (id);
GRANT SELECT ON public.{TABLE} TO ds_reader, ds_writer;
ANALYZE public.{TABLE};
SELECT count(*), pg_size_pretty(pg_total_relation_size('public.{TABLE}')) FROM public.{TABLE};
"""

# Seven cross-joined digits give ten million rows; LIMIT trims to the request.
MYSQL_CREATE = f"""
DROP TABLE IF EXISTS {TABLE};
CREATE TABLE {TABLE} (
    id BIGINT NOT NULL PRIMARY KEY,
    bucket INT NOT NULL,
    label VARCHAR(32) NOT NULL,
    amount DECIMAL(12,2) NOT NULL,
    created DATETIME NOT NULL
) ENGINE=InnoDB;
DROP TABLE IF EXISTS big_digits;
CREATE TABLE big_digits (d INT NOT NULL);
INSERT INTO big_digits VALUES (0),(1),(2),(3),(4),(5),(6),(7),(8),(9);
SET @rows = {{rows}};
SET @step = 1000000;
SET @first = 0;
"""

MYSQL_CHUNK = f"""
INSERT INTO {TABLE}
SELECT n + 1, (n + 1) % 1000, CONCAT('row-', n + 1), ((n + 1) % 100000) / 100,
       TIMESTAMP('2026-01-01 00:00:00') + INTERVAL (n + 1) SECOND
FROM (SELECT {{first}} + a.d + 10 * b.d + 100 * c.d + 1000 * e.d + 10000 * f.d + 100000 * g.d AS n
      FROM big_digits a, big_digits b, big_digits c, big_digits e, big_digits f, big_digits g) AS s
WHERE n < {{rows}};
"""


def mysql(service, sql):
    shell = 'export MYSQL_PWD="$(cat /run/secrets/password)"; exec "$@"'
    return manage.compose("exec", "-T", service, "sh", "-ec", shell, "big-editor", service,
                          "--protocol=tcp", "-u", "root", "-BN", "datastratum_fixture",
                          stdin=sql, capture=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("engine", choices=sorted(DEFAULT_ROWS))
    parser.add_argument("action", choices=("create", "drop", "count"))
    parser.add_argument("--rows", type=int)
    args = parser.parse_args()
    rows = args.rows or DEFAULT_ROWS[args.engine]
    if rows < 1:
        raise SystemExit("--rows must be positive.")
    started = time.monotonic()
    if args.engine == "postgres":
        if args.action == "create":
            out = manage.pg("development", PG_CREATE, capture=True, variables={"rows": rows})
        elif args.action == "drop":
            out = manage.pg("development", f"DROP TABLE IF EXISTS public.{TABLE};", capture=True)
        else:
            out = manage.pg("development", f"SELECT count(*) FROM public.{TABLE};", capture=True)
    else:
        if args.action == "create":
            sql = MYSQL_CREATE.format(rows=rows)
            for first in range(0, rows, 1_000_000):
                sql += MYSQL_CHUNK.format(first=first, rows=rows)
            sql += f"DROP TABLE big_digits;\nANALYZE TABLE {TABLE};\nSELECT COUNT(*) FROM {TABLE};\n"
            out = mysql(args.engine, sql)
        elif args.action == "drop":
            out = mysql(args.engine, f"DROP TABLE IF EXISTS {TABLE};")
        else:
            out = mysql(args.engine, f"SELECT COUNT(*) FROM {TABLE};")
    print((out or "").strip())
    print(f"{args.engine} {args.action} finished in {time.monotonic() - started:.1f} s.")


if __name__ == "__main__":
    main()
