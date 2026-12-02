"""Verify catalog discovery using a real STDIO client and disposable PostgreSQL TLS."""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import secrets
import tempfile
import threading

from mcp_codex_acceptance import prepare_client, run_host
from postgres_desktop_fixture import database_fixture
from postgres_snapshot_acceptance import sql


def main():
    with tempfile.TemporaryDirectory(
        prefix="ds-mcp-catalog-", dir="/private/tmp"
    ) as tmp:
        root = Path(tmp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = secrets.token_hex(32)
            sql(
                db,
                f"""CREATE ROLE ds_shell_reader LOGIN NOINHERIT PASSWORD '{password}';
                CREATE ROLE ds_ai_meta NOLOGIN NOINHERIT;
                GRANT ds_ai_meta TO ds_shell_reader WITH INHERIT FALSE, SET TRUE;
                CREATE TABLE public.orders(tenant int,id bigint,PRIMARY KEY(tenant,id));
                CREATE TABLE public.order_lines(tenant int,order_id bigint,private_order bigint,unrelated_id bigint,
                  CONSTRAINT line_order FOREIGN KEY(tenant,order_id) REFERENCES public.orders(tenant,id),
                  CONSTRAINT hidden_order FOREIGN KEY(tenant,private_order) REFERENCES public.orders(tenant,id));
                GRANT USAGE ON SCHEMA public TO ds_shell_reader,ds_ai_meta;
                GRANT SELECT ON public.orders,public.order_lines TO ds_shell_reader;
                GRANT REFERENCES(tenant,id) ON public.orders TO ds_ai_meta;
                GRANT REFERENCES(tenant,order_id) ON public.order_lines TO ds_ai_meta;""",
            )
            done = threading.Event()
            operations = {
                "restrict-pair": "REVOKE REFERENCES(order_id) ON public.order_lines FROM ds_ai_meta",
                "restore-pair": "GRANT REFERENCES(order_id) ON public.order_lines TO ds_ai_meta",
                "replace-fk": "ALTER TABLE public.order_lines DROP CONSTRAINT line_order, ADD CONSTRAINT line_order "
                "FOREIGN KEY (tenant,order_id) REFERENCES public.orders(tenant,id)",
            }

            def mutate():
                for marker, statement in operations.items():
                    while not (root / marker).exists():
                        if done.wait(0.05):
                            return
                    sql(db, statement)
                    (root / (marker + ".done")).touch()

            with ThreadPoolExecutor(max_workers=1) as pool:
                worker = pool.submit(mutate)
                try:
                    run_host(
                        root,
                        db,
                        password,
                        "mcp_row_integration::stock_client_reads_only_reviewed_physical_relationship",
                    )
                    assert (root / "passed").exists()
                finally:
                    done.set()
                worker.result()
            print(
                "Stock Codex received exactly the four reviewed catalog payloads. Revoked pair privileges, a recreated FK and revoked consent withheld results."
            )


if __name__ == "__main__":
    main()
