"""Verify row grants against a disposable PostgreSQL server through the production TLS reader."""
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

with tempfile.TemporaryDirectory(prefix="ds-row-reader-") as temp:
    root = Path(temp)
    with database_fixture(root, False) as (db, _):
        password = secrets.token_urlsafe(30)
        path = root / "login"
        path.touch(mode=0o600)
        path.write_text(password)
        sql(db, f"""
            CREATE ROLE ds_mcp_reader NOLOGIN;
            CREATE ROLE row_login LOGIN NOINHERIT PASSWORD '{password}';
            GRANT ds_mcp_reader TO row_login WITH INHERIT FALSE, SET TRUE;
            CREATE TABLE public.orders(id bigint PRIMARY KEY, status text, is_gift boolean, private_note text);
            INSERT INTO public.orders VALUES
                (9007199254740993,'packed',false,'local'),(9007199254740996,'queued',true,'local'),
                (9007199254740997,NULL,false,'local'),(9007199254740999,'shipped',false,'local'),
                (9007199254741002,'packed',true,'local'),(9007199254741006,'new',false,'local');
            GRANT USAGE ON SCHEMA public TO ds_mcp_reader;
            GRANT SELECT(id,status,is_gift) ON public.orders TO ds_mcp_reader;
        """)
        print("PostgreSQL", sql(db, "SHOW server_version"), flush=True)
        subprocess.run(["cargo", "test", "--offline", "--locked", "-p", "datastratum-postgres",
                        "--test", "row_read", "--", "--ignored", "--exact", "read_reviewed_window"],
                       cwd=ROOT, check=True, env=dict(os.environ, DS_ROW_ROOT=temp,
                       DS_ROW_PORT=str(tls.published_port(db, 5432))))
