"""Rehearse additive table DDL on isolated PostgreSQL and compare independent catalog observations."""

import json
import subprocess
import time

BASE = """
CREATE ROLE ds_designer LOGIN;
CREATE ROLE ds_reader LOGIN;
CREATE DATABASE fixture_db;
\\connect fixture_db
CREATE SCHEMA dispatch AUTHORIZATION ds_designer;
SET ROLE ds_designer;
CREATE TABLE dispatch."Shipment Items" (
  item_id bigint PRIMARY KEY,
  quantity integer NOT NULL DEFAULT 1,
  unit_price numeric(12,2) NOT NULL,
  line_total numeric(16,2) GENERATED ALWAYS AS (quantity*unit_price) STORED,
  CONSTRAINT quantity_positive CHECK (quantity > 0));
CREATE INDEX item_price_lookup ON dispatch."Shipment Items"(unit_price) INCLUDE (item_id) WHERE quantity>1;
COMMENT ON TABLE dispatch."Shipment Items" IS 'Synthetic shipment fixture';
INSERT INTO dispatch."Shipment Items"(item_id,quantity,unit_price) VALUES (1,2,11.25),(2,1,0.50);
GRANT USAGE ON SCHEMA dispatch TO ds_reader;
GRANT SELECT ON dispatch."Shipment Items" TO ds_reader;
"""
TABLE = 'dispatch."Shipment Items"'
COLUMN = "ALTER TABLE ONLY " + TABLE + ' ADD COLUMN "Carrier ref" text;'
UNIQUE = (
    "ALTER TABLE ONLY "
    + TABLE
    + ' ADD CONSTRAINT "shipment_carrier_ref_key" UNIQUE ("Carrier ref");'
)
OBS = """
WITH t AS (SELECT 'dispatch."Shipment Items"'::regclass::oid AS oid)
SELECT json_build_object(
'columns',(SELECT json_object_agg(a.attname,json_build_array(format_type(a.atttypid,a.atttypmod),a.attnotnull,a.attgenerated,pg_get_expr(d.adbin,d.adrelid)) ORDER BY a.attnum)
 FROM t JOIN pg_attribute a ON a.attrelid=t.oid LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum WHERE a.attnum>0 AND NOT a.attisdropped),
'constraints',(SELECT json_object_agg(conname,pg_get_constraintdef(c.oid,false)) FROM t JOIN pg_constraint c ON c.conrelid=t.oid),
'indexes',(SELECT json_object_agg(ic.relname,pg_get_indexdef(ic.oid)) FROM t JOIN pg_index i ON i.indrelid=t.oid JOIN pg_class ic ON ic.oid=i.indexrelid),
'comment',obj_description((SELECT oid FROM t),'pg_class'));
"""


def run():
    cid = subprocess.check_output(
        [
            "docker",
            "run",
            "--rm",
            "--detach",
            "--pull=never",
            "--network",
            "none",
            "--label",
            "org.datastratum.test=table-designer-design",
            "--tmpfs",
            "/var/lib/postgresql/data",
            "-e",
            "POSTGRES_HOST_AUTH_METHOD=trust",
            "postgres:16.16-bookworm",
        ],
        text=True,
    ).strip()

    def cmd(role, db="fixture_db"):
        return [
            "docker",
            "exec",
            "-i",
            cid,
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            role,
            "-d",
            db,
        ]

    def sql(s, role="ds_designer", db="fixture_db", error=None):
        proc = subprocess.run(
            cmd(role, db),
            input="\\set VERBOSITY verbose\nSET search_path=pg_catalog;\n" + s,
            text=True,
            capture_output=True,
        )
        if error:
            assert proc.returncode and error in proc.stderr, (error, proc.stderr)
        else:
            proc.check_returncode()
        return proc.stdout.strip()

    def obs():
        return json.loads(sql(OBS, "ds_reader"))

    try:
        for _ in range(100):
            if (
                subprocess.run(
                    [
                        "docker",
                        "exec",
                        cid,
                        "sh",
                        "-c",
                        'test "$(cat /proc/1/comm)" = postgres && pg_isready -q',
                    ],
                    capture_output=True,
                ).returncode
                == 0
            ):
                break
            time.sleep(0.15)
        else:
            raise TimeoutError("Fixture failed to start")
        sql(BASE, "postgres", "postgres")
        baseline = obs()
        assert (
            baseline["columns"]["line_total"][2] == "s"
            and "WHERE" in baseline["indexes"]["item_price_lookup"]
        )
        sql(COLUMN, "ds_reader", error="42501")
        sql(
            "BEGIN; "
            + COLUMN
            + " ALTER TABLE ONLY "
            + TABLE
            + ' ADD CONSTRAINT item_price_lookup UNIQUE ("Carrier ref"); COMMIT;',
            error="42P07",
        )
        assert obs() == baseline
        held = subprocess.Popen(
            cmd("ds_designer"),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        try:
            held.stdin.write(
                "BEGIN; LOCK TABLE ONLY "
                + TABLE
                + " IN ACCESS SHARE MODE; SELECT 'ready';\n"
            )
            held.stdin.flush()
            assert held.stdout.readline().strip() == "ready"
            sql(
                "BEGIN; SET LOCAL lock_timeout='200ms'; " + COLUMN + " COMMIT;",
                error="55P03",
            )
        finally:
            held.stdin.close()
            held.wait(timeout=8)
        assert obs() == baseline
        sql("BEGIN; " + COLUMN + UNIQUE + " COMMIT;")
        observed = obs()
        assert observed["columns"].pop("Carrier ref") == ["text", False, "", None]
        assert (
            observed["constraints"].pop("shipment_carrier_ref_key")
            == 'UNIQUE ("Carrier ref")'
        )
        assert (
            sql(
                "SELECT indisunique AND indisvalid AND indisready FROM pg_index WHERE indexrelid='dispatch.shipment_carrier_ref_key'::regclass;"
            )
            == "t"
        )
        assert "UNIQUE INDEX" in observed["indexes"].pop("shipment_carrier_ref_key")
        assert observed == baseline
        assert (
            sql(
                "SELECT count(*),count(\"Carrier ref\"),string_agg(line_total::text,',' ORDER BY item_id) FROM "
                + TABLE
                + ";"
            )
            == "2|0|22.50,0.50"
        )
        sql(COLUMN, error="42701")
        sql(
            "BEGIN; ALTER TABLE ONLY "
            + TABLE
            + ' ADD COLUMN "Ref ""B""" bigint; ROLLBACK;'
        )
        sql(
            "ALTER TABLE ONLY "
            + TABLE
            + " ALTER COLUMN \"Carrier ref\" SET DEFAULT 'later';"
        )
        different = obs()
        assert different["columns"]["Carrier ref"][3] is not None
        print(sql("SELECT version();"))
        print(
            "Fresh catalog reads preserved all existing columns, constraints, indexes and comment; verified nullable text, named UNIQUE, backing index, two NULLs and both generated numeric values."
        )
        print(
            "Received owner denial 42501, occupied index 42P07 with full rollback, lock timeout 55P03, duplicate column 42701 and detected subsequent catalog drift."
        )
    finally:
        subprocess.run(
            ["docker", "stop", "-t", "0", cid], check=True, stdout=subprocess.DEVNULL
        )


if __name__ == "__main__":
    run()
