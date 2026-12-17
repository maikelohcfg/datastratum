"""Observe basic DBA metadata on an isolated PostgreSQL fixture, using real login sessions."""

import json
import subprocess
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
SETUP = """
CREATE ROLE ds_reader LOGIN;
CREATE ROLE ds_worker LOGIN;
CREATE ROLE ds_monitor LOGIN;
CREATE ROLE ds_dispatch;
GRANT ds_dispatch TO ds_reader,ds_monitor;
GRANT pg_read_all_stats TO ds_monitor;
CREATE DATABASE fixture_db;
CREATE DATABASE separate_db;
ALTER DATABASE fixture_db SET timezone TO 'UTC';
REVOKE CREATE,TEMPORARY ON DATABASE fixture_db FROM PUBLIC;
\\connect fixture_db
CREATE SCHEMA dispatch;
CREATE TABLE dispatch.orders (id bigint PRIMARY KEY, label text);
CREATE TABLE dispatch.closed_book (id bigint PRIMARY KEY);
GRANT USAGE ON SCHEMA dispatch TO ds_dispatch;
GRANT SELECT ON dispatch.orders TO ds_dispatch;
GRANT UPDATE (label) ON dispatch.orders TO ds_dispatch;
REVOKE SELECT ON pg_catalog.pg_stat_activity FROM PUBLIC;
GRANT SELECT ON pg_catalog.pg_stat_activity TO ds_reader,ds_monitor;
CREATE ROLE ds_denied LOGIN;
"""

SERVER = """
SELECT json_build_object('database',current_database(),'login',session_user,'role',current_user,
  'version',current_setting('server_version_num'),'timezone',current_setting('TimeZone'),
  'encoding',pg_encoding_to_char(d.encoding),'recovery',pg_is_in_recovery(),
  'readOnly',current_setting('transaction_read_only'),'startKnown',pg_postmaster_start_time() IS NOT NULL)
FROM pg_database d WHERE d.datname=current_database()
"""

SESSIONS = """
SELECT coalesce(json_agg(json_build_object(
  'self',pid=pg_backend_pid(),'role',usename,
  'visible',pg_has_role(usesysid,'USAGE') OR pg_has_role('pg_read_all_stats','USAGE'),
  'state',state,'waitType',wait_event_type,'wait',wait_event,
  'hasStart',backend_start IS NOT NULL,'hasPid',pid IS NOT NULL)
  ORDER BY pid),'[]')
FROM pg_stat_activity WHERE datname=current_database() AND usesysid IS NOT NULL
"""

GRANTS = """
SELECT json_build_object(
  'connect',has_database_privilege(current_database(),'CONNECT'),
  'createSchema',has_database_privilege(current_database(),'CREATE'),
  'temporary',has_database_privilege(current_database(),'TEMPORARY'),
  'usage',has_schema_privilege('dispatch','USAGE'),'create',has_schema_privilege('dispatch','CREATE'),
  'select',has_table_privilege('dispatch.orders','SELECT'),'insert',has_table_privilege('dispatch.orders','INSERT'),
  'update',has_table_privilege('dispatch.orders','UPDATE'),'delete',has_table_privilege('dispatch.orders','DELETE'),
  'anyUpdate',has_any_column_privilege('dispatch.orders','UPDATE'),
  'canReadAllStats',pg_has_role('pg_read_all_stats','USAGE'),
  'ordersVisible',has_schema_privilege('dispatch','USAGE') AND has_table_privilege('dispatch.orders','SELECT'),
  'otherVisible',has_schema_privilege('dispatch','USAGE') AND has_table_privilege('dispatch.closed_book','SELECT'))
"""


