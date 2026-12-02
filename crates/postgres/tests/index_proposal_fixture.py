"""Run the native estimated plan, transactional index and lost-commit checks against temporary PostgreSQL."""

import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
# The acceptance helpers live at the repository root, outside this crate.
from postgres_desktop_fixture import database_fixture, tls  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402

with tempfile.TemporaryDirectory(prefix="ds-index-driver-") as temp:
    root = Path(temp)
    with database_fixture(root, False) as (db, _):
        password = secrets.token_urlsafe(30)
        (root / "agent_login").touch(mode=0o600)
        (root / "agent_login").write_text(password)
        sql(
            db,
            f"""
          CREATE ROLE ds_index_writer NOLOGIN;
          CREATE ROLE ds_plan_reader NOLOGIN;
          CREATE ROLE index_login LOGIN PASSWORD '{password}';
          GRANT ds_plan_reader, ds_index_writer TO index_login WITH INHERIT FALSE, SET TRUE;
          GRANT CREATE ON SCHEMA public TO ds_index_writer;
          SET ROLE ds_index_writer;
          CREATE TABLE public."archived orders"(id bigint PRIMARY KEY, account bigint NOT NULL, placed timestamptz NOT NULL);
          INSERT INTO public."archived orders" SELECT n,n%100, '2020-01-01'::timestamptz+ n*'1 minute'::interval
               FROM generate_series(1,10000)n;
          CREATE INDEX account_existing ON public."archived orders"(account);
          GRANT SELECT(id,account,placed) ON public."archived orders" TO ds_plan_reader;
          ANALYZE public."archived orders";
        """,
        )
        before = sql(
            db,
            "SELECT md5(string_agg(t::text,'' ORDER BY id)) FROM public.\"archived orders\" t;",
        )
        with (root / "server/pg_hba.conf").open("a") as out:
            out.write("hostnossl postgres index_login all scram-sha-256\n")
        sql(db, "SELECT pg_reload_conf()")
        print("PostgreSQL", sql(db, "SHOW server_version"), flush=True)
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--locked",
                "-p",
                "datastratum-postgres",
                "--features",
                "fixtures",
                "--test",
                "index_proposal",
                "--",
                "--ignored",
                "--exact",
                "review_build_and_verify",
            ],
            check=True,
            cwd=ROOT,
            env=dict(
                os.environ,
                DS_INDEX_DRIVER=str(root),
                DS_INDEX_PORT=str(tls.published_port(db, 5432)),
            ),
        )
        assert (
            sql(
                db,
                "SELECT md5(string_agg(t::text,'' ORDER BY id)) FROM public.\"archived orders\" t;",
            )
            == before
        )
        print("10,000 source rows retained their original contents.")
