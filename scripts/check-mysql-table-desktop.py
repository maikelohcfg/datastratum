"""Check the native Table Data commands against independent server state and a lost COMMIT reply."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from fixtures.mysql_profile import DATABASE, start
from fixtures.mysql_table import WRITER, seed
from fixtures.tls_relay import relay

TEST = "mysql_table_ipc_tests::guarded_apply_and_fresh_observation_through_the_saved_profile"
TABLE = DATABASE + ".fixture_type_samples"
ORIGINAL = "12345678901234567890.123456789012345678"
PROPOSED = "12345678901234567890.123456789012345679"
CHANGED = "12345678901234567890.123456789012345680"


def wait_for(child, predicate, name):
    until = time.monotonic() + 45
    while not predicate():
        if child.poll() is not None or time.monotonic() > until:
            raise RuntimeError("Did not reach " + name)
        time.sleep(0.02)


def exercise(fixture, binary, libraries, forwarding):
    seed(fixture)
    root = fixture.root
    (root / "port").write_text(str(forwarding.server_address[1]))
    (root / "family").write_text(fixture.engine)
    actor = f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}'"

    def count(condition):
        [number] = fixture._admin(
            "SELECT COUNT(*) FROM mysql.general_log WHERE "
            + actor
            + " AND "
            + condition
        )
        return int(number)

    def updates():
        return count(
            "command_type='Execute' AND argument LIKE 'UPDATE /* datastratum_table_apply */ %'"
        )

    def balance():
        return fixture._admin(f"SELECT exact_value FROM {TABLE} WHERE id=1")

    # Run the test binary as `cargo test` would, with the native libraries it
    # links (the desktop host loads DuckDB as a shared library).
    search = os.pathsep.join(libraries)
    with subprocess.Popen(
        [binary, TEST, "--ignored", "--exact"],
        env={
            **os.environ,
            "DS_MYSQL_TABLE_IPC": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search,
            "LD_LIBRARY_PATH": search,
        },
    ) as child:
        try:
            for phase in (
                "conflict",
                "committed",
                "schema_changed",
                "schema_restored",
                "cut",
                "original",
                "different",
                "missing",
                "read_socket_lost",
                "closed",
            ):
                wait_for(child, (root / phase).is_file, phase)
                if phase == "conflict":
                    assert updates() == 0 and balance() == [ORIGINAL]
                    fixture._admin(f"UPDATE {TABLE} SET notes='',exact_value=0 WHERE id=1")
                elif phase == "committed":
                    assert updates() == 2 and balance() == [PROPOSED]
                elif phase == "schema_changed":
                    fixture._admin(
                        f"ALTER TABLE {TABLE} ADD COLUMN meanwhile INT NULL AFTER id"
                    )
                elif phase == "schema_restored":
                    assert updates() == 2 and balance() == [PROPOSED]
                    fixture._admin(f"ALTER TABLE {TABLE} DROP COLUMN meanwhile")
                elif phase == "cut":
                    # MySQL and MariaDB make the update independently visible before issuing the
                    # COMMIT response. Hold that exact encrypted reply until the socket is cut.
                    forwarding.hold_reply_when = lambda: balance() == [CHANGED]
                    (root / (phase + ".ok")).touch()
                    wait_for(
                        child, forwarding.reply_held.is_set, "held COMMIT confirmation"
                    )
                    forwarding.hold_reply_when = None
                    forwarding.cut(held_only=True)
                    continue
                elif phase == "original":
                    assert updates() == 3 and balance() == [CHANGED]
                    fixture._admin(
                        f"UPDATE {TABLE} SET exact_value={PROPOSED} WHERE id=1"
                    )
                elif phase == "different":
                    fixture._admin(f"UPDATE {TABLE} SET exact_value=0 WHERE id=1")
                elif phase == "missing":
                    fixture._admin(f"DELETE FROM {TABLE} WHERE id=1")
                elif phase == "read_socket_lost":
                    catalog, data = fixture.sessions(WRITER)
                    assert catalog < data
                    fixture._admin(f"KILL CONNECTION {data}")
                else:
                    assert (
                        updates() == 3
                        and count("command_type='Query' AND argument='COMMIT'") == 2
                    )
                    assert not fixture.sessions(WRITER)
                (root / (phase + ".ok")).touch()
            assert child.wait(timeout=15) == 0
        finally:
            forwarding.hold_reply_when = None
            forwarding.allow_replies.set()
            if child.poll() is None:
                child.terminate()
    print(
        f"{fixture.engine} {fixture.version}: matched three guarded updates, two COMMITs, fresh observations and zero remaining sessions.",
        flush=True,
    )


if __name__ == "__main__":
    build = subprocess.run(
        [
            "cargo",
            "test",
            "-p",
            "datastratum-desktop",
            "--offline",
            "--locked",
            "--no-run",
            "--message-format=json",
        ],
        capture_output=False,
        stdout=subprocess.PIPE,
        check=True,
    )
    messages = [json.loads(line) for line in build.stdout.splitlines()]
    [binary] = [
        item["executable"]
        for item in messages
        if item.get("executable") and item["target"]["name"] == "datastratum-desktop"
    ]
    libraries = [
        path.split("=", 1)[-1]
        for item in messages
        if item.get("reason") == "build-script-executed"
        for path in item.get("linked_paths", [])
    ]
    for engine in ("mysql", "mariadb"):
        with (
            tempfile.TemporaryDirectory() as tmp,
            start(Path(tmp), engine) as fixture,
            relay(fixture.port) as sock,
        ):
            exercise(fixture, binary, libraries, sock)
