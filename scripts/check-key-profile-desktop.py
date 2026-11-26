"""Check the normal saved-profile Tauri route against isolated key databases."""

import argparse
import os
import subprocess
import tempfile
import time
from pathlib import Path

from fixtures.key_browser import REPO, start


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--image")
    args = parser.parse_args()
    case = "key_ipc_tests::live_saved_profile_route"
    with tempfile.TemporaryDirectory(prefix="datastratum-saved-key-") as root:
        with start(Path(root), args.engine, image=args.image) as fixture:
            for role in ("reader", "noinfo"):
                assert fixture.admin("ACL", "SETUSER", "ds_" + role, "+select") == b"OK"
                bridge = Path(root, "control-" + role)
                bridge.mkdir(mode=0o700)
                cmd = ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", case, "--", "--exact", "--ignored"]
                with subprocess.Popen(cmd, cwd=REPO, text=True, stdout=subprocess.PIPE,
                                      env={**os.environ, **fixture.env(role), "DS_KEY_TEST_ENGINE": args.engine,
                                           "DS_PROFILE_TEST_CONTROL": str(bridge)}) as child:
                    for point, grant in (("deny-select", "-select"), ("grant-select", "+select")):
                        deadline = time.monotonic() + 300
                        while not (bridge / (point + ".request")).exists():
                            if child.poll() is not None or time.monotonic() > deadline:
                                child.kill()
                                raise RuntimeError(f"The saved-profile Tauri test did not reach {point}: {child.communicate()[0]}")
                            time.sleep(.05)
                        assert fixture.admin("ACL", "SETUSER", "ds_" + role, grant) == b"OK"
                        (bridge / (point + ".ok")).touch()
                    stdout, _ = child.communicate(timeout=60)
                if child.returncode or f"test {case} ... ok" not in stdout:
                    raise RuntimeError("The saved-profile Tauri test did not run")
                print(f"{args.engine} {fixture.version} {role}: saved profile DB 1, native receipts, explicit reconnect and revision invalidation passed.", flush=True)


if __name__ == "__main__":
    main()
