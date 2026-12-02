"""Disposable TLS PostgreSQL server for packaged desktop acceptance checks."""

from contextlib import ExitStack, contextmanager
import importlib.util
from pathlib import Path
import secrets
import subprocess
import uuid

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "tls_fixture", ROOT / "scripts/check-postgres-tls.py"
)
tls = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tls)


@contextmanager
def database_fixture(work, linux, *, image=None):
    with ExitStack() as stack:
        assets = work / "server"
        assets.mkdir()
        tls.certificates(work, assets)
        (assets / "password").write_text(secrets.token_urlsafe(32))
        (assets / "password").chmod(0o600)
        (assets / "pg_hba.conf").write_text(
            "local all all trust\nhostssl all all all scram-sha-256\n"
        )
        network = tls.output(
            "docker",
            "network",
            "create",
            "--internal",
            "--label",
            "org.datastratum.test=postgres-desktop",
            "ds-pg-desktop-" + uuid.uuid4().hex,
        )
        stack.callback(
            tls.run, "docker", "network", "rm", network, stdout=subprocess.DEVNULL
        )
        sql_image = image or tls.pinned_image("core", "postgres-dev", "postgres")
        name, _, digest = sql_image.partition("@sha256:")
        if name.split(":")[0] != "postgres" or len(digest) != 64 or any(c not in "0123456789abcdef" for c in digest):
            raise ValueError("A fixture requires an official, digest-pinned PostgreSQL image.")
        startup = """set -eu
install -d -m 0700 -o postgres -g postgres /run/ds
install -m 0600 -o postgres -g postgres /fixture/password /run/ds/password
install -m 0600 -o postgres -g postgres /fixture/server.key /run/ds/server.key
install -m 0644 -o postgres -g postgres /fixture/server.crt /run/ds/server.crt
exec docker-entrypoint.sh postgres -c ssl=on -c ssl_key_file=/run/ds/server.key -c ssl_cert_file=/run/ds/server.crt -c hba_file=/fixture/pg_hba.conf"""
        # macOS reaches a loopback-published port. The Debian client uses an isolated Docker network.
        netopts = (
            ["--network", network, "--network-alias", tls.DATABASE_HOST]
            if linux
            else ["-p", "127.0.0.1::5432"]
        )
        db = stack.enter_context(
            tls.container(
                *netopts,
                "--mount",
                f"type=bind,src={assets},dst=/fixture,readonly",
                "-e",
                "POSTGRES_PASSWORD_FILE=/run/ds/password",
                "--entrypoint",
                "sh",
                sql_image,
                "-c",
                startup,
            )
        )
        tls.wait_container(db, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")
        yield db, network
