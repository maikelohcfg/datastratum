"""Check the catalog at the Tauri IPC boundary with an independently observed, delayed TLS reply."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from fixtures.mysql_catalog import reads, remove_gone, seed
from fixtures.mysql_profile import start
from fixtures.tls_relay import relay

TEST = "mysql_catalog_ipc_tests::catalog_pages_and_late_results_are_bound_to_a_saved_session"


def wait(child, marker):
    deadline = time.monotonic() + 25
    while not marker.exists():
        if child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError(f"Desktop test stopped before {marker.name}")
        time.sleep(.03)


def exercise(binary, f, gate):
    root = f.root
    (root / "port").write_text(str(gate.server_address[1]))
    (root / "family").write_text(f.engine)
    with subprocess.Popen([binary, TEST, "--ignored", "--exact"], env={
            **os.environ, "DS_CATALOG_PROOF": str(root)}) as child:
        try:
            wait(child, root / "opened")
            first, = f.sessions()
            assert not reads(f)
            (root / "opened.ok").touch()
            wait(child, root / "remove")
            assert reads(f) == [(first, action) for action in ("objects", "columns", "objects", "objects", "columns", "columns", "columns")]
            remove_gone(f)
            (root / "remove.ok").touch()
            wait(child, root / "kill")
            assert reads(f)[-1] == (first, "columns") and len(reads(f)) == 8
            f.kill(first)
            (root / "kill.ok").touch()
            wait(child, root / "race")
            second, = f.sessions()
            assert second != first
            gate.allow_replies.clear()
            (root / "race.ok").touch()
            assert gate.reply_held.wait(6), "Expected an encrypted reply on the new connection"
            (root / "reply_held").touch()
            wait(child, root / "release")
            gate.allow_replies.set()
            assert child.wait(timeout=15) == 0
            assert reads(f)[-1] == (second, "objects") and len(reads(f)) == 9 and not f.sessions()
        finally:
            gate.allow_replies.set()
            if child.poll() is None:
                child.terminate()
    print(f"{f.engine} {f.version}: exact catalog reads, page ownership, lost socket, and stale in-flight reply verified.")


if __name__ == "__main__":
    compiled = subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop",
                               "--no-run", "--message-format=json"], check=True, stdout=subprocess.PIPE)
    binary, = [row["executable"] for line in compiled.stdout.splitlines()
               if (row := json.loads(line)).get("executable") and row["target"]["name"] == "datastratum-desktop"]
    for engine in ("mysql", "mariadb"):
        with tempfile.TemporaryDirectory() as tmp, start(Path(tmp), engine) as fixture, relay(fixture.port) as gate:
            seed(fixture)
            exercise(binary, fixture, gate)
