"""Exercise the packaged PostgreSQL administration workbench against two real login roles."""

import secrets
import sqlite3
import subprocess
import time
from contextlib import closing

from postgres_snapshot_acceptance import arguments, drive_steps, exercise_package, sql


def setup(db):
    password = secrets.token_hex(32)
    sql(
        db,
        f"""
        CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}';
        CREATE ROLE ds_admin_worker LOGIN;
        CREATE ROLE ds_admin_grants;
        GRANT ds_admin_grants TO ds_shell_reader;
        CREATE SCHEMA dispatch;
        CREATE TABLE dispatch.orders(id bigint PRIMARY KEY, label text);
        CREATE TABLE dispatch.hidden_table(id bigint);
        GRANT USAGE ON SCHEMA dispatch TO ds_admin_grants;
        GRANT SELECT ON dispatch.orders TO ds_admin_grants;
        GRANT UPDATE(label) ON dispatch.orders TO ds_admin_grants;
        REVOKE SELECT ON pg_catalog.pg_stat_activity FROM PUBLIC;
        GRANT SELECT ON pg_catalog.pg_stat_activity TO ds_shell_reader;
        ALTER ROLE ds_shell_reader SET default_transaction_read_only=on;
    """,
    )
    return password


def catalog(db, query):
    return sql(db, "SET ROLE ds_shell_reader; " + query)


def walk(root, db, command, env, password=None):
    # A project-owned backend whose details the reader can see only with pg_read_all_stats.
    worker = subprocess.Popen(
        [
            "docker",
            "exec",
            db,
            "psql",
            "-XqAt",
            "-U",
            "ds_admin_worker",
            "-d",
            "postgres",
            "-c",
            "SELECT pg_sleep(300)",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        for _ in range(80):
            pid = sql(
                db,
                "SELECT pid FROM pg_stat_activity WHERE usename='ds_admin_worker' AND wait_event='PgSleep'",
            )
            if pid.isdecimal():
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("Fixture worker did not become observable")
        version = sql(db, "SHOW server_version_num")
        privilege = "SELECT has_table_privilege('dispatch.orders','UPDATE'),has_any_column_privilege('dispatch.orders','UPDATE'),has_table_privilege('dispatch.hidden_table','SELECT')"
        status = f"SELECT state,wait_event,backend_start IS NOT NULL FROM pg_stat_activity WHERE pid={int(pid)}"

        def checkpoint(stage):
            if stage == "reader":
                assert catalog(db, status) == "||f"
                assert catalog(db, privilege) == "f|t|f"
                sql(db, "GRANT pg_read_all_stats TO ds_shell_reader")
            elif stage == "monitor":
                assert catalog(db, status) == "active|PgSleep|t"
                # The live Explorer remains authenticated while the second login is unavailable.
                sql(db, "ALTER ROLE ds_shell_reader CONNECTION LIMIT 1")
            elif stage == "refresh_failed":
                sql(
                    db,
                    "ALTER ROLE ds_shell_reader CONNECTION LIMIT -1; REVOKE SELECT ON pg_catalog.pg_stat_activity FROM ds_shell_reader",
                )
            elif stage == "denied":
                assert (
                    catalog(
                        db,
                        "SELECT has_table_privilege('pg_catalog.pg_stat_activity','SELECT')",
                    )
                    == "f"
                )
                sql(
                    db, "GRANT SELECT ON pg_catalog.pg_stat_activity TO ds_shell_reader"
                )
            elif stage == "ending":
                assert (
                    sql(
                        db,
                        f"SELECT pg_cancel_backend(pid) FROM pg_stat_activity WHERE pid={int(pid)} AND usename='ds_admin_worker'",
                    )
                    == "t"
                )
                worker.wait(timeout=8)
            elif stage == "ended":
                assert (
                    sql(
                        db,
                        "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_admin_worker'",
                    )
                    == "0"
                )
            else:
                raise ValueError(stage)
            print("Independent PostgreSQL checkpoint", stage, flush=True)

        inspect = ["press", "Inspect PID " + pid]
        recipe = [
            ["expand", "Database tools"],
            ["press", "Administration"],
            ["contains", "Server overview"],
            ["contains", version],
            ["contains", "Read only"],
            ["press", "Privileges"],
            # AppKit native menus require the workbench to be frontmost.
            [
                "select" if password else "receipt",
                "Inspect scope",
                "Table · dispatch.orders",
            ],
            ["contains", "One or more columns have an effective UPDATE privilege."],
            ["press", "Sessions"],
            inspect,
            ["contains", "Its state, waits and start time are restricted"],
            ["screenshot"],
            ["checkpoint", "reader"],
            ["press", "Refresh"],
            ["contains", "PgSleep"],
            inspect,
            ["contains", "State and waits describe the instant of observation."],
            ["checkpoint", "monitor"],
            ["press", "Refresh"],
            ["contains", "Refresh unavailable"],
            ["contains", "PgSleep"],
            ["checkpoint", "refresh_failed"],
            ["press", "Refresh"],
            ["contains", "Session metadata denied"],
            ["contains", "42501"],
            ["checkpoint", "denied"],
            ["press", "Refresh"],
            ["contains", "PgSleep"],
            inspect,
            ["checkpoint", "ending"],
            ["press", "Refresh"],
            [
                "contains",
                "The selected session ended or its identity could no longer be confirmed in this observation.",
            ],
            ["checkpoint", "ended"],
        ]
        drive_steps(root, recipe, command, env, password, checkpoint)
    finally:
        if worker.poll() is None:
            worker.terminate()
            worker.wait(timeout=10)


def check_storage(path, _result):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as db:
        assert db.execute("SELECT count(*) FROM captures").fetchone() == (0,)
    print(
        "Administration completed without publishing a saved schema capture.",
        flush=True,
    )


if __name__ == "__main__":
    args = arguments(__doc__)
    exercise_package(args.package, args.screenshot, setup, walk, check_storage)
