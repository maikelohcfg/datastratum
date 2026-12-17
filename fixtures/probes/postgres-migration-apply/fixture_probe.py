"""Exercise the proposed migration on project-owned PostgreSQL databases. No published ports."""

import argparse
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
from runpy import run_path
import subprocess
import time
import uuid

HERE = Path(__file__).resolve().parent
plan = run_path(str(HERE.parent / "postgres-migration-plan/fixture_probe.py"))
prior = plan["prior"]
CATALOG = prior["snapshot"]["CATALOG"].strip().rstrip(";")
DDL = plan["statements"]
ROLE = "ds_migrator"
TABLE = '"dispatch"."Order Lines"'
APP = "ds-apply-fixture"
LOCK = 381064


def run(*args, **kwargs):
    return subprocess.run(
        args, text=True, capture_output=True, check=True, **kwargs
    ).stdout.strip()


@contextmanager
def cluster():
    name = APP + "-" + uuid.uuid4().hex[:12]
    boot = (
        "initdb -D /work/data --auth=trust --no-locale >/dev/null && "
        "exec postgres -D /work/data -k /work -c listen_addresses="
    )
    run(
        "docker",
        "run",
        "--pull=never",
        "--rm",
        "-d",
        "--network",
        "none",
        "--user",
        "postgres",
        "--name",
        name,
        "--tmpfs",
        "/work:rw,mode=1777",
        "postgres:16.16-bookworm",
        "bash",
        "-ec",
        boot,
    )
    try:
        for _ in range(100):
            if (
                subprocess.run(
                    ["docker", "exec", name, "pg_isready", "-h", "/work"],
                    capture_output=True,
                ).returncode
                == 0
            ):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("Disposable fixture did not start")
        yield name
    finally:
        run("docker", "stop", "-t", "1", name)


