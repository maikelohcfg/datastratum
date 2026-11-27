"""Observe native command handling against separate MySQL and MariaDB TLS fixtures."""
from pathlib import Path
import json
import os
import subprocess
import tempfile
import time

from fixtures.mysql_profile import start

TEST = "mysql_profile_tests::saved_family_has_one_owned_socket_and_never_routes_to_postgres"
CARGO = ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", TEST]


def wait_for(child, path):
    deadline = time.monotonic() + 50
    while not path.exists():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f"Native proof stopped before {path.name} ({child.poll()})")
        time.sleep(.1)


def exercise(binary, fixture):
    root = fixture.root
    (root / "port").write_text(str(fixture.port))
    (root / "family").write_text(fixture.engine)
    with subprocess.Popen([binary, TEST, "--ignored", "--exact"], env={
            **os.environ, "DATASTRATUM_MYSQL_PROOF": str(root)}) as child:
        try:
            wait_for(child, root / "saved")
            assert len(fixture.observations()) == 1 and not fixture.sessions()
            (root / "saved.ok").touch()
            wait_for(child, root / "kill")
            read = fixture.observations()
            assert len(read) == 3 and len(set(read)) == 3 and fixture.sessions() == [read[1]]
            fixture.kill(read[1])
            (root / "kill.ok").touch()
            assert child.wait(timeout=50) == 0
            assert len(set(fixture.observations())) == 5 and not fixture.sessions()
        finally:
            if child.poll() is None:
                child.terminate()
    print(f"{fixture.engine} {fixture.version}: Test, Save, family mismatch, socket loss and saved revision retirement verified.")


if __name__ == "__main__":
    build = subprocess.run([*CARGO, "--no-run", "--message-format=json"], check=True, capture_output=True, text=True)
    binary, = [entry["executable"] for line in build.stdout.splitlines()
               if (entry := json.loads(line)).get("executable") and entry["target"]["name"] == "datastratum-desktop"]
    for family in ("mysql", "mariadb"):
        with tempfile.TemporaryDirectory() as directory, start(Path(directory), family) as fixture:
            exercise(binary, fixture)
