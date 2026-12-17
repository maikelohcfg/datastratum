"""Check empty project-owned PostgreSQL captures against the comparison design examples."""

import argparse
import hashlib
import json
from pathlib import Path
from runpy import run_path
import subprocess

HERE = Path(__file__).resolve().parent
snapshot = run_path(str(HERE.parent / "postgres-schema-snapshot/fixture_probe.py"))
BASE = snapshot["SETUP"].split("\\connect fixture_db\n", 1)[1]
BASE = BASE.replace("CREATE ROLE ds_reader;", "").replace("CREATE ROLE ds_limited;", "")
REFERENCE = """
CREATE TABLE dispatch.package_tags (label text PRIMARY KEY);
ALTER TABLE dispatch."Order Lines" ADD COLUMN packing_slot text;
GRANT SELECT ON dispatch.package_tags TO ds_reader;
"""
DRIFT = """
DROP TABLE dispatch.package_tags;
CREATE TABLE dispatch.delivery_zones (zone_id smallint PRIMARY KEY);
GRANT SELECT ON dispatch.delivery_zones TO ds_reader;
ALTER TABLE dispatch."Order Lines" DROP COLUMN packing_slot;
ALTER TABLE dispatch."Order Lines" ADD COLUMN tracking_note text;
ALTER TABLE dispatch."Order Lines" ALTER COLUMN quantity SET DEFAULT 2;
DROP INDEX dispatch."Line price lookup";
CREATE INDEX "Line price lookup" ON dispatch."Order Lines" ("Order ID","Unit Price" ASC);
ALTER TABLE dispatch.shipments DROP CONSTRAINT shipments_order_id_line_no_fkey;
ALTER TABLE dispatch.shipments ADD CONSTRAINT shipments_order_id_line_no_fkey
  FOREIGN KEY(order_id,line_no) REFERENCES dispatch."Order Lines"("Order ID","Line No") ON DELETE CASCADE;
"""


def observe(role):
    return f"BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL ROLE {role}; SET LOCAL search_path TO pg_catalog;\n{snapshot['CATALOG']}\nCOMMIT;\n"


def confirm(captures):
    dev, same, stage, limited = captures
    assert dev == same
    tables = [{t["name"]: t for t in c["tables"]} for c in (dev, stage, limited)]
    assert set(tables[0]) - set(tables[1]) == {"package_tags"}
    assert set(tables[1]) - set(tables[0]) == {"delivery_zones"}
    assert set(tables[2]) == {"shipments"} and limited["coverage"] == "Limited"
    assert (
        next(k[2] for k in tables[2]["shipments"]["keys"] if k[1] == "Foreign key")
        is None
    )
    evidence = []
    for table in tables[0].keys() & tables[1].keys():
        for section in ("columns", "keys", "indexes"):
            a, b = ({r[0]: r[1:] for r in t[table][section]} for t in tables[:2])
            for name in a.keys() | b.keys():
                if a.get(name) != b.get(name):
                    evidence.append((table, section, name))
    assert sorted(evidence) == sorted(
        [
            ("Order Lines", "columns", "quantity"),
            ("Order Lines", "columns", "packing_slot"),
            ("Order Lines", "columns", "tracking_note"),
            ("Order Lines", "indexes", "Line price lookup"),
            ("shipments", "keys", "shipments_order_id_line_no_fkey"),
        ]
    )
    assert tables[0]["Order Lines"]["columns"][2][3] == "1"
    assert tables[1]["Order Lines"]["columns"][2][3] == "2"
    assert tables[0]["Order Lines"]["indexes"][0][1].endswith('"Unit Price" DESC)')
    assert tables[1]["Order Lines"]["indexes"][0][1].endswith('"Unit Price")')
    assert tables[1]["shipments"]["keys"][0][2].endswith("ON DELETE CASCADE")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--refresh", action="store_true", help="Refresh the synthetic catalog examples"
    )
    args = parser.parse_args()
    sql = "SELECT version();\nCREATE ROLE ds_reader; CREATE ROLE ds_limited;\n"
    for name in ("orders_dev", "orders_staging"):
        sql += f"CREATE DATABASE {name};\n\\connect {name}\n{BASE}{REFERENCE}{observe('ds_reader')}"
    sql += DRIFT + observe("ds_reader") + observe("ds_limited")
    launch = 'initdb -D /work/db --auth=trust --no-locale >/dev/null && pg_ctl -D /work/db -l /work/log -o "-k /work -c listen_addresses=" -w start >/dev/null && exec psql -X -h /work -U postgres -v ON_ERROR_STOP=1 -qAt'
    proc = subprocess.run(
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
            launch,
        ],
        input=sql,
        text=True,
        capture_output=True,
        check=True,
    )
    version, *rows = proc.stdout.splitlines()
    records = list(map(json.loads, rows))
    confirm(records)
    model = {}
    for key, record in zip(("dev", "same", "stage", "limited"), records, strict=True):
        encoded = json.dumps(
            record, sort_keys=True, ensure_ascii=False, separators=(",", ":")
        )
        model[key] = {
            "fingerprint": hashlib.sha256(encoded.encode()).hexdigest(),
            "content": record,
        }
    js = (
        "const catalogExamples = "
        + json.dumps(model, ensure_ascii=False, indent=2)
        + ";\n"
    )
    path = HERE / "fixture.js"
    if args.refresh:
        path.write_text(js)
    assert path.read_text() == js
    print(version)
    for key, value in model.items():
        print(key, value["fingerprint"])
    print(
        "Four captures validated. Seven full-scope differences and the hidden foreign key matched."
    )


if __name__ == "__main__":
    main()
