"""Verify the offline design examples against an isolated catalog and PostgreSQL's ordered key arrays."""

import importlib.util
import json
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location(
    "snapshot_design", HERE.parent / "postgres-schema-snapshot" / "fixture_probe.py"
)
snap = importlib.util.module_from_spec(spec)
spec.loader.exec_module(snap)
SETUP = """
CREATE DATABASE fixture_db;
\\connect fixture_db
CREATE SCHEMA dispatch;
CREATE SCHEMA freight;
CREATE TABLE dispatch."Customer Accounts" ("Region" text, "Account, no" bigint, PRIMARY KEY ("Region","Account, no"));
CREATE TABLE freight.carriers (code text PRIMARY KEY);
CREATE TABLE dispatch.orders (
  id bigint PRIMARY KEY, region text NOT NULL, customer_no bigint NOT NULL, carrier_code text,
  CONSTRAINT orders_customer_fk FOREIGN KEY (region,customer_no) REFERENCES dispatch."Customer Accounts" ("Region","Account, no"),
  CONSTRAINT orders_carrier_fk FOREIGN KEY (carrier_code) REFERENCES freight.carriers(code)
);
CREATE TABLE dispatch.order_lines (order_id bigint, line_no smallint, PRIMARY KEY(order_id,line_no),
    CONSTRAINT line_order_fk FOREIGN KEY(order_id) REFERENCES dispatch.orders(id));
CREATE TABLE dispatch.notes (id bigint PRIMARY KEY);
CREATE ROLE ds_reader;
CREATE ROLE ds_limited;
GRANT USAGE ON SCHEMA dispatch, freight TO ds_reader;
GRANT USAGE ON SCHEMA dispatch TO ds_limited;
GRANT SELECT ON ALL TABLES IN SCHEMA dispatch,freight TO ds_reader;
GRANT SELECT ON dispatch.orders TO ds_limited;
"""
DENSE = """
DO $$ BEGIN FOR i IN 1..8 LOOP
    EXECUTE format('CREATE TABLE dispatch.scan_%s (order_id bigint REFERENCES dispatch.orders(id))',lpad(i::text,2,'0'));
END LOOP; END $$;
GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO ds_reader;
"""
PAIRS = """
SELECT jsonb_agg(jsonb_build_array(k.conname, src.relname, ns.nspname, dst.relname,
 (SELECT jsonb_agg(jsonb_build_array(a.attname,b.attname) ORDER BY ord) FROM
 unnest(k.conkey,k.confkey) WITH ORDINALITY z(src_col,dst_col,ord)
 JOIN pg_attribute a ON (a.attrelid,a.attnum)=(k.conrelid,z.src_col)
 JOIN pg_attribute b ON (b.attrelid,b.attnum)=(k.confrelid,z.dst_col))) ORDER BY k.conname COLLATE "C")
FROM pg_constraint k JOIN pg_class src ON src.oid=k.conrelid
JOIN pg_class dst ON dst.oid=k.confrelid JOIN pg_namespace ns ON ns.oid=dst.relnamespace
WHERE k.contype='f' AND src.relnamespace='dispatch'::regnamespace
AND has_table_privilege(src.oid,'SELECT') AND has_table_privilege(dst.oid,'SELECT') AND has_schema_privilege(ns.oid,'USAGE');
"""


def main():
    query = (
        SETUP
        + "SELECT version();\n"
        + snap.capture("ds_reader") * 2
        + snap.capture("ds_limited")
    )
    query += (
        "BEGIN READ ONLY; SET LOCAL ROLE ds_reader; SET LOCAL search_path TO pg_catalog;\n"
        + PAIRS
        + "COMMIT;\n"
    )
    change_key = "ALTER TABLE dispatch.orders DROP CONSTRAINT orders_carrier_fk; ALTER TABLE dispatch.orders ADD CONSTRAINT orders_carrier_fk FOREIGN KEY(carrier_code) REFERENCES freight.carriers(code)"
    query += (
        change_key
        + " DEFERRABLE INITIALLY DEFERRED NOT VALID;\n"
        + snap.capture("ds_reader")
    )
    query += change_key + ";\n" + DENSE + snap.capture("ds_reader")
    shell = "\n".join(
        [
            "initdb -D /work/db --auth=trust --no-locale >/dev/null",
            'pg_ctl -D /work/db -l /work/log -o "-k /work -c listen_addresses=" -w start >/dev/null',
            "exec psql -X -h /work -U postgres -v ON_ERROR_STOP=1 -qAt",
        ]
    )
    output = subprocess.run(
        [
            "docker",
            "run",
            "--pull=never",
            "--rm",
            "-i",
            "--network",
            "none",
            "--user",
            "postgres",
            "--tmpfs",
            "/work:rw,mode=1777",
            "postgres:16.16-bookworm",
            "bash",
            "-ec",
            shell,
        ],
        input=query,
        text=True,
        capture_output=True,
        check=True,
    )
    version, *rows = output.stdout.splitlines()
    base, again, limited, pairs, native, dense = map(json.loads, rows)
    assert base == again
    assert pairs == [
        ["line_order_fk", "order_lines", "dispatch", "orders", [["order_id", "id"]]],
        [
            "orders_carrier_fk",
            "orders",
            "freight",
            "carriers",
            [["carrier_code", "code"]],
        ],
        [
            "orders_customer_fk",
            "orders",
            "dispatch",
            "Customer Accounts",
            [["region", "Region"], ["customer_no", "Account, no"]],
        ],
    ]
    assert [t["name"] for t in limited["tables"]] == ["orders"]
    assert all(
        k[2] is None for k in limited["tables"][0]["keys"] if k[1] == "Foreign key"
    )
    assert limited["coverage"] == "Limited" and len(dense["tables"]) == 12
    example_source = (HERE / "fixture.js").read_text()
    examples_script = """
const examples = Object.fromEntries(Object.keys(fingerprints).map(scope => [scope, exampleData(scope)]));
process.stdout.write(JSON.stringify({fingerprints,examples}));
"""
    rendered = json.loads(
        subprocess.run(
            ["node", "-"],
            input=example_source + examples_script,
            capture_output=True,
            check=True,
            text=True,
        ).stdout
    )
    edges = rendered["examples"]["full"]["edges"]
    assert (
        sorted(
            [e["name"], e["source"], e["schema"], e["target"], e["pairs"]]
            for e in edges
        )
        == pairs
    )
    print(version)
    for name, snapshot in [
        ("full", base),
        ("limited", limited),
        ("dense", dense),
        ("native", native),
    ]:
        keys = [
            (t["name"], k[0], k[2])
            for t in snapshot["tables"]
            for k in t["keys"]
            if k[1] == "Foreign key"
        ]
        print(
            f"{name}: {len(snapshot['tables'])} captured tables, {len(keys)} keys, {snap.digest(snapshot)}"
        )
        projection = rendered["examples"][name]
        assert rendered["fingerprints"][name] == snap.digest(snapshot)
        assert sorted(
            (e["source"], e["name"], e.get("definition")) for e in projection["edges"]
        ) == sorted(keys)
        assert {t["name"]: t["columns"] for t in projection["tables"]} == {
            t["name"]: [c[:2] for c in t["columns"]] for t in snapshot["tables"]
        }
        if name in {"full", "native"}:
            for _, name_, definition in keys:
                print(f"{name_}  {definition}")
    print(
        "All four example fingerprints, table columns, FK definitions and ordered pairs matched."
    )


if __name__ == "__main__":
    main()
