"""Build and inspect an empty, disposable design fixture. No published ports or mounts."""
import hashlib
import json
import re
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCHEMA = "dispatch"
SETUP = """
CREATE DATABASE fixture_db;
\\connect fixture_db
CREATE SCHEMA dispatch;
CREATE TABLE dispatch.orders (id bigint PRIMARY KEY);
CREATE TABLE dispatch."Order Lines" (
  "Order ID" bigint NOT NULL REFERENCES dispatch.orders(id),
  "Line No" smallint NOT NULL,
  quantity integer NOT NULL DEFAULT 1,
  "Unit Price" numeric(18,2) NOT NULL DEFAULT 0.00,
  PRIMARY KEY ("Order ID", "Line No")
);
CREATE INDEX "Line price lookup" ON dispatch."Order Lines" ("Order ID", "Unit Price" DESC);
CREATE TABLE dispatch.shipments (
    id bigint PRIMARY KEY, order_id bigint, line_no smallint,
    FOREIGN KEY (order_id, line_no) REFERENCES dispatch."Order Lines" ("Order ID", "Line No")
);
CREATE ROLE ds_reader;
CREATE ROLE ds_limited;
GRANT USAGE ON SCHEMA dispatch TO ds_reader, ds_limited;
GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO ds_reader;
GRANT SELECT ON dispatch.shipments TO ds_limited;
"""

CATALOG = """
WITH base AS (
    SELECT c.oid, c.relname, has_table_privilege(c.oid, 'SELECT') AS visible
    FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = 'dispatch' AND c.relkind = 'r' AND NOT c.relispartition
), objects AS (
    SELECT b.relname, jsonb_build_object(
      'name', b.relname,
      'columns', (SELECT jsonb_agg(jsonb_build_array(a.attname, format_type(a.atttypid, a.atttypmod),
        NOT a.attnotnull, pg_get_expr(d.adbin, d.adrelid)) ORDER BY a.attnum)
        FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
        WHERE a.attrelid = b.oid AND a.attnum > 0 AND NOT a.attisdropped),
      'keys', coalesce((SELECT jsonb_agg(jsonb_build_array(k.conname,
        CASE WHEN k.contype = 'p' THEN 'Primary key' ELSE 'Foreign key' END,
        CASE WHEN k.contype = 'p' OR (has_schema_privilege(ref.relnamespace, 'USAGE') AND
          has_table_privilege(k.confrelid, 'SELECT')) THEN pg_get_constraintdef(k.oid, false) ELSE NULL END)
        ORDER BY k.conname COLLATE "C") FROM pg_constraint k
        LEFT JOIN pg_class ref ON ref.oid = k.confrelid
        WHERE k.conrelid = b.oid AND k.contype IN ('p', 'f')), '[]'::jsonb),
      'indexes', coalesce((SELECT jsonb_agg(jsonb_build_array(i.relname, pg_get_indexdef(i.oid)) ORDER BY i.relname COLLATE "C")
        FROM pg_index x JOIN pg_class i ON i.oid = x.indexrelid WHERE x.indrelid = b.oid), '[]'::jsonb)
    ) AS detail
    FROM base b WHERE b.visible AND has_schema_privilege('dispatch', 'USAGE')
)
SELECT jsonb_build_object('formatVersion', 1, 'schema', 'dispatch',
  'coverage', CASE WHEN EXISTS (SELECT FROM base WHERE NOT visible) THEN 'Limited' ELSE 'Captured scope' END,
  'tables', (SELECT jsonb_agg(detail ORDER BY relname COLLATE "C") FROM objects));
"""

def capture(role):
    return f"""\\connect fixture_db
BEGIN TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY;
SET LOCAL ROLE {role};
SET LOCAL search_path TO pg_catalog;
{CATALOG}
COMMIT;
"""


def digest(snapshot):
    payload = json.dumps(snapshot, sort_keys=True, ensure_ascii=False, separators=(",", ":"))
    return hashlib.sha256(payload.encode("utf-8")).hexdigest()


def run():
    commands = ["initdb -D /work/db --auth=trust --no-locale >/dev/null",
                'pg_ctl -D /work/db -l /work/log -o "-k /work -c listen_addresses=" -w start >/dev/null',
                'exec psql -X -h /work -U postgres -v ON_ERROR_STOP=1 -qAt']
    sql = SETUP + "SELECT version();\n" + capture("ds_reader") * 2 + capture("ds_limited")
    sql += 'ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 2;\n'
    sql += capture("ds_reader") + capture("ds_limited")
    args = ["docker", "run", "--pull=never", "--rm", "-i", "--network", "none", "--user", "postgres",
            "--tmpfs", "/work:rw,mode=1777", "postgres:16.16-bookworm", "bash", "-ec", "\n".join(commands)]
    proc = subprocess.run(args, input=sql, capture_output=True, text=True)
    if proc.returncode:
        raise RuntimeError(proc.stderr)
    version, *records = proc.stdout.splitlines()
    first, repeat, limited, changed, limited_again = map(json.loads, records)
    assert first == repeat and limited == limited_again
    assert [t["name"] for t in first["tables"]] == ["Order Lines", "orders", "shipments"]
    assert [t["name"] for t in limited["tables"]] == ["shipments"]
    assert {key[1]: key[2] for key in limited["tables"][0]["keys"]}["Foreign key"] is None
    assert changed["tables"][0]["columns"][2][3] == "2"
    print(version)
    for label, snap in [("baseline", first), ("limited", limited), ("changed", changed)]:
        print(f"{label}: {digest(snap)}")
    model = HERE / "fixture.js"
    sample = re.fullmatch(r"const fixture = (.+);\s*", model.read_text(), flags=re.DOTALL)
    examples = json.loads(sample.group(1))
    assert examples["baseline"] == first
    assert examples["fingerprints"] == {"baseline": digest(first), "limited": digest(limited), "changed": digest(changed)}
    print("Prototype identifiers, native definitions and three fingerprints matched.")

if __name__ == "__main__":
    run()
