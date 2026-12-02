"""Exercise the normal CLI binary against the project's disposable TLS PostgreSQL server."""

import json
import os
from pathlib import Path
import secrets
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql


def exercise(binary):
    with tempfile.TemporaryDirectory(prefix="ds-cli-saved-query-") as tmp:
        work = Path(tmp)
        with database_fixture(work, False) as (db, _):
            password = secrets.token_hex(32)
            sql(
                db,
                f"""
                CREATE ROLE cli_fixture LOGIN PASSWORD '{password}';
                CREATE TABLE cli_orders (id bigint PRIMARY KEY, total numeric(24,4), note text);
                INSERT INTO cli_orders VALUES (9007199254740993,123456.0700,NULL),(9007199254740994,NULL,'');
                GRANT SELECT, INSERT ON cli_orders TO cli_fixture;
                CREATE FUNCTION cli_insert() RETURNS bigint LANGUAGE SQL VOLATILE AS
                    'INSERT INTO cli_orders VALUES (9,NULL,NULL) RETURNING id';
            """,
            )
            env = dict(
                os.environ,
                PGHOST="localhost",
                PGHOSTADDR="127.0.0.1",
                PGPORT=str(tls.published_port(db, 5432)),
                PGDATABASE="postgres",
                PGUSER="cli_fixture",
                PGPASSWORD=password,
                PGSSLROOTCERT=str(work / "ca.crt"),
            )
            source = work / "report.sql"
            call = [
                str(binary),
                "--state-dir",
                str(work / "state"),
                "query",
                "--file",
                str(source),
            ]

            def run(statement, flags=(), ok=True):
                source.write_text(statement)
                result = subprocess.run(
                    [*call, *flags], capture_output=True, env=env, timeout=45
                )
                assert (result.returncode == 0) == ok, (
                    result.returncode,
                    result.stderr.decode(),
                )
                if ok:
                    return json.loads(result.stdout)
                assert not result.stdout and password.encode() not in result.stderr
                return result.stderr.decode()

            select = "SELECT id,total,note FROM public.cli_orders ORDER BY id;"
            page = run(select, ["--limit", "1"])
            assert (
                page["truncatedBy"] == "rows"
                and page["truncated"]
                and len(page["rows"]) == 1
            )
            assert [x["value"] for x in page["rows"][0][:2]] == [
                "9007199254740993",
                "123456.0700",
            ]
            assert page["rows"][0][2] == {"kind": "null"}
            both = run(select, ["--limit", "2"])
            assert not both["truncated"] and both["rows"][1][2] == {
                "kind": "text",
                "value": "",
            }
            assert both["rowBytes"] == len(
                json.dumps(both["rows"], separators=(",", ":")).encode()
            )
            assert (
                run("SELECT id FROM cli_orders WHERE false;")["columns"][0][
                    "nativeType"
                ]
                == "int8"
            )
            assert run("VALUES ('a;b'::text),('x');")["rows"][0][0]["value"] == "a;b"
            assert (
                run("WITH a AS (VALUES(1)) SELECT * FROM a;")["rows"][0][0]["value"]
                == "1"
            )
            byte_page = run("SELECT repeat('q',400000) FROM generate_series(1,4)")
            assert len(byte_page["rows"]) == 2 and byte_page["truncatedBy"] == "bytes"
            run("SELECT repeat('q',2000000)", ok=False)
            run("SELECT 1; SELECT 2;", ok=False)
            run("SET TRANSACTION READ WRITE;", ok=False)
            run("INSERT INTO cli_orders VALUES (9,NULL,NULL);", ok=False)
            run(
                "WITH changed AS (INSERT INTO cli_orders VALUES (9,NULL,NULL) RETURNING id) SELECT * FROM changed;",
                ok=False,
            )
            assert "25006" in run("SELECT cli_insert()", ok=False)
            assert "42P01" in run("SELECT * FROM relation_private_marker", ok=False)
            assert "relation_private_marker" not in run(
                "SELECT * FROM relation_private_marker", ok=False
            )
            assert sql(db, "SELECT count(*) FROM cli_orders") == "2"
            # Wait for our fixture's FETCH to become active before delivering a real user interrupt.
            source.write_text("SELECT pg_sleep(25)")
            process = subprocess.Popen(
                call, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE
            )
            try:
                until = time.monotonic() + 10
                while time.monotonic() < until:
                    if (
                        sql(
                            db,
                            "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE usename='cli_fixture' AND state='active' AND query LIKE 'FETCH %')",
                        )
                        == "t"
                    ):
                        break
                    time.sleep(0.04)
                else:
                    raise AssertionError("the saved query did not enter FETCH")
                process.send_signal(signal.SIGINT)
                output, error = process.communicate(timeout=7)
                assert process.returncode and not output and b"57014" in error, error
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait()
            with sqlite3.connect(work / "state" / "activity.sqlite") as journal:
                assert "relation_private_marker" not in "\n".join(journal.iterdump())
            print(
                "PostgreSQL",
                sql(db, "SHOW server_version"),
                "· saved query typing, exact limits, native read-only refusal, cancellation and redacted diagnostics passed.",
            )


if __name__ == "__main__":
    subprocess.run(
        ["cargo", "build", "--offline", "--locked", "-p", "datastratum-cli"],
        cwd=ROOT,
        check=True,
    )
    exercise(ROOT / "target" / "debug" / "datastratum")
