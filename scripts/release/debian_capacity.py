#!/usr/bin/env python3
"""Measure one supplied DEB in a disposable Debian desktop with private TLS PostgreSQL."""

import argparse
import hashlib
import json
from pathlib import Path
import platform
import secrets
import subprocess
import sys
import tempfile
import time
import uuid

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts"))
from postgres_desktop_fixture import database_fixture  # noqa: E402
from postgres_snapshot_acceptance import sql  # noqa: E402


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def main(package, output, baseline, completion):
    checksum = digest(package)
    # An exclusive result directory prevents a failed candidate from replacing prior evidence.
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="ds-capacity-") as temp:
        root = Path(temp)
        shared = root / "shared"
        shared.mkdir(mode=0o777)
        shared.chmod(0o777)
        with database_fixture(root, True) as (db, network):
            password = secrets.token_hex(32)
            sql(db, f"CREATE ROLE ds_benchmark_reader LOGIN PASSWORD '{password}'")
            sql(
                db,
                "CREATE TABLE public.capacity_fixture(ds_capacity_column bigint PRIMARY KEY); GRANT SELECT ON public.capacity_fixture TO ds_benchmark_reader",
            )
            cmd = [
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
                "--shm-size=1g",
            ]
            for path, dest in (
                (package, "/input/app.deb"),
                (root / "ca.crt", "/input/ca.crt"),
                (
                    ROOT / "scripts/release/debian_capacity_guest.py",
                    "/input/capacity.py",
                ),
                (
                    ROOT / "infrastructure/linux-smoke/profile-ui.py",
                    "/input/profile-ui.py",
                ),
                (
                    ROOT / "infrastructure/linux-smoke/scale_memory.py",
                    "/input/scale_memory.py",
                ),
            ):
                cmd += ["--mount", f"type=bind,src={path},dst={dest},readonly"]
            cmd += [
                "--mount",
                f"type=bind,src={shared},dst=/shared",
                "datastratum-linux-smoke-env:1.96.1-amd64",
                "timeout",
                "900",
                "bash",
                "-ec",
                """
                dpkg -i /input/app.deb
                IFS= read -r PGPASSWORD
                export PGPASSWORD GTK_MODULES=atk-bridge
                unset NO_AT_BRIDGE
                runuser -u smoketest -- bash -ec '
                    DATASTRATUM_STATE_DIR=$(mktemp -d)
                    XDG_RUNTIME_DIR=$(mktemp -d)
                    export DATASTRATUM_STATE_DIR XDG_RUNTIME_DIR
                    xvfb-run -a dbus-run-session -- /usr/bin/python3 /input/capacity.py "$@"
                ' _ "$@"
            """,
            ]
            cmd.append("_")
            if baseline:
                cmd.append("--measure-earlier-build")
            if completion:
                cmd.append("--metadata-completion")
            with subprocess.Popen(cmd, stdin=subprocess.PIPE) as child:
                child.stdin.write((password + "\n").encode())
                child.stdin.close()
                try:
                    while child.poll() is None:
                        for request in shared.glob("*.request"):
                            result = request.with_suffix(".count")
                            if result.exists():
                                continue
                            query = "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_benchmark_reader'"
                            count = sql(db, query)
                            expected = {
                                "released": "20",
                                "recovered": "21",
                                "exit": "0",
                            }.get(request.stem)
                            if expected is not None and count != expected:
                                continue
                            tmp = result.with_suffix(".new")
                            tmp.write_text(count)
                            tmp.replace(result)
                        time.sleep(0.1)
                finally:
                    if child.poll() is None:
                        child.terminate()
                    child.wait(timeout=15)
                    if (shared / "metrics.json").is_file():
                        data = json.loads((shared / "metrics.json").read_text())
                        data.update(
                            host=platform.platform(),
                            package=package.name,
                            packageSha256=checksum,
                            packageBytes=package.stat().st_size,
                            postgres=sql(db, "SHOW server_version"),
                            fixtureReturnCode=child.returncode,
                        )
                        (output / "metrics.json").write_text(
                            json.dumps(data, indent=2) + "\n"
                        )
            if child.returncode or checksum != digest(package):
                raise SystemExit(
                    "The capacity fixture failed or the package bytes changed"
                )
            print((output / "metrics.json").read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--measure-earlier-build",
        action="store_true",
        help="Record earlier milestone capacity even when fewer than 51 documents fit",
    )
    parser.add_argument(
        "--metadata-completion",
        action="store_true",
        help="Check live PostgreSQL alias-column suggestions in a candidate containing scoped completion",
    )
    args = parser.parse_args()
    main(
        args.package.resolve(strict=True),
        args.output
        or ROOT / "target" / "verification" / "capacity" / str(uuid.uuid4()),
        args.measure_earlier_build,
        args.metadata_completion,
    )
