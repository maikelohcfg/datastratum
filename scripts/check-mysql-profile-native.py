#!/usr/bin/env python3
"""Exercise both verified-TLS profiles and independently check distinct server connections."""

import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile
import time

from fixtures.mongo_browse import REPO
from fixtures.mysql_profile import IMAGES, start

# The current project fixtures exercise 8.4 and 11.4. These pinned images add
# the older release line supported for each family.
MATRIX = {
    **{engine: (engine, image) for engine, image in IMAGES.items()},
    "mysql-8.0": ("mysql", "mysql:8.0@sha256:7dcddc01f13bab2f15cde676d44d01f61fc9f99fe7785e86196dfc07d358ae2b"),
    "mariadb-10.11": ("mariadb", "mariadb:10.11@sha256:e5fe75b2b9de0eb9f6f9a4d9c97272fb3a7480e389ccd487a786bab2a12cc0d7"),
}


def test_binary():
    compiled = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "-p", "datastratum-mysql", "--test", "profile",
         "--no-run", "--message-format=json"], cwd=REPO, check=True, stdout=subprocess.PIPE
    )
    [binary] = [
        artifact["executable"] for raw in compiled.stdout.splitlines()
        if (artifact := json.loads(raw)).get("executable") and artifact["target"]["name"] == "profile"
    ]
    return binary


def check_tls_required(binary):
    with tempfile.TemporaryDirectory(prefix="datastratum-mysql-no-tls-", dir=REPO / "target") as tmp:
        with start(Path(tmp), "mariadb", tls=False) as fixture:
            if fixture._admin("SELECT @@have_ssl") != ["DISABLED"]:
                raise RuntimeError("Expected a server that cannot negotiate TLS")
            subprocess.run([binary, "--ignored", "--exact", "requires_tls_before_authentication"],
                           env=dict(os.environ, DS_MYSQL_PORT=str(fixture.port)), check=True, timeout=30)
            if fixture.reader_login_attempts() or fixture.observations() or fixture.sessions():
                raise RuntimeError("An account was sent to a server that could not negotiate TLS")
            print("Both configured families rejected a real TLS-unavailable endpoint before login.", flush=True)


def check(engine, image, binary):
    with tempfile.TemporaryDirectory(prefix=f"datastratum-{engine}-tls-", dir=REPO / "target") as tmp:
        root = Path(tmp)
        with start(root, engine, image=image) as fixture:
            environment = dict(os.environ, DS_MYSQL_FIXTURE_DIR=tmp, DS_MYSQL_FAMILY=engine,
                               DS_MYSQL_PORT=str(fixture.port), DS_MYSQL_VERSION=fixture.version,
                               DS_MYSQL_COMMENT=fixture.comment)
            with subprocess.Popen([binary, "--ignored", "--exact", "verified_profile_lifecycle"],
                                  env=environment) as process:
                try:
                    deadline = time.monotonic() + 90
                    while not (root / "connected").exists():
                        if process.poll() is not None:
                            raise RuntimeError("Native profile test ended before the liveness check")
                        if time.monotonic() > deadline:
                            raise TimeoutError("Native profile test did not reach its liveness check")
                        time.sleep(0.12)
                    observations = fixture.observations()
                    if len(observations) != 3 or len(set(observations)) != 3:
                        raise RuntimeError("Expected distinct Test, family mismatch and Connect sessions")
                    if fixture.sessions() != [observations[-1]]:
                        raise RuntimeError("Only the explicitly connected native session should remain")
                    fixture.kill(observations[-1])
                    (root / "terminated").touch()
                    if process.wait(timeout=20) != 0:
                        raise RuntimeError("Native profile test failed")
                    if fixture.sessions() or fixture.observations() != observations:
                        raise RuntimeError("The departed session reconnected")
                finally:
                    if process.poll() is None:
                        process.kill()
            print(f"{engine} {fixture.version} — verified TLS, four trust rejections, native "
                  f"errors, independent server sessions, forced disconnect ({platform.system()} {platform.machine()})",
                  flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    cases = [*MATRIX, "no-tls"]
    parser.add_argument("engines", nargs="*", help="one or more of " + ", ".join(cases) + " (defaults to all)")
    chosen = parser.parse_args().engines or cases
    if any(engine not in cases for engine in chosen):
        parser.error("choose from " + ", ".join(cases))
    compiled = test_binary()
    for engine in chosen:
        if engine == "no-tls":
            check_tls_required(compiled)
        else:
            check(*MATRIX[engine], compiled)
