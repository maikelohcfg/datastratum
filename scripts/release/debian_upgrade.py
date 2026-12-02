#!/usr/bin/env python3
"""Install a prior DEB, save private state, replace the package and verify a real reconnection."""

import argparse
import json
from pathlib import Path
import platform
import secrets
import sys
import tempfile
import uuid

from debian_workflow import ROOT, run_guest, sha

sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402

SH = """
set -euo pipefail
dpkg -i /input/original.deb
sha256sum /usr/bin/datastratum-desktop | cut -d ' ' -f1 > /shared/original-exe
IFS= read -r PGPASSWORD
export PGPASSWORD GTK_MODULES=atk-bridge
unset NO_AT_BRIDGE
runuser -u smoketest -- bash -ec '
    DATASTRATUM_STATE_DIR=$(mktemp -d)
    XDG_RUNTIME_DIR=$(mktemp -d)
    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
    xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/upgrade.py
' &
ui_process=$!
while ! test -f /shared/replace.request; do
    kill -0 "$ui_process" || { wait "$ui_process"; exit 1; }
    sleep .1
done
dpkg -i /input/candidate.deb
sha256sum /usr/bin/datastratum-desktop | cut -d ' ' -f1 > /shared/candidate-exe
touch /shared/replace.done
wait "$ui_process"
"""


def main(original, candidate, output, rehearse):
    old, new = sha(original), sha(candidate)
    if old == new and not rehearse:
        raise ValueError(
            "Select two distinct builds; --rehearse-reinstall only tests the fixture"
        )
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="ds-rc-upgrade-") as tmp:
        root = Path(tmp)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_portable_reader LOGIN PASSWORD '{password}'")
            sql(
                db,
                """ALTER ROLE ds_portable_reader SET log_statement='all';
                    CREATE TABLE public.orders(placed_at timestamptz NOT NULL,total numeric NOT NULL);
                    INSERT INTO public.orders VALUES ('2026-01-01T00:00:00Z',20.01);
                    GRANT SELECT ON public.orders TO ds_portable_reader;""",
            )
            run_guest(
                network,
                root / "ca.crt",
                shared,
                password,
                [
                    (original, "/input/original.deb"),
                    (candidate, "/input/candidate.deb"),
                    (
                        ROOT
                        / "docs/design/portable-workspace-v1/example/ecommerce-database",
                        "/input/example",
                    ),
                    (
                        Path(__file__).with_name("debian_upgrade_guest.py"),
                        "/input/upgrade.py",
                    ),
                ],
                SH,
            )
            data = json.loads((shared / "upgrade.json").read_bytes())
            prev = (shared / "original-exe").read_text().strip()
            cur = (shared / "candidate-exe").read_text().strip()
            if (
                sha(original) != old
                or sha(candidate) != new
                or (not rehearse and prev == cur)
            ):
                raise RuntimeError(
                    "The package inputs changed or did not replace the native binary"
                )
            data.update(
                originalPackageSha256=old,
                candidatePackageSha256=new,
                originalBinarySha256=prev,
                candidateBinarySha256=cur,
                reinstallRehearsal=old == new,
                postgres=sql(db, "SHOW server_version"),
                desktopGuest="Debian 12 amd64",
                host=platform.platform(),
            )
            (output / "receipt.json").write_text(json.dumps(data, indent=2) + "\n")
            print(json.dumps(data, indent=2))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("original", type=Path)
    p.add_argument("candidate", type=Path)
    p.add_argument("--rehearse-reinstall", action="store_true")
    p.add_argument("--output", type=Path)
    a = p.parse_args()
    main(
        a.original.resolve(strict=True),
        a.candidate.resolve(strict=True),
        a.output or ROOT / "target/verification/upgrade" / str(uuid.uuid4()),
        a.rehearse_reinstall,
    )
