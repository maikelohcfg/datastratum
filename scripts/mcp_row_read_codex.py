"""Verify one-use MCP deliveries via stock Codex, a saved profile, and disposable TLS PostgreSQL."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import secrets
import tempfile
import threading

from mcp_codex_acceptance import prepare_client, run_host
from postgres_desktop_fixture import database_fixture
from postgres_snapshot_acceptance import sql

PRIVATE = "row-private-sentinel-97cd"
SHARED = "row-reviewed-sentinel-4a9e"


def seed(db, query_plan=False):
    password = secrets.token_hex(32)
    sql(db, f"""
        CREATE ROLE ds_shell_reader LOGIN NOINHERIT PASSWORD '{password}';
        CREATE ROLE ds_mcp_reader NOLOGIN;
        GRANT ds_mcp_reader TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
        CREATE TABLE public.orders (id bigint PRIMARY KEY,status text,is_gift boolean,internal_note text);
        INSERT INTO public.orders VALUES
            (9007199254740993,'{SHARED}',false,'{PRIVATE}'),(9007199254740996,'queued',true,'secret'),
            (9007199254740997,NULL,false,'secret'),(9007199254740999,'shipped',false,'secret'),
            (9007199254741002,'packed',true,'secret'),(9007199254741006,repeat('x',5000),false,'secret');
        GRANT USAGE ON SCHEMA public TO ds_shell_reader,ds_mcp_reader;
        GRANT SELECT ON public.orders TO ds_shell_reader;
        GRANT SELECT(id,status,is_gift) ON public.orders TO ds_mcp_reader;
    """)
    if query_plan:
        sql(db, """INSERT INTO public.orders SELECT 9007199254742000+i, 'queued', false, 'local'
                FROM generate_series(1,5000) AS i; ANALYZE public.orders""")
    return password


def checksum(db):
    return sql(db, "SELECT md5(jsonb_agg(to_jsonb(o) ORDER BY id)::text) FROM public.orders o")


def run(query_plan=False):
    with tempfile.TemporaryDirectory(prefix="ds-mcp-rows-", dir="/private/tmp") as temp:
        root = Path(temp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = seed(db, query_plan=query_plan)
            before = checksum(db)
            done = threading.Event()

            def changes():
                steps = [
                    ("change-row", "UPDATE public.orders SET status='changed' WHERE id=9007199254740993"),
                    ("restore-row", f"UPDATE public.orders SET status='{SHARED}' WHERE id=9007199254740993"),
                    ("revoke-column", "REVOKE SELECT(status) ON public.orders FROM ds_mcp_reader"),
                ]
                for name, stmt in (steps[-1:] if query_plan else steps):
                    while not (root / name).exists():
                        if done.wait(.015):
                            return
                    sql(db, stmt)
                    (root / (name + "-done")).touch()

            with ThreadPoolExecutor(max_workers=1) as executor:
                worker = executor.submit(changes)
                try:
                    case = "stock_client_receives_estimate_and_opens_unsent_editor" if query_plan else "stock_client_reads_reviewed_page_once"
                    run_host(root, db, password, "mcp_row_integration::" + case)
                finally:
                    done.set()
                    worker.result()
            assert (root / "revoke-column-done").exists() and checksum(db) == before
            for file in (root / "state").rglob("*"):
                if file.is_file():
                    contents = file.read_bytes()
                    assert all(s.encode() not in contents for s in (SHARED, PRIVATE, password, "9007199254740992"))
            if query_plan:
                print("Codex received the exact structural estimate and opened its matching unsent editor. Access loss withheld a pending estimate. The original data checksum matched.")
                return
            print("Codex received the exact authorized page once. Pending reads were withheld after revocation, data and privilege changes. Local audit files contained neither fixture row marker.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--query-plan", action="store_true", help="Verify the estimate and optional editor handoff")
    run(parser.parse_args().query_plan)
