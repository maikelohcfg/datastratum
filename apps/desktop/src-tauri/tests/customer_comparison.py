"""Exercise saved profiles and Tauri comparison commands against two disposable TLS engines."""

import importlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[4]
sys.path.insert(0, str(ROOT / "scripts"))
start = importlib.import_module("fixtures.customer_transfer").start
seed_comparison = importlib.import_module(
    "fixtures.customer_comparison"
).seed_comparison
tls = importlib.import_module("postgres_desktop_fixture").tls


def main():
    with tempfile.TemporaryDirectory(prefix="ds-comparison-ipc-") as directory:
        root = Path(directory)
        with start(root, linux=False) as fixture:
            seed_comparison(fixture)
            env = dict(
                os.environ,
                DS_COMPARE_TEST_DIR=str(root),
                DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                DS_TLS_FIXTURE_PORT=str(tls.published_port(fixture.pg, 5432)),
                DS_MYSQL_FIXTURE_PORT=str(tls.published_port(fixture.mysql, 3306)),
                DS_TRANSFER_FIXTURE_PASSWORD=fixture.password,
            )
            args = [
                "cargo",
                "test",
                "--locked",
                "--offline",
                "-p",
                "datastratum-desktop",
                "--features",
                "fixtures",
                "saved_customer_comparison_pins_both_reads",
                "--",
                "--ignored",
                "--nocapture",
            ]
            with subprocess.Popen(args, cwd=ROOT, env=env) as proc:
                try:
                    deadline = time.monotonic() + 550
                    for stage in ("mutate", "kill"):
                        while not (root / (stage + "-pinned")).exists():
                            if proc.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError(
                                    "The comparison did not pin its "
                                    + stage
                                    + " snapshots."
                                )
                            time.sleep(0.05)
                        if stage == "mutate":
                            fixture.target(
                                "UPDATE datastratum_fixture.customers SET notes='Later observation' WHERE id=1"
                            )
                        else:
                            pid = fixture.target(
                                "SELECT ID FROM information_schema.processlist WHERE USER='ds_compare' AND DB='datastratum_fixture'"
                            )
                            assert pid.isdigit(), (
                                "Expected one dedicated comparison reader"
                            )
                            fixture.target("KILL CONNECTION " + pid)
                        (root / (stage + "-release")).touch()
                    if proc.wait(timeout=150):
                        raise RuntimeError("The desktop comparison fixture failed")
                finally:
                    if proc.poll() is None:
                        proc.terminate()
            assert fixture.source("SELECT count(*) FROM public.customers") == "100000"
            assert (
                fixture.target("SELECT count(*) FROM datastratum_fixture.customers")
                == "100000"
            )
            print(
                "Verified 100,000 rows per side with SELECT-only TLS profiles, independent snapshot membership, full classified counts, denied and interrupted reads, cancellation and stale tab rejection."
            )


if __name__ == "__main__":
    main()
