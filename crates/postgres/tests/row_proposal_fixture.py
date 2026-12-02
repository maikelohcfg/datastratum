"""Exercise a restricted staging writer on disposable TLS PostgreSQL and drop one commit reply."""
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture, tls
from postgres_snapshot_acceptance import sql

with tempfile.TemporaryDirectory(prefix="ds-row-proposal-") as temp:
    root = Path(temp)
    with database_fixture(root, False) as (db, _):
        password = secrets.token_hex(30)
        path = root / "login"
        path.touch(mode=0o600)
        path.write_text(password)
        sql(db, f"""
            CREATE ROLE ds_mcp_row_writer NOLOGIN;
            CREATE ROLE change_login LOGIN NOINHERIT PASSWORD '{password}';
            GRANT ds_mcp_row_writer TO change_login WITH INHERIT FALSE, SET TRUE;
            CREATE TABLE public.orders(id bigint PRIMARY KEY, status text NOT NULL, private_note text);
            INSERT INTO public.orders VALUES (1044,'open','local'),(1045,'open','local');
            GRANT USAGE ON SCHEMA public TO ds_mcp_row_writer;
            GRANT SELECT(id,status,tableoid,xmin),UPDATE(status) ON public.orders TO ds_mcp_row_writer;
        """)
        with (root / "server/pg_hba.conf").open("a") as out:
            out.write("hostnossl postgres change_login all scram-sha-256\n")
        sql(db, "SELECT pg_reload_conf()")
        print("PostgreSQL", sql(db, "SHOW server_version"), flush=True)
        subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "datastratum-postgres", "--features", "fixtures",
                        "--test", "row_proposal", "--", "--ignored", "--exact", "guarded_writer"],
                       cwd=ROOT, check=True, env=dict(os.environ, DS_PROPOSAL_ROOT=temp,
                       DS_PROPOSAL_PORT=str(tls.published_port(db, 5432))))
        assert sql(db, "SELECT id||':'||status||':'||private_note FROM public.orders ORDER BY id") == "1045:open:local"
