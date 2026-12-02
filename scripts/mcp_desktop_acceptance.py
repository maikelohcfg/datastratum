"""Run the installed desktop and STDIO companion in an isolated Debian desktop account."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

from ai_context_acceptance import seed_ai, source_hash
from postgres_desktop_fixture import ROOT, database_fixture


def run(package, screenshot):
    with tempfile.TemporaryDirectory(prefix="ds-mcp-gtk-") as temp:
        root = Path(temp)
        shared = root / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            password = seed_ai(db)
            before = source_hash(db)
            args = [
                "docker",
                "run",
                "--rm",
                "--init",
                "-i",
                "--pull=never",
                "--platform",
                "linux/amd64",
                "--network",
                network,
                "--shm-size=256m",
            ]
            mounts = [(package, "/input/app.deb"), (root / "ca.crt", "/input/ca.crt")]
            for file in [
                "mcp-clients-ui.py",
                "customer-transfer-ui.py",
                "postgres-snapshot-ui.py",
                "mongo-profile-ui.py",
                "mongo-ui.py",
                "profile-ui.py",
            ]:
                mounts.append(
                    (ROOT / "infrastructure/linux-smoke" / file, "/input/" + file)
                )
            for source, dest in mounts:
                args.extend(["--mount", f"type=bind,src={source},dst={dest},readonly"])
            args.extend(
                [
                    "--mount",
                    f"type=bind,src={shared},dst=/shared",
                    "datastratum-linux-smoke-env:1.96.1-amd64",
                    "timeout",
                    "360",
                    "bash",
                    "-ec",
                    """
                dpkg -i /input/app.deb
                dpkg-query -W data-stratum libwebkit2gtk-4.1-0
                test -x /usr/bin/datastratum-mcp
                export SSL_CERT_FILE=/input/ca.crt GTK_MODULES=atk-bridge
                IFS= read -r PGPASSWORD
                export PGPASSWORD
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- python3 /input/mcp-clients-ui.py /usr/bin/datastratum-desktop
                '
            """,
                ]
            )
            subprocess.run(
                args, input=(password + "\n").encode(), check=True, timeout=420
            )
            assert before == source_hash(db)
            if screenshot:
                shutil.copyfile(shared / "grant.png", screenshot)
    with package.open("rb") as binary:
        print("Tested DEB SHA-256", hashlib.file_digest(binary, "sha256").hexdigest())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package.resolve(strict=True), args.screenshot)
