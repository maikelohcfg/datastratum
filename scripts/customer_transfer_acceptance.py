"""Transfer the project customer fixture through an installed Debian desktop package."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile

from fixtures.customer_transfer import ROOT, start


def run(package, screenshot, profiles_only):
    if not package.is_file() or package.suffix != ".deb":
        raise ValueError("Supply the path to the DataStratum Debian package")
    gtk = ROOT / "infrastructure/linux-smoke"
    with tempfile.TemporaryDirectory(prefix="ds-customer-transfer-") as directory:
        temp = Path(directory)
        shared = temp / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with start(temp, linux=True) as fixture:
            command = [
                "docker",
                "run",
                "--rm",
                "--init",
                "-i",
                "--pull=never",
                "--platform",
                "linux/amd64",
                "--network",
                fixture.network,
                "--shm-size=256m",
            ]
            mounts = [
                (package.resolve(), "/input/app.deb"),
                (temp / "ca.crt", "/input/ca.crt"),
            ]
            for name in [
                "customer-transfer-deb.sh",
                "customer-transfer-ui.py",
                "profile-ui.py",
                "postgres-snapshot-ui.py",
                "mongo-profile-ui.py",
                "mongo-ui.py",
            ]:
                mounts.append((gtk / name, "/input/" + name))
            for path, target in mounts:
                command.extend(
                    ["--mount", f"type=bind,src={path},dst={target},readonly"]
                )
            command.extend(
                [
                    "--mount",
                    f"type=bind,src={shared},dst=/shared",
                    "datastratum-linux-smoke-env:1.96.1-amd64",
                    "timeout",
                    "480",
                    "bash",
                    "/input/customer-transfer-deb.sh",
                ]
            )
            if profiles_only:
                command.append("--profiles-only")
            subprocess.run(
                command,
                input=(fixture.password + "\n").encode(),
                check=True,
                timeout=540,
            )
            if not profiles_only:
                fixture.reconcile(temp, 100_000)
                if screenshot:
                    shutil.copyfile(shared / "transfer.png", screenshot)
        with package.open("rb") as artifact:
            print(
                "Installed package SHA-256 "
                + hashlib.file_digest(artifact, "sha256").hexdigest()
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument(
        "--profiles-only",
        action="store_true",
        help="Check native profile setup and the entry table",
    )
    args = parser.parse_args()
    run(args.package, args.screenshot, args.profiles_only)
