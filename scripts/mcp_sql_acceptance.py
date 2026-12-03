"""Client-submitted SQL through the real MCP companion, desktop commands and a TLS PostgreSQL.

A disposable, digest-pinned PostgreSQL container is published on one loopback port
(default 23030). The desktop test pairs the real `datastratum-mcp` companion, reviews
and grants SQL access through the desktop's commands, and checks native refusals,
caps, review, revocation, profile changes and production exclusion. Afterwards this
script checks independently that no data changed and that local state holds no
fixture value, SQL text or password.
"""

import argparse
from contextlib import ExitStack
from pathlib import Path
import secrets
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, tls

SHARED = "sql-shared-sentinel"
PRIVATE = "sql-private-sentinel"


def psql(db, query):
    return subprocess.run(
        ["docker", "exec", "-i", db, "psql", "-X", "-At", "-v", "ON_ERROR_STOP=1", "-U", "postgres"],
        input=query, capture_output=True, text=True, check=True,
    ).stdout.strip()


def database(stack, work, port):
    assets = work / "server"
    assets.mkdir()
    tls.certificates(work, assets)
    owner = secrets.token_urlsafe(32)
    (assets / "password").write_text(owner)
    (assets / "password").chmod(0o600)
    (assets / "pg_hba.conf").write_text("local all all trust\nhostssl all all all scram-sha-256\n")
    image = tls.pinned_image("core", "postgres-dev", "postgres")
    startup = """set -eu
install -d -m 0700 -o postgres -g postgres /run/ds
install -m 0600 -o postgres -g postgres /fixture/password /run/ds/password
install -m 0600 -o postgres -g postgres /fixture/server.key /run/ds/server.key
install -m 0644 -o postgres -g postgres /fixture/server.crt /run/ds/server.crt
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_key_file=/run/ds/server.key -c ssl_cert_file=/run/ds/server.crt -c hba_file=/fixture/pg_hba.conf"""
    db = stack.enter_context(tls.container(
        "-p", f"127.0.0.1:{port}:5432",
        "--mount", f"type=bind,src={assets},dst=/fixture,readonly",
        "-e", "POSTGRES_PASSWORD_FILE=/run/ds/password",
        "--entrypoint", "sh", image, "-c", startup,
    ))
    tls.wait_container(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
    return db, owner


def seed(db):
    reader, writer = secrets.token_hex(32), secrets.token_hex(32)
    psql(db, f"""
        REVOKE TEMPORARY ON DATABASE postgres FROM PUBLIC;
        REVOKE CREATE ON SCHEMA public FROM PUBLIC;
        CREATE ROLE ds_shell_reader LOGIN PASSWORD '{reader}';
        CREATE ROLE ds_sql_writer LOGIN PASSWORD '{writer}';
        CREATE TABLE public.orders(id bigint PRIMARY KEY, label text, amount numeric(20,4), placed_at timestamptz);
        INSERT INTO public.orders VALUES
            (9007199254740993, '{SHARED}', 12345678901234.5678, '2026-01-02T03:04:05Z'),
            (2, 'two', 1, '2026-02-03T04:05:06Z');
        CREATE TABLE public.private_notes(id int, note text);
        INSERT INTO public.private_notes VALUES (1, '{PRIVATE}');
        CREATE SEQUENCE public.order_ids;
        CREATE TABLE public.audit_log(at timestamptz);
        CREATE FUNCTION public.touch() RETURNS int LANGUAGE sql SECURITY DEFINER
            AS $$ INSERT INTO public.audit_log VALUES (now()); SELECT 1 $$;
        GRANT USAGE ON SCHEMA public TO ds_shell_reader, ds_sql_writer;
        GRANT SELECT ON public.orders TO ds_shell_reader, ds_sql_writer;
        GRANT USAGE ON SEQUENCE public.order_ids TO ds_shell_reader;
        GRANT INSERT, UPDATE ON public.orders TO ds_sql_writer;
    """)
    return reader, writer


def checksum(db):
    return psql(db, """SELECT md5(concat_ws('|',
        (SELECT jsonb_agg(to_jsonb(o) ORDER BY id)::text FROM public.orders o),
        (SELECT count(*) FROM public.audit_log),
        (SELECT last_value || ':' || is_called FROM public.order_ids),
        (SELECT jsonb_agg(to_jsonb(p))::text FROM public.private_notes p),
        (SELECT string_agg(relname, ',' ORDER BY relname) FROM pg_class
           WHERE relnamespace = 'public'::regnamespace)))""")


def run(port):
    with tempfile.TemporaryDirectory(prefix="ds-mcp-sql-", dir="/private/tmp") as temp, ExitStack() as stack:
        root = Path(temp)
        subprocess.run(
            ["cargo", "build", "--offline", "--locked", "-p", "datastratum-mcp-bridge", "--bin", "datastratum-mcp"],
            cwd=ROOT, check=True,
        )
        db, owner = database(stack, root, port)
        version = psql(db, "SHOW server_version")
        reader, writer = seed(db)
        before = checksum(db)
        env = dict(
            __import__("os").environ,
            DS_MCP_ACCEPTANCE_ROOT=str(root),
            DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
            DS_TLS_FIXTURE_PORT=str(port),
            DS_PROFILE_READER_PASSWORD=reader,
            DS_PROFILE_WRITER_PASSWORD=writer,
            DS_PROFILE_OWNER_PASSWORD=owner,
        )
        subprocess.run(
            ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures",
             "mcp_sql_integration::external_client_sql_is_reviewed_and_natively_restricted",
             "--", "--ignored", "--exact", "--nocapture"],
            cwd=ROOT, env=env, check=True,
        )
        assert (root / "passed").exists()
        after = checksum(db)
        assert after == before, "the fixture data changed"
        idle = psql(db, "SELECT count(*) FROM pg_stat_activity WHERE usename = 'ds_shell_reader'")
        for file in (root / "state").rglob("*"):
            if file.is_file():
                contents = file.read_bytes()
                # Values, passwords and fragments of the submitted statements. Plain SQL
                # keywords also occur in the stores' own schema and are not markers.
                for marker in (SHARED, PRIVATE, reader, writer, owner, "9007199254740993", "pg_sleep",
                               "generate_series", "private_notes", "pg_authid", "public.orders"):
                    assert marker.encode() not in contents, f"{marker!r} persisted in {file.name}"
        print(f"PostgreSQL {version} on 127.0.0.1:{port}: checksum {before} unchanged; "
              f"{idle} reader session(s) left; no fixture value, SQL text or password in local state.")
        print((root / "refusals.txt").read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=23030, help="loopback port inside the assigned block")
    run(parser.parse_args().port)
