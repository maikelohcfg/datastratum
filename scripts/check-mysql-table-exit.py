"""Check that quitting stops a MySQL or MariaDB Data tab read on the server.

The desktop test opens a Data tab whose first read waits for a named lock this script
holds, runs the app's exit and ends its process as the app does at quit. This script
then looks at the server: the read's statement must have left it by the time the
process has ended, not only when the server notices the closed connection.
"""

import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from fixtures.mysql_profile import DATABASE, start
from fixtures.mysql_table import WRITER, seed
from fixtures.tls_relay import relay

_spec = importlib.util.spec_from_file_location(
    "check_mysql_table_desktop", Path(__file__).with_name("check-mysql-table-desktop.py")
)
_desktop = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(_desktop)
Holder, wait_for = _desktop.Holder, _desktop.wait_for

TEST = "mysql_table_exit_tests::quitting_stops_a_data_tab_read"
GATE = "ds_table_exit"
TABLE = DATABASE + ".fixture_type_samples"


def exercise(fixture, binary, search, forwarding):
    seed(fixture)
    root = fixture.root
    (root / "port").write_text(str(forwarding.server_address[1]))
    (root / "family").write_text(fixture.engine)
    writer = f"BINARY USER=0x{WRITER.encode().hex()}"
    fixture._admin(
        f"CREATE VIEW {DATABASE}.fixture_gated AS SELECT id FROM {TABLE} "
        f"WHERE GET_LOCK('{GATE}', 3600) = 1 AND RELEASE_LOCK('{GATE}') = 1"
    )

    def gated():
        return [int(row) for row in fixture._admin(
            f"SELECT ID FROM information_schema.PROCESSLIST WHERE {writer} "
            "AND INFO LIKE '%fixture_gated%'"
        )]

    named = None
    with subprocess.Popen(
        [binary, TEST, "--ignored", "--exact", "--nocapture"],
        env={
            **os.environ,
            "DS_MYSQL_TABLE_IPC": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search,
            "LD_LIBRARY_PATH": search,
        },
    ) as child:
        try:
            wait_for(child, (root / "exit_hold").is_file, "exit_hold")
            named = Holder(fixture, f"SELECT GET_LOCK('{GATE}', 0)")
            (root / "exit_hold.ok").touch()
            wait_for(child, (root / "exit_waiting").is_file, "exit_waiting")
            deadline = time.monotonic() + 20
            while len(gated()) != 1:
                if time.monotonic() > deadline:
                    raise RuntimeError("The read did not reach the lock")
                time.sleep(0.05)
            [waiting] = gated()
            (root / "exit_waiting.ok").touch()
            assert child.wait(timeout=30) == 0
            ended = time.monotonic()
            [server_end] = fixture._admin("SELECT NOW(6)")
            exited = (root / "exited").read_text()
            # The statement as the server sees it just after the process ended, then for
            # up to 10 s more.
            at_end = gated()
            left = 0.0 if not at_end else None
            while left is None and time.monotonic() < ended + 10:
                time.sleep(0.05)
                if waiting not in gated():
                    left = time.monotonic() - ended
            # The stop DataStratum sent, if any, and whether it reached the server first.
            kills = fixture._admin(
                "SELECT CONCAT(event_time, ' ', argument) FROM mysql.general_log "
                f"WHERE argument LIKE 'KILL QUERY {waiting}%' ORDER BY event_time"
            )
        finally:
            if named and named.child.poll() is None:
                named.end()
            if child.poll() is None:
                child.terminate()
    if left == 0.0:
        outcome = "had left the server when the process ended"
    elif left is not None:
        outcome = f"was still running when the process ended, and left {left:.2f} s later"
    else:
        outcome = "was still running on the server 10 s after the process ended"
    sent = (
        f"the server logged {'; '.join(kills)}; the process ended at {server_end} server time"
        if kills else f"the server logged no KILL QUERY {waiting}"
    )
    print(
        f"{fixture.engine} {fixture.version}: exiting() returned after {exited}; "
        f"the read waiting on the lock (thread {waiting}) {outcome}; {sent}.",
        flush=True,
    )
    return left == 0.0


if __name__ == "__main__":
    build = subprocess.run(
        ["cargo", "test", "-p", "datastratum-desktop", "--offline", "--locked", "--no-run",
         "--message-format=json"],
        stdout=subprocess.PIPE,
        check=True,
    )
    messages = [json.loads(line) for line in build.stdout.splitlines()]
    [binary] = [
        item["executable"]
        for item in messages
        if item.get("executable") and item["target"]["name"] == "datastratum-desktop"
    ]
    search = os.pathsep.join(
        path.split("=", 1)[-1]
        for item in messages
        if item.get("reason") == "build-script-executed"
        for path in item.get("linked_paths", [])
    )
    stopped = []
    for engine in ("mysql", "mariadb"):
        with (
            tempfile.TemporaryDirectory() as tmp,
            start(Path(tmp), engine) as fixture,
            relay(fixture.port) as sock,
        ):
            stopped.append(exercise(fixture, binary, search, sock))
    sys.exit(0 if all(stopped) else 1)
