"""Install and operate a package in a fresh Debian desktop on the disposable database network."""

import hashlib
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
DESKTOP_IMAGE = "datastratum-linux-smoke-env:1.96.1-amd64"


def sha(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def run_guest(network, ca, shared, password, mounts, shell, environment=()):
    gtk = ROOT / "infrastructure/linux-smoke"
    cmd = [
        "docker",
        "run",
        "--rm",
        "--pull=never",
        "--init",
        "-i",
        "--platform",
        "linux/amd64",
        "--network",
        network,
        "--shm-size=512m",
    ]
    for assignment in environment:
        cmd += ["-e", assignment]
    for path, dest in [
        (ca, "/input/ca.crt"),
        *(
            (gtk / f, "/input/" + f)
            for f in [
                "profile-ui.py",
                "portable-workspace-ui.py",
                "postgres-snapshot-ui.py",
            ]
        ),
        *mounts,
    ]:
        cmd += ["--mount", f"type=bind,src={path.resolve()},dst={dest},readonly"]
    cmd += [
        "--mount",
        f"type=bind,src={shared},dst=/shared",
        DESKTOP_IMAGE,
        "timeout",
        "550",
        "bash",
        "-c",
        shell,
    ]
    subprocess.run(cmd, input=(password + "\n").encode(), check=True, timeout=600)