class Rehearsal:
    def __init__(self, name):
        self.name = name

    def psql(self, database, role):
        return [
            "psql",
            "-XqAt",
            "-h",
            "/work",
            "-U",
            role,
            "-d",
            database,
            "-v",
            "ON_ERROR_STOP=1",
            "-v",
            "VERBOSITY=verbose",
        ]

    def sql(self, database, query, role="postgres"):
        return run(
            "docker",
            "exec",
            "-i",
            self.name,
            *self.psql(database, role),
            input=query,
            timeout=20,
        )

    def observe(self, database, role=ROLE):
        return json.loads(
            self.sql(
                database,
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SET LOCAL search_path=pg_catalog;\n"
                + CATALOG
                + ";\nCOMMIT;",
                role,
            )
        )

    def clone(self, name):
        self.sql("postgres", f"CREATE DATABASE {name} TEMPLATE orders_staging;")

    def preflight(self, db, expected, origin, statements):
        # Bind a fresh local session to the recorded database, role and reviewed content.
        encoded = json.dumps(expected, ensure_ascii=False).replace("'", "''")
        return self.sql(
            db,
            rf"""
BEGIN;
SET LOCAL search_path=pg_catalog;
SET LOCAL lock_timeout='2s';
SELECT current_database()='{origin[0]}' AND
  (SELECT oid FROM pg_database WHERE datname=current_database())={origin[1]} AND
  current_user='{ROLE}' AS bound \gset
\if :bound
LOCK TABLE ONLY {TABLE} IN ACCESS EXCLUSIVE MODE;
WITH captured(observed) AS ({CATALOG})
SELECT observed='{encoded}'::jsonb AND
  has_schema_privilege('dispatch','CREATE') AND
  pg_has_role(current_user,(SELECT relowner FROM pg_class WHERE oid='{TABLE}'::regclass),'USAGE') AND
  NOT EXISTS (SELECT FROM pg_inherits WHERE inhparent='{TABLE}'::regclass OR inhrelid='{TABLE}'::regclass) AND
  to_regclass('dispatch."Packing slot lookup"') IS NULL AS fresh FROM captured \gset
\if :fresh
{statements}
COMMIT;
\echo committed
\else
ROLLBACK;
\echo stale
\endif
\else
ROLLBACK;
\echo wrong-target
\endif
""",
            ROLE,
        )

    def origin(self, db):
        return (
            db,
            int(
                self.sql(
                    db, "SELECT oid FROM pg_database WHERE datname=current_database();"
                )
            ),
        )

    def wait(self, db, query, description):
        end = time.monotonic() + 8
        while time.monotonic() < end:
            result = self.sql(db, query)
            if result:
                return result
            time.sleep(0.05)
        raise RuntimeError(description)

    def lost_reply(self, db, reaches_commit):
        # The server holds the writer at a fixture-only barrier. Stop the psql client
        # before releasing that barrier, so it cannot receive the COMMIT reply.
        def backend(app):
            return f"SELECT pid FROM pg_stat_activity WHERE application_name='{app}' AND datname=current_database()"

        def start(label, sql):
            cmd = self.psql(db, ROLE) + ["-c", sql]
            return subprocess.Popen(
                [
                    "docker",
                    "exec",
                    "-e",
                    "PGAPPNAME=" + label,
                    self.name,
                    "sh",
                    "-ec",
                    'echo $$ > "$1"; shift; exec "$@"',
                    "fixture",
                    "/work/" + label + ".pid",
                    *cmd,
                ],
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )

        gate = start(
            "ds_gate", f"SELECT pg_advisory_lock({LOCK}); SELECT pg_sleep(30);"
        )
        writer = None
        try:
            gate_pid = int(
                self.wait(
                    db,
                    backend("ds_gate") + " AND wait_event='PgSleep'",
                    "Missing fixture gate",
                )
            )
            writer = start(
                "ds_apply",
                "BEGIN;\n"
                + "\n".join(DDL)
                + f"\nSELECT pg_advisory_xact_lock({LOCK}); COMMIT;",
            )
            record = self.wait(
                db,
                "SELECT json_build_array(pid,backend_start) FROM pg_stat_activity "
                "WHERE datname=current_database() AND application_name='ds_apply' AND wait_event='advisory'",
                "Writer did not reach the fixture barrier",
            )
            pid, began = json.loads(record)
            orig = f"SELECT 1 FROM pg_stat_activity WHERE pid={int(pid)} AND backend_start='{began}'::timestamptz"
            assert self.sql(db, orig, ROLE) == "1"
            client = int(run("docker", "exec", self.name, "cat", "/work/ds_apply.pid"))
            run(
                "docker",
                "exec",
                self.name,
                "sh",
                "-c",
                'kill -STOP "$1"',
                "fixture",
                str(client),
            )
            if reaches_commit:
                assert self.sql(db, f"SELECT pg_terminate_backend({gate_pid});") == "t"
                self.wait(
                    db,
                    orig + " AND state='idle' AND xact_start IS NULL",
                    "Server did not finish its transaction with client stopped",
                )
            else:
                assert self.sql(db, f"SELECT pg_terminate_backend({int(pid)});") == "t"
            run(
                "docker",
                "exec",
                self.name,
                "sh",
                "-c",
                'kill -KILL "$1"',
                "fixture",
                str(client),
            )
            writer.communicate(timeout=5)
            assert writer.returncode != 0
            self.wait(
                db,
                "SELECT 1 WHERE NOT EXISTS (" + orig + ")",
                "Original writer did not end",
            )
            return self.observe(db)
        finally:
            self.sql(
                db,
                "SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE application_name IN ('ds_gate','ds_apply');",
            )
            gate.communicate(timeout=5)
            if writer and writer.poll() is None:
                writer.terminate()
                writer.communicate(timeout=5)


