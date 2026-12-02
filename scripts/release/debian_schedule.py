#!/usr/bin/env python3
"""Run a real installed app-open PostgreSQL backup and check a missed trigger after exit."""

import argparse
import json
from pathlib import Path
import platform
import secrets
import subprocess
import sys
import tempfile
import uuid

from debian_workflow import ROOT, run_guest, sha

sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402

INSTALL = "/opt/datastratum-fixture/pg16"
SH = """
set -euo pipefail
dpkg -i /input/app.deb
install -m 0644 /input/ca.crt /usr/local/share/ca-certificates/datastratum-schedule-fixture.crt
update-ca-certificates >/dev/null
IFS= read -r PGPASSWORD
export PGPASSWORD GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
runuser -u smoketest -- bash -ec '
    DATASTRATUM_STATE_DIR=$(mktemp -d)
    XDG_RUNTIME_DIR=$(mktemp -d)
    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
    xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/schedule.py
'
"""


def main(package, tools, output):
    checksum = sha(package)
    if not all((tools / "bin" / b).is_file() for b in ("pg_dump", "pg_restore")):
        raise RuntimeError(
            "Supply the installed PostgreSQL 16 x64 client utility tree with --utilities"
        )
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="ds-rc-schedule-") as raw:
        root = Path(raw)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_portable_reader LOGIN PASSWORD '{password}'")
            sql(
                db,
                """GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO ds_portable_reader;
                  CREATE TABLE public.schedule_items(id integer PRIMARY KEY, name text NOT NULL);
                  INSERT INTO public.schedule_items VALUES (1,'Alpha'),(2,'Beta');
                  CREATE TABLE public.orders(placed_at timestamptz NOT NULL, total numeric(10,2) NOT NULL);
                  INSERT INTO public.orders VALUES ('2026-01-01T00:00:00Z',20.01);
                  GRANT SELECT ON public.schedule_items, public.orders TO ds_portable_reader;""",
            )
            run_guest(
                network,
                root / "ca.crt",
                shared,
                password,
                [
                    (package, "/input/app.deb"),
                    (tools, INSTALL),
                    (
                        ROOT / "docs/design/workspace-schedules-v1/example",
                        "/input/example",
                    ),
                    (
                        Path(__file__).with_name("debian_schedule_guest.py"),
                        "/input/schedule.py",
                    ),
                ],
                SH,
                [f"DATASTRATUM_POSTGRES_BIN={INSTALL}/bin"],
            )
            receipt = json.loads((shared / "schedule.json").read_bytes())
            archive = shared / "verified.dump"
            if checksum != sha(package) or sha(archive) != receipt["archiveSha256"]:
                raise RuntimeError("The supplied package or observed archive changed")
            sql(db, "CREATE DATABASE schedule_restore_oracle TEMPLATE template0")
            with archive.open("rb") as src:
                subprocess.run(
                    [
                        "docker",
                        "exec",
                        "-i",
                        db,
                        "pg_restore",
                        "--single-transaction",
                        "--no-owner",
                        "--no-privileges",
                        "-U",
                        "postgres",
                        "-d",
                        "schedule_restore_oracle",
                    ],
                    stdin=src,
                    check=True,
                )
            restored = sql(
                db,
                "SELECT id,name FROM schedule_items ORDER BY id",
                "schedule_restore_oracle",
            )
            if restored != "1|Alpha\n2|Beta":
                raise RuntimeError(
                    "Fresh restore from the verified archive did not reproduce the seeded table"
                )
            receipt.update(
                restoreConfirmedRows=2,
                postgres=sql(db, "SHOW server_version"),
                host=platform.platform(),
                desktopGuest="Debian 12 amd64",
                package=package.name,
                packageSha256=checksum,
            )
            (output / "receipt.json").write_text(json.dumps(receipt, indent=2) + "\n")
            print(json.dumps(receipt, indent=2))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument(
        "--utilities", type=Path, default=ROOT / "target/backup-utilities/linux"
    )
    parser.add_argument("--output", type=Path)
    args = parser.parse_args()
    main(
        args.package.resolve(strict=True),
        args.utilities.resolve(strict=True),
        args.output
        or ROOT / "target/verification/schedule-release" / str(uuid.uuid4()),
    )
