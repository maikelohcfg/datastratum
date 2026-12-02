"""Exercise portable workspace trust, local mapping and unsent SQL in an installed Debian desktop."""

import argparse
import hashlib
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import time

from postgres_desktop_fixture import ROOT, database_fixture
from postgres_snapshot_acceptance import sql

EXAMPLE = ROOT / "docs/design/portable-workspace-v1/example/ecommerce-database"
GTK = ROOT / "infrastructure/linux-smoke"


def run(package, screenshot):
    with tempfile.TemporaryDirectory(prefix="ds-portable-gtk-") as temporary:
        root = Path(temporary)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)  # Private container, its unprivileged test account and this harness.
        with database_fixture(root, True) as (db, network):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_portable_reader LOGIN PASSWORD '{password}'")
            sql(db, """
                ALTER ROLE ds_portable_reader SET default_transaction_read_only=on;
                ALTER ROLE ds_portable_reader SET log_statement='all';
                CREATE TABLE public.orders(placed_at timestamptz NOT NULL, total numeric NOT NULL);
                INSERT INTO public.orders VALUES ('2026-01-01T00:00:00Z', 20.01);
                GRANT SELECT ON public.orders TO ds_portable_reader;
            """)
            version = sql(db, "SHOW server_version")
            cmd = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64",
                   "--network", network, "--shm-size=256m"]
            for source, target in [(package, "/input/app.deb"), (root / "ca.crt", "/input/ca.crt"),
                                   (EXAMPLE, "/input/example"), (GTK / "profile-ui.py", "/input/profile-ui.py"),
                                   (GTK / "postgres-snapshot-ui.py", "/input/postgres-snapshot-ui.py"),
                                   (GTK / "portable-workspace-ui.py", "/input/portable-workspace-ui.py")]:
                cmd += ["--mount", f"type=bind,src={source},dst={target},readonly"]
            cmd += ["--mount", f"type=bind,src={shared},dst=/shared",
                    "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "360", "bash", "-ec", """
                dpkg -i /input/app.deb
                dpkg-query -W -f='${Package} ${Version} ${Status}\\n' data-stratum libwebkit2gtk-4.1-0
                IFS= read -r PGPASSWORD
                export PGPASSWORD GTK_MODULES=atk-bridge
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- python3 /input/portable-workspace-ui.py /usr/bin/datastratum-desktop
                '
            """]
            with subprocess.Popen(cmd, stdin=subprocess.PIPE) as desktop:
                desktop.stdin.write((password + "\n").encode())
                desktop.stdin.close()
                deadline = time.monotonic() + 390
                try:
                    for stage, expected in [("before-connect", False), ("unsent-draft", True)]:
                        while not (shared / (stage + ".request")).exists():
                            if desktop.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError(f"Installed desktop did not reach {stage}, exit={desktop.returncode}")
                            time.sleep(.1)
                        connected = sql(db, "SELECT EXISTS(SELECT 1 FROM pg_stat_activity WHERE usename='ds_portable_reader')")
                        if (connected == "t") != expected:
                            raise RuntimeError(f"Unexpected database connection state at {stage}")
                        (shared / (stage + ".observed")).touch()
                    if desktop.wait(timeout=max(1, deadline - time.monotonic())):
                        raise RuntimeError("Installed workspace acceptance failed")
                finally:
                    if desktop.poll() is None:
                        desktop.terminate()
            log = subprocess.run(["docker", "logs", db], check=True, stdout=subprocess.PIPE,
                                 stderr=subprocess.STDOUT, text=True).stdout
            if "execute " not in log and "statement: " not in log:
                raise RuntimeError("The disposable database did not record reader statements")
            if "date_trunc('month', placed_at)" in log or "sum(total) AS revenue" in log:
                raise RuntimeError("The saved workspace SQL reached PostgreSQL")
            assert sql(db, "SELECT count(*),sum(total) FROM public.orders") == "1|20.01"
            if screenshot:
                shutil.copyfile(shared / "workspace.png", screenshot)
            with package.open("rb") as stream:
                print("Installed package SHA-256", hashlib.file_digest(stream, "sha256").hexdigest())
            print(f"PostgreSQL {version}: zero reader connections after mapping, live reader after explicit Connect, "
                  "and no execution of the saved query in the database log.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot)
