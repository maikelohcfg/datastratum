"""Exercise Tauri key browser commands and session receipts on a disposable verified TLS fixture."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from fixtures.key_browser import REPO, start


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--image", help="Digest-pinned image for the selected engine")
    options = parser.parse_args()
    engine = options.engine
    case = "key_ipc_tests::live_page_ownership_and_reconnect"
    with tempfile.TemporaryDirectory(prefix="datastratum-key-ipc-") as directory:
        with start(Path(directory), engine, image=options.image) as fixture:
            with fixture.admin_session() as call:
                for i in range(180):
                    call("SET", f"page:{i}", "local")
            result = subprocess.run(
                ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", case,
                 "--", "--exact", "--ignored"], cwd=REPO, text=True, stdout=subprocess.PIPE,
                env={**os.environ, **fixture.env(), "DS_KEY_TEST_ENGINE": engine}, check=True)
            if f"test {case} ... ok" not in result.stdout:
                raise RuntimeError("The desktop IPC test did not execute")
            print(f"{engine} {fixture.version}: Tauri ACL, binary keys, batch replay, journal recovery and fresh session passed.")


if __name__ == "__main__":
    main()