def fixture():
    with cluster() as name:
        r = Rehearsal(name)
        print(r.sql("postgres", "SELECT version();"))
        r.sql(
            "postgres",
            "CREATE ROLE ds_reader LOGIN; CREATE ROLE ds_limited; CREATE ROLE ds_migrator LOGIN;",
        )
        for db in ("orders_dev", "orders_staging"):
            r.sql("postgres", f"CREATE DATABASE {db};")
            r.sql(db, prior["BASE"] + plan["reference"])
        r.sql(
            "orders_staging",
            prior["DRIFT"]
            + f"""
GRANT USAGE,CREATE ON SCHEMA dispatch TO {ROLE};
GRANT SELECT ON ALL TABLES IN SCHEMA dispatch TO {ROLE};
ALTER TABLE {TABLE} OWNER TO {ROLE};
INSERT INTO dispatch.orders VALUES (1);
INSERT INTO {TABLE} ("Order ID","Line No") VALUES (1,1);
""",
        )
        ref = r.observe("orders_dev", "ds_reader")
        before = r.observe("orders_staging")
        assert ref["coverage"] == before["coverage"] == "Captured scope"
        assert (
            r.sql(
                "orders_staging",
                "SELECT rolsuper FROM pg_roles WHERE rolname=current_user;",
                ROLE,
            )
            == "f"
        )
        assert (
            r.sql(
                "orders_staging",
                "SELECT has_schema_privilege('dispatch','CREATE');",
                "ds_reader",
            )
            == "f"
        )
        for db in ("ds_stale", "ds_cancel", "ds_ack_lost", "ds_ack_absent", "ds_wrong"):
            r.clone(db)
        q = "\n".join(DDL)
        target = r.origin("orders_staging")
        assert r.preflight("ds_wrong", before, target, q) == "wrong-target"
        assert r.observe("ds_wrong") == before
        r.sql("ds_stale", f"ALTER TABLE {TABLE} ALTER COLUMN quantity SET DEFAULT 7;")
        assert r.preflight("ds_stale", before, r.origin("ds_stale"), q) == "stale"
        stale = r.observe("ds_stale")
        # An incompatible existing view occupies the index name, a namespace fact outside format 1.
        r.sql("ds_wrong", 'CREATE VIEW dispatch."Packing slot lookup" AS SELECT 1;')
        assert r.observe("ds_wrong") == before
        assert r.preflight("ds_wrong", before, r.origin("ds_wrong"), q) == "stale"
        # A fixture-only wait holds the worker between the first and second DDL steps.
        # Cancel its active wait and explicitly roll back on the same connection.
        rolling = subprocess.Popen(
            [
                "docker",
                "exec",
                "-e",
                "PGAPPNAME=ds_cancelled",
                name,
                *r.psql("ds_cancel", ROLE),
                "-v",
                "QUIET=off",
                "-v",
                "ON_ERROR_STOP=0",
                "-c",
                "BEGIN;",
                "-c",
                DDL[0],
                "-c",
                "SELECT pg_sleep(30);",
                "-c",
                "ROLLBACK;",
            ],
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        pid = int(
            r.wait(
                "ds_cancel",
                "SELECT pid FROM pg_stat_activity WHERE application_name='ds_cancelled' AND wait_event='PgSleep'",
                "Worker failed to reach cancellation window",
            )
        )
        assert r.sql("ds_cancel", f"SELECT pg_cancel_backend({pid});", ROLE) == "t"
        stdout, stderr = rolling.communicate(timeout=6)
        assert "57014" in stderr and "ROLLBACK" in stdout, (stdout, stderr)
        assert r.observe("ds_cancel") == before

        assert r.preflight("orders_staging", before, target, q) == "committed"
        after = r.observe("orders_staging")
        lost = r.lost_reply("ds_ack_lost", True)
        absent = r.lost_reply("ds_ack_absent", False)
        assert lost == after and absent == before
        r.sql(
            "ds_ack_lost",
            f"ALTER TABLE {TABLE} ALTER COLUMN quantity SET DEFAULT 7;",
            ROLE,
        )
        mixed = r.observe("ds_ack_lost")
        changes = plan["differences"]
        expected = {
            ("Order Lines", "columns", "packing_slot"),
            ("Order Lines", "indexes", "Packing slot lookup"),
            ("Order Lines", "columns", "quantity"),
        }
        initial, residual = changes(ref, before), changes(ref, after)
        assert (
            len(initial) == 8
            and len(residual) == 5
            and set(initial) - set(residual) == expected
        )
        assert all(initial[key] == value for key, value in residual.items())
        assert len(set(changes(ref, mixed)) & expected) == 1
        r.sql(
            "orders_staging",
            f'INSERT INTO {TABLE} ("Order ID","Line No") VALUES (1,2);',
        )
        assert json.loads(
            r.sql(
                "orders_staging",
                f'SELECT json_agg(json_build_array("Line No",quantity,packing_slot) ORDER BY "Line No") FROM {TABLE};',
            )
        ) == [[1, 2, None], [2, 1, None]]
        script = plan["batch"]
        return dict(
            reference=plan["digest"](ref),
            before=plan["digest"](before),
            after=plan["digest"](after),
            stale=plan["digest"](stale),
            mixed=plan["digest"](mixed),
            sql=script,
            sqlHash=hashlib.sha256(script.encode()).hexdigest(),
            steps=DDL,
            remaining=sorted(
                [dict(table=t, kind=k, name=n) for t, k, n in residual],
                key=lambda x: (x["table"], x["kind"], x["name"]),
            ),
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--refresh", action="store_true")
    args = parser.parse_args()
    output = (
        "const applyFixture = "
        + json.dumps(fixture(), ensure_ascii=False, indent=2)
        + ";\n"
    )
    path = HERE / "fixture.js"
    if args.refresh:
        path.write_text(output)
    assert path.read_text() == output
    print(
        "Verified target binding, preflight drift and hidden name collision, rollback, committed and absent outcomes after unread acknowledgement, mixed state, and five unchanged omissions."
    )
