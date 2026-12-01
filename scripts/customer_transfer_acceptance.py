"""Transfer the project customer fixture through an installed Debian desktop package."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from fixtures.customer_transfer import ROOT, start


def resolve_duplicate(fixture, shared, proc):
    deadline = time.monotonic() + 300
    while not (shared / "conflict-seen").exists():
        if proc.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(
                "The installed transfer did not reach the reviewed conflict"
            )
        time.sleep(0.2)
    prefix = "USE datastratum_fixture; "
    assert (
        fixture.target(
            prefix + "SELECT COUNT(*) FROM customers WHERE id BETWEEN 1 AND 40000"
        )
        == "40000"
    )
    assert (
        fixture.target(
            prefix + "SELECT COUNT(*) FROM customers WHERE id BETWEEN 40001 AND 41000"
        )
        == "1"
    )
    assert (
        fixture.target(prefix + "SELECT name FROM customers WHERE id=40500")
        == "Fixture conflict"
    )
    print(
        "Chunk 41 rolled back. All 40,000 earlier rows and the original conflicting row remain.",
        flush=True,
    )
    fixture.target(
        prefix + "DELETE FROM customers WHERE id=40500 AND name='Fixture conflict'"
    )
    (shared / "conflict-cleared").touch()


def desktop_command(package, fixture, temp, shared, *, recovery=False):
    gtk = ROOT / "infrastructure/linux-smoke"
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
    if recovery:
        mounts.extend(
            [
                (gtk / "customer-transfer-ui.py", "/input/transfer-base-ui.py"),
                (
                    gtk / "customer-transfer-recovery-ui.py",
                    "/input/customer-transfer-ui.py",
                ),
            ]
        )
    else:
        mounts.append(
            (gtk / "customer-transfer-ui.py", "/input/customer-transfer-ui.py")
        )
    for name in [
        "customer-transfer-deb.sh",
        "profile-ui.py",
        "postgres-snapshot-ui.py",
        "mongo-profile-ui.py",
        "mongo-ui.py",
    ]:
        mounts.append((gtk / name, "/input/" + name))
    for path, target in mounts:
        command.extend(["--mount", f"type=bind,src={path},dst={target},readonly"])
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
    return command


def run(package, screenshot, profiles_only, duplicate):
    if not package.is_file() or package.suffix != ".deb":
        raise ValueError("Supply the path to the DataStratum Debian package")
    with tempfile.TemporaryDirectory(prefix="ds-customer-transfer-") as directory:
        temp = Path(directory)
        shared = temp / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with start(temp, linux=True) as fixture:
            command = desktop_command(package, fixture, temp, shared)
            if profiles_only:
                command.append("--profiles-only")
            if duplicate:
                fixture.target(
                    "USE datastratum_fixture; INSERT INTO customers VALUES "
                    "(40500,'Fixture conflict','fixture-conflict@example.invalid',0,'2020-01-01',NULL,NULL)"
                )
                command.append("--duplicate")
            with subprocess.Popen(command, stdin=subprocess.PIPE) as proc:
                proc.stdin.write((fixture.password + "\n").encode())
                proc.stdin.close()
                if duplicate:
                    resolve_duplicate(fixture, shared, proc)
                if proc.wait(timeout=540):
                    raise RuntimeError("The installed transfer walkthrough failed")
            if not profiles_only:
                fixture.reconcile(temp, 100_000)
                if screenshot:
                    shutil.copyfile(
                        shared / ("conflict.png" if duplicate else "transfer.png"),
                        screenshot,
                    )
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
    parser.add_argument(
        "--duplicate",
        action="store_true",
        help="Verify chunk 41 rolls back before explicitly retrying",
    )
    args = parser.parse_args()
    if args.duplicate and args.profiles_only:
        parser.error("Choose one fixture scenario")
    run(args.package, args.screenshot, args.profiles_only, args.duplicate)