def run():
    args = [
        "docker",
        "run",
        "--rm",
        "--detach",
        "--pull=never",
        "--network",
        "none",
        "--label",
        "org.datastratum.test=dba-design",
        "--tmpfs",
        "/var/lib/postgresql/data",
        "-e",
        "POSTGRES_HOST_AUTH_METHOD=trust",
        "postgres:16.16-bookworm",
    ]
    cid = subprocess.check_output(args, text=True).strip()
    clients = []

    def cmd(role="postgres", db="fixture_db"):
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

    def sql(statement, role="postgres", db="fixture_db"):
        return subprocess.run(
            cmd(role, db), input=statement, text=True, capture_output=True, check=True
        ).stdout.strip()

    def observe(query, role):
        return json.loads(
            sql(
                "BEGIN READ ONLY; SET LOCAL search_path=pg_catalog; "
                + query
                + "; COMMIT;",
                role,
            )
        )

    def hold(role, db, statement):
        proc = subprocess.Popen(
            cmd(role, db),
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            text=True,
        )
        clients.append(proc)
        proc.stdin.write(statement + ";\n")
        proc.stdin.flush()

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
            raise TimeoutError("Disposable PostgreSQL failed to start")
        sql(SETUP, db="postgres")
        hold("ds_reader", "fixture_db", "SELECT 1")
        hold("ds_worker", "fixture_db", "SELECT pg_sleep(180)")
        hold("ds_worker", "separate_db", "SELECT pg_sleep(180)")
        for _ in range(100):
            ready = sql(
                "SELECT count(*) FROM pg_stat_activity WHERE (usename='ds_reader' AND state='idle') OR (usename='ds_worker' AND wait_event='PgSleep')"
            )
            if ready == "3":
                break
            time.sleep(0.05)
        else:
            raise TimeoutError("Fixture sessions failed to settle")
        for role in ["ds_reader", "ds_monitor"]:
            server = observe(SERVER, role)
            rows = observe(SESSIONS, role)
            grants = observe(GRANTS, role)
            assert (
                server["role"] == server["login"] == role
                and server["database"] == "fixture_db"
            )
            assert (
                server["version"] == "160016"
                and server["encoding"] == "UTF8"
                and server["readOnly"] == "on"
                and server["timezone"] == "UTC"
            )
            assert server["recovery"] is False and server["startKnown"]
            assert len(rows) == 3 and all(row["hasPid"] for row in rows)
            me = next(r for r in rows if r["self"])
            assert me["state"] == "active" and me["visible"] and me["hasStart"]
            worker = next(r for r in rows if r["role"] == "ds_worker")
            if role == "ds_reader":
                assert (
                    worker["visible"] is False
                    and worker["state"] is None
                    and worker["hasStart"] is False
                )
                assert worker["wait"] is None and worker["waitType"] is None
                peer = next(
                    r for r in rows if r["role"] == "ds_reader" and not r["self"]
                )
                assert peer["state"] == "idle" and peer["wait"] == "ClientRead"
            else:
                assert (
                    worker["visible"]
                    and worker["state"] == "active"
                    and worker["wait"] == "PgSleep"
                )
            assert grants == {
                "connect": True,
                "createSchema": False,
                "temporary": False,
                "usage": True,
                "create": False,
                "select": True,
                "insert": False,
                "update": False,
                "delete": False,
                "anyUpdate": True,
                "canReadAllStats": role == "ds_monitor",
                "ordersVisible": True,
                "otherVisible": False,
            }
            print(
                f"{role}: three current-database backends; foreign state={worker['state']!r}, wait={worker['wait']!r}; table UPDATE=false, one or more columns UPDATE=true"
            )
        refused = subprocess.run(
            cmd("ds_denied"),
            input="\\set VERBOSITY verbose\n" + SESSIONS + ";",
            text=True,
            capture_output=True,
        )
        assert refused.returncode and "42501" in refused.stderr
        print(sql("SELECT version();"))
        print(
            "Denied login received 42501; no PID, timestamps, query text or connection secrets retained."
        )
    finally:
        for proc in clients:
            proc.stdin.close()
        subprocess.run(
            ["docker", "stop", "-t", "0", cid], check=True, stdout=subprocess.DEVNULL
        )
        for proc in clients:
            proc.wait(timeout=10)


if __name__ == "__main__":
    run()
