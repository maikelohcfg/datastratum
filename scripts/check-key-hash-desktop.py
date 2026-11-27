"""Exercise saved-profile Tauri hash commands, session ownership and explicit recovery."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from fixtures.key_browser import REPO, start
from fixtures.key_hash_gui import KEY, observe_wire, provision


def run(engine, image, role):
    case = "key_hash_ipc_tests::live_pinned_hash_ownership_and_recovery"
    with tempfile.TemporaryDirectory(prefix="datastratum-hash-ipc-") as directory:
        with start(Path(directory), engine, image=image) as fixture:
            provision(fixture, role)
            # A same-named hash on database 0 exposes an incorrect SELECT immediately.
            assert fixture.admin("HSET", KEY, b"sku:\x00\xff", "wrong DB") == 1
            with observe_wire(fixture) as snapshot:
                result = subprocess.run(
                    [
                        "cargo",
                        "test",
                        "--locked",
                        "--offline",
                        "-p",
                        "datastratum-desktop",
                        case,
                        "--",
                        "--exact",
                        "--ignored",
                    ],
                    cwd=REPO,
                    env={
                        **os.environ,
                        **fixture.env(role),
                        "DS_KEY_TEST_ENGINE": engine,
                    },
                    text=True,
                    stdout=subprocess.PIPE,
                    check=True,
                )
                if f"test {case} ... ok" not in result.stdout:
                    raise RuntimeError("Expected hash command case did not execute")
                events = snapshot()
                assert all(db == 1 and arg is not None for db, _, arg in events), events
                assert [kind for _, kind, _ in events] == (
                    ["scan", "read", "read", "read", "read", "scan", "scan", "read"]
                    if role == "reader"
                    else ["scan", "read", "read", "read", "scan", "read"]
                ), events
            print(
                f"{engine} {fixture.version} ({role}): correct DB, guarded source and page handles, replay and new session passed.",
                flush=True,
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--image")
    args = parser.parse_args()
    for role in ("reader", "noinfo"):
        run(args.engine, args.image, role)
