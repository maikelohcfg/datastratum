"""Exercise the installed private fixture workflow in a disposable Debian desktop account."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

from postgres_desktop_fixture import ROOT, database_fixture
from private_fixture_acceptance import inspect_output, seed, source_hash


def run(package, screenshot):
    with tempfile.TemporaryDirectory(prefix="ds-fixture-gtk-") as temporary:
        root = Path(temporary)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)  # Only the temporary desktop account and this harness share the mount.
        with database_fixture(root, True) as (db, network):
            password = seed(db)
            before = source_hash(db)
            gtk = ROOT / "infrastructure/linux-smoke"
            command = ["docker", "run", "--rm", "--init", "-i", "--pull=never", "--platform", "linux/amd64",
                       "--network", network, "--shm-size=256m"]
            mounts = [(package, "/input/app.deb"), (root / "ca.crt", "/input/ca.crt")]
            for file in ["private-fixture-ui.py", "customer-transfer-ui.py", "postgres-snapshot-ui.py",
                         "mongo-profile-ui.py", "mongo-ui.py", "profile-ui.py"]:
                mounts.append((gtk / file, "/input/" + file))
            for source, target in mounts:
                command.extend(["--mount", f"type=bind,src={source},dst={target},readonly"])
            command += ["--mount", f"type=bind,src={shared},dst=/shared",
                        "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "480", "bash", "-ec", """
                dpkg -i /input/app.deb
                dpkg-query -W -f='${Package} ${Version} ${Status}\\n' data-stratum libwebkit2gtk-4.1-0
                IFS= read -r PGPASSWORD
                export PGPASSWORD GTK_MODULES=atk-bridge
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- python3 /input/private-fixture-ui.py /usr/bin/datastratum-desktop
                '
            """]
            subprocess.run(command, input=(password+"\n").encode(), check=True, timeout=540)
            assert source_hash(db) == before
            inspect_output(shared / "reviewed.sqlite")
            if screenshot:
                shutil.copyfile(shared / "fixture.png", screenshot)
        with package.open("rb") as stream:
            print("Installed package SHA-256", hashlib.file_digest(stream, "sha256").hexdigest())
        print("Verified SQLite integrity, mock values and all twelve child references against six parents. "
              "Both PostgreSQL tables retained their original contents.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot)
