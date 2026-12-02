"""Exercise exact desktop index approvals and crash recovery on disposable PostgreSQL."""

import re
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import threading

from ai_context_acceptance import seed_ai, source_hash
from postgres_desktop_fixture import ROOT, database_fixture, tls
from postgres_snapshot_acceptance import sql


def seed_index_roles(db):
    sql(
        db,
        """
        CREATE ROLE ds_plan_reader NOLOGIN;
        CREATE ROLE ds_index_writer NOLOGIN;
        GRANT USAGE, CREATE ON SCHEMA public TO ds_index_writer;
        ALTER TABLE public.orders OWNER TO ds_index_writer;
        GRANT USAGE ON SCHEMA public TO ds_plan_reader;
        GRANT SELECT(id,customer_id,placed_at) ON public.orders TO ds_plan_reader;
        GRANT ds_plan_reader TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
        GRANT ds_index_writer TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
        ALTER ROLE ds_shell_reader SET log_statement = 'ddl';
        CREATE INDEX orders_customer_lookup ON public.orders(customer_id);
        ANALYZE public.orders;
    """,
    )


def exercise():
    with tempfile.TemporaryDirectory(prefix="ds-index-authority-") as name:
        root = Path(name).resolve()
        with database_fixture(root, False) as (db, _):
            password = seed_ai(db)
            seed_index_roles(db)
            before = source_hash(db)
            env = dict(
                os.environ,
                DS_INDEX_AUTHORITY_ROOT=str(root),
                DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                DS_PROFILE_READER_PASSWORD=password,
            )
            command = [
                "cargo",
                "test",
                "--locked",
                "--offline",
                "-p",
                "datastratum-desktop",
                "--features",
                "fixtures",
                "index_proposals::tests::approved_index_commands",
                "--",
                "--exact",
                "--ignored",
            ]
            stop = threading.Event()

            def conflict():
                for name, statement in (
                    ("remove-pending", "DROP INDEX public.ix_authority_pending"),
                    ("drift", "CREATE INDEX ix_authority_stale ON public.orders(id)"),
                    ("revoke", "REVOKE ds_index_writer FROM ds_shell_reader"),
                    (
                        "regrant",
                        "GRANT ds_index_writer TO ds_shell_reader WITH INHERIT FALSE, SET TRUE",
                    ),
                    (
                        "hide-column",
                        "REVOKE REFERENCES (placed_at) ON public.orders FROM ds_ai_meta",
                    ),
                    (
                        "restore-column",
                        "GRANT REFERENCES (placed_at) ON public.orders TO ds_ai_meta",
                    ),
                ):
                    while not (root / f"{name}-requested").exists():
                        if stop.wait(0.02):
                            return
                    sql(db, statement)
                    (root / f"{name}-complete").touch()

            thread = threading.Thread(target=conflict, daemon=True)
            thread.start()
            try:
                first = subprocess.run(
                    command,
                    cwd=ROOT,
                    env={**env, "DS_INDEX_AUTHORITY_PHASE": "create"},
                    stdout=subprocess.PIPE,
                    stderr=subprocess.STDOUT,
                    text=True,
                )
                if (
                    first.returncode == 0
                    or not re.search(r"exit (?:status|code): 86\b", first.stdout)
                    or not (root / "receipt").exists()
                ):
                    raise RuntimeError(
                        f"Expected process exit 86 after commit.\n{first.stdout}"
                    )
                receipt = (root / "receipt").read_text()
                store = root / "state/index-proposals/proposals.sqlite"
                if os.name == "posix":
                    assert store.stat().st_mode & 0o077 == 0
                    assert store.parent.stat().st_mode & 0o077 == 0
                assert password.encode() not in store.read_bytes()
                with sqlite3.connect(
                    store.as_uri() + "?mode=ro",
                    uri=True,
                ) as journal:
                    assert journal.execute(
                        "SELECT stage FROM proposals WHERE id=?", (receipt,)
                    ).fetchone() == ("running",)
                assert (
                    sql(
                        db,
                        "SELECT to_regclass('public.ix_authority_crash') IS NOT NULL",
                    )
                    == "t"
                )
                subprocess.run(
                    command,
                    cwd=ROOT,
                    env={**env, "DS_INDEX_AUTHORITY_PHASE": "restart"},
                    check=True,
                )
                with sqlite3.connect(
                    store.as_uri() + "?mode=ro",
                    uri=True,
                ) as journal:
                    assert journal.execute(
                        "SELECT stage,acknowledged FROM proposals WHERE id=?",
                        (receipt,),
                    ).fetchone() == ("observed", 0)
                for suffix in ["ack", "crash", "stale"]:
                    assert (
                        sql(
                            db,
                            f"SELECT to_regclass('public.ix_authority_{suffix}') IS NOT NULL",
                        )
                        == "t"
                    )
                for suffix in [
                    "declined",
                    "expired",
                    "unclaimed",
                    "production",
                    "revoked",
                    "metadata",
                ]:
                    assert (
                        sql(
                            db,
                            f"SELECT to_regclass('public.ix_authority_{suffix}') IS NULL",
                        )
                        == "t"
                    )
                logs = subprocess.check_output(
                    ["docker", "logs", db], stderr=subprocess.STDOUT, text=True
                )
                for index in ("ix_authority_ack", "ix_authority_crash"):
                    assert logs.count(f'CREATE INDEX "{index}"') == 1, (
                        "Writer dispatch count differed from one"
                    )
                assert logs.count('CREATE INDEX "ix_authority_pending"') == 2
                for suffix in (
                    "stale",
                    "declined",
                    "expired",
                    "unclaimed",
                    "production",
                    "revoked",
                    "metadata",
                ):
                    assert f'CREATE INDEX "ix_authority_{suffix}"' not in logs
                assert before == source_hash(db)
                print(
                    "Concurrent desktop approvals issued one DDL statement. The fixture rejected changed digests, wrong targets, expired and declined proposals, production, a name conflict and revoked writer authority. A committed index survived a process exit before journaling the acknowledgement. A reopened saved profile verified its exact definition without replay. Source row hashes matched."
                )
            finally:
                stop.set()
                thread.join()


if __name__ == "__main__":
    exercise()
