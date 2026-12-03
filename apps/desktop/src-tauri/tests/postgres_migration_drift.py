"""Apply the seeded PostgreSQL drift through the desktop migration commands.

Start fresh project fixtures first:

    python3 scripts/fixtures/manage.py up --profile core
    python3 scripts/fixtures/manage.py seed --size small

The desktop requires verified TLS. This script terminates TLS on two loopback
ports with a disposable CA and forwards plaintext to this checkout's own
development and staging fixtures. On request it withholds exactly one COMMIT
reply from the staging fixture, so the desktop observes a real lost
acknowledgement. Independent catalog reads run inside the fixture containers.
"""

import argparse
import asyncio
import importlib.util
import os
from pathlib import Path
import ssl
import struct
import subprocess
import sys
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[4]
SSL_REQUEST = (8, 80877103)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, ROOT / path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


manage = load("fixture_manage", "scripts/fixtures/manage.py")
tls = load("tls_fixture", "scripts/check-postgres-tls.py")


class Terminator:
    """Accept only TLS clients and forward the decrypted protocol to one loopback fixture."""

    def __init__(self, port, upstream, context, drop_commit=None):
        self.port, self.upstream, self.context, self.drop_commit = port, upstream, context, drop_commit

    async def handle(self, reader, writer):
        try:
            first = await reader.readexactly(8)
            if struct.unpack("!II", first) != SSL_REQUEST:
                return  # Plaintext startup is refused, as a verified-TLS server would.
            writer.write(b"S")
            await writer.drain()
            await writer.start_tls(self.context)
            up_reader, up_writer = await asyncio.open_connection("127.0.0.1", self.upstream)
        except (OSError, asyncio.IncompleteReadError, ssl.SSLError):
            writer.close()
            return

        async def requests():
            while data := await reader.read(65536):
                up_writer.write(data)
                await up_writer.drain()

        async def replies():
            while True:
                header = await up_reader.readexactly(5)
                body = await up_reader.readexactly(struct.unpack("!I", header[1:])[0] - 4)
                if header[:1] == b"C" and body == b"COMMIT\0" and self.drop_commit and self.drop_commit.exists():
                    # The flag holds how many COMMIT replies still pass before one is lost.
                    passing = self.drop_commit.read_text().strip()
                    if passing.isdigit() and int(passing) > 0:
                        self.drop_commit.write_text(str(int(passing) - 1))
                    else:
                        # The server committed. The client never receives the acknowledgement.
                        self.drop_commit.unlink()
                        return
                writer.write(header + body)
                await writer.drain()

        tasks = [asyncio.ensure_future(requests()), asyncio.ensure_future(replies())]
        try:
            await asyncio.wait(tasks, return_when=asyncio.FIRST_COMPLETED)
        finally:
            for task in tasks:
                task.cancel()
            for stream in (writer, up_writer):
                stream.close()


def serve(terminators, started):
    loop = asyncio.new_event_loop()

    async def main():
        for t in terminators:
            await asyncio.start_server(t.handle, "127.0.0.1", t.port)
        started.set()
        await asyncio.Event().wait()

    loop.run_until_complete(main())


def catalog(target):
    return manage.pg(target, """SELECT pg_get_constraintdef(oid) || ' validated=' || convalidated FROM pg_constraint
      WHERE conrelid='public.orders'::regclass AND conname='orders_status_check';
      SELECT pg_get_indexdef('public.orders_customer_lookup'::regclass);
      SELECT coalesce((SELECT format_type(atttypid, atttypmod) FROM pg_attribute WHERE attrelid='public.customers'::regclass
        AND attname='phone' AND NOT attisdropped), 'phone absent');
      SELECT count(*) || ' rows outside the reference statuses' FROM public.orders WHERE status NOT IN ('open','paid','shipped','refunded');
      SELECT version();""", capture=True).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dev-port", type=int, default=29048)
    parser.add_argument("--staging-port", type=int, default=29049)
    args = parser.parse_args()
    if not all(29000 <= p <= 29099 for p in (args.dev_port, args.staging_port)):
        sys.exit("Use loopback relay ports in 29000-29099.")
    settings = manage.settings()
    for target in manage.TARGETS:
        identity = manage.pg(target, "SELECT target || '|' || size FROM ds_fixture_control.identity;", capture=True).strip()
        if identity != f"{target}|small":
            sys.exit(f"Seed fresh fixtures first. {target} is {identity!r}.")
    print("Before, staging:\n" + catalog("staging"), flush=True)
    with tempfile.TemporaryDirectory(prefix="ds-pg-drift-") as temp:
        work = Path(temp).resolve()
        assets = work / "server"
        assets.mkdir()
        tls.certificates(work, assets)
        context = ssl.create_default_context(ssl.Purpose.CLIENT_AUTH)
        context.load_cert_chain(assets / "server.crt", assets / "server.key")
        flag = work / "drop-next-commit"
        started = threading.Event()
        relays = [
            Terminator(args.dev_port, int(settings["DS_DEV_PORT"]), context),
            Terminator(args.staging_port, int(settings["DS_STAGING_PORT"]), context, flag),
        ]
        threading.Thread(target=serve, args=(relays, started), daemon=True).start()
        if not started.wait(10):
            sys.exit("The TLS relays did not start.")
        owner = lambda prefix: (manage.STATE / f"{prefix}-owner").read_text().strip()
        subprocess.run(
            ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--bin", "datastratum-desktop",
             "seeded_drift_applies_and_recovers_through_desktop_commands", "--", "--ignored",
             "--nocapture", "--test-threads=1"],
            check=True, cwd=ROOT,
            env=dict(os.environ, DS_DRIFT_FIXTURE="project-fixtures", DS_DRIFT_CA=str(work / "ca.crt"),
                     DS_DRIFT_DROP_COMMIT=str(flag), DS_TLS_FIXTURE_PORT=str(args.staging_port),
                     DS_DRIFT_DEV_PORT=str(args.dev_port), DS_DRIFT_DEV_PASSWORD=owner("dev"),
                     DS_DRIFT_STAGING_PORT=str(args.staging_port), DS_DRIFT_STAGING_PASSWORD=owner("staging")),
        )
    after = catalog("staging")
    print("After, staging:\n" + after, flush=True)
    reference = catalog("development")
    # Both fixtures now hold the same definitions for the drifted objects.
    assert after.splitlines()[:3] == reference.splitlines()[:3], (after, reference)
    assert after.splitlines()[0].endswith("validated=true"), after
    print("Independent catalog reads match the development definitions on staging.", flush=True)


if __name__ == "__main__":
    main()
