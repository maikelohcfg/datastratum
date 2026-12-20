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
PAGE_GATE = "mysql_table_ipc_tests::a_replaced_pages_open_read_and_write_are_refused"
PAGE_GATE_VALUE = "12345678901234567890.123456789012345677"
RELOAD = "mysql_table_ipc_tests::a_replaced_page_stops_its_data_tab_reads"
CLOSE = "mysql_table_ipc_tests::closing_stops_a_data_tab_read"
GATE = "ds_table_reload"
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


class Holder:
    """A root session on the container socket that keeps its locks until it is killed."""

    started = 0

    def __init__(self, fixture, statements):
        # Each holder sleeps for its own length, so ending one never ends another.
        Holder.started += 1
        self.sleep = f"SELECT SLEEP({3600 + Holder.started})"
        program = 'IFS= read -r MYSQL_PWD </run/ds-tls/owner; export MYSQL_PWD; exec "$@"'
        local_only = ["--skip-ssl"] if fixture.engine == "mariadb" else ["--ssl-mode=DISABLED"]
        self.fixture = fixture
        self.child = subprocess.Popen(
            ["docker", "exec", "-i", fixture.container, "sh", "-ec", program, "fixture-client",
             fixture.engine, "--no-defaults", "--protocol=socket", *local_only, "--user=root",
             "--batch", "--raw", "--skip-column-names"],
            stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, text=True,
        )
        self.child.stdin.write(f"{statements};\n{self.sleep};\n")
        self.child.stdin.close()
        until = time.monotonic() + 20
        while not self.ids():
            if self.child.poll() is not None or time.monotonic() > until:
                raise RuntimeError("The lock holder did not start")
            time.sleep(0.05)

    def ids(self):
        return self.fixture._admin(
            f"SELECT ID FROM information_schema.PROCESSLIST WHERE INFO='{self.sleep}'"
        )

    def end(self):
        for session in self.ids():
            self.fixture._admin(f"KILL {int(session)}")
        self.child.wait(timeout=15)


def reload(fixture, binary, search):
    """A replaced page stops the reads it started, and a save in flight rolls back."""
    root = fixture.root
    writer = f"BINARY USER=0x{WRITER.encode().hex()}"
    actor = f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}'"
    fixture._admin(
        f"CREATE VIEW {DATABASE}.fixture_gated AS SELECT id FROM {TABLE} "
        f"WHERE GET_LOCK('{GATE}', 3600) = 1 AND RELEASE_LOCK('{GATE}') = 1"
    )

    def gated():
        return [int(row) for row in fixture._admin(
            f"SELECT ID FROM information_schema.PROCESSLIST WHERE {writer} "
            "AND INFO LIKE '%fixture_gated%'"
        )]

    def until(predicate, name, seconds=20):
        deadline = time.monotonic() + seconds
        while not predicate():
            if time.monotonic() > deadline:
                raise RuntimeError("Did not reach " + name)
            time.sleep(0.05)

    def logged(condition):
        [number] = fixture._admin(
            f"SELECT COUNT(*) FROM mysql.general_log WHERE {actor} AND {condition}"
        )
        return int(number)

    def commits():
        return logged("command_type='Query' AND argument='COMMIT'")

    def updates():
        return logged(
            "command_type='Execute' AND argument LIKE 'UPDATE /* datastratum_table_apply */ %'"
        )

    named = rows = None
    waiting = []
    before = {}
    with subprocess.Popen(
        [binary, RELOAD, "--ignored", "--exact", "--nocapture"],
        env={
            **os.environ,
            "DS_MYSQL_TABLE_IPC": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search,
            "LD_LIBRARY_PATH": search,
        },
    ) as child:
        try:
            for phase in (
                "hold",
                "count_waiting",
                "count_still",
                "count_stopped",
                "read_waiting",
                "read_stopped",
                "save_hold",
                "save_waiting",
                "save_release",
                "save_rolled_back",
                "close_hold",
                "close_waiting",
                "close_stopped",
            ):
                wait_for(child, (root / phase).is_file, phase)
                if phase == "hold":
                    named = Holder(fixture, f"SELECT GET_LOCK('{GATE}', 0)")
                elif phase == "close_hold":
                    named = Holder(fixture, f"SELECT GET_LOCK('{GATE}', 0)")
                elif phase in ("count_waiting", "read_waiting", "close_waiting"):
                    until(lambda: len(gated()) == 1, phase)
                    waiting = gated()
                elif phase == "count_still":
                    assert gated() == waiting, (gated(), waiting)
                elif phase in ("count_stopped", "read_stopped"):
                    # The statement left the server and the tab's session closed.
                    until(lambda: not gated(), phase, 10)
                    until(lambda: waiting[0] not in fixture.sessions(WRITER), phase, 10)
                elif phase == "save_hold":
                    named.end()
                    rows = Holder(fixture, f"BEGIN; SELECT id FROM {TABLE} FOR UPDATE")
                    before = {
                        "values": fixture._admin(f"SELECT id, exact_value FROM {TABLE} ORDER BY id"),
                        "commits": commits(),
                        "updates": updates(),
                    }
                elif phase == "save_waiting":
                    until(lambda: updates() == before["updates"] + 1, phase)
                elif phase == "save_release":
                    rows.end()
                elif phase == "close_stopped":
                    # The statement left the server and every session of the window closed.
                    until(lambda: not gated(), phase, 10)
                    until(lambda: not fixture.sessions(WRITER), phase, 10)
                else:
                    assert commits() == before["commits"], "the save committed"
                    assert fixture._admin(
                        f"SELECT id, exact_value FROM {TABLE} ORDER BY id"
                    ) == before["values"]
                    # Only the connection's catalog session is left.
                    until(lambda: len(fixture.sessions(WRITER)) == 1, phase, 10)
                (root / (phase + ".ok")).touch()
            assert child.wait(timeout=30) == 0
        finally:
            for holder in (named, rows):
                if holder and holder.child.poll() is None:
                    holder.end()
            if child.poll() is None:
                child.terminate()
    print(
        f"{fixture.engine} {fixture.version}: a replaced page stopped a count and a first read "
        "waiting on a lock, a save in flight rolled back before COMMIT, and closing the window "
        "stopped a read waiting on the lock.",
        flush=True,
    )


def closing(fixture, binary, search):
    """A tab close, a disconnect and a workspace close stop a read waiting on a lock."""
    root = fixture.root
    writer = f"BINARY USER=0x{WRITER.encode().hex()}"
    actor = f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}'"

    def gated():
        return [int(row) for row in fixture._admin(
            f"SELECT ID FROM information_schema.PROCESSLIST WHERE {writer} "
            "AND INFO LIKE '%fixture_gated%'"
        )]

    def until(predicate, name, seconds=20):
        deadline = time.monotonic() + seconds
        while not predicate():
            if time.monotonic() > deadline:
                threads = ",".join(str(int(t)) for t in [*waiting, *gated()]) or "0"
                raise RuntimeError(
                    f"Did not reach {name}: gated {gated()}, writer sessions "
                    f"{fixture.sessions(WRITER)}, waiting {waiting}\n"
                    + "\n".join(fixture._admin(
                        "SELECT CONCAT_WS(' | ', ID, COMMAND, TIME, STATE, LEFT(INFO, 160)) "
                        f"FROM information_schema.PROCESSLIST WHERE {writer}"
                    ))
                    + "\n"
                    + "\n".join(fixture._admin(
                        "SELECT CONCAT_WS(' | ', event_time, thread_id, command_type, "
                        f"LEFT(argument, 160)) FROM mysql.general_log WHERE thread_id IN ({threads}) "
                        "ORDER BY event_time"
                    ))
                )
            time.sleep(0.05)

    def logged(condition):
        [number] = fixture._admin(
            f"SELECT COUNT(*) FROM mysql.general_log WHERE {actor} AND {condition}"
        )
        return int(number)

    def commits():
        return logged("command_type='Query' AND argument='COMMIT'")

    def updates():
        return logged(
            "command_type='Execute' AND argument LIKE 'UPDATE /* datastratum_table_apply */ %'"
        )

    phases = (
        "gate",
        "tab_waiting",
        "tab_stopped",
        "early_waiting",
        "early_stopped",
        "pend_read",
        "pend_hold",
        "pend_save",
        "pend_cancelled",
        "pend_release",
        "pend_closed",
        "disc_waiting",
        "disc_stopped",
        "ws_waiting",
        "ws_stopped",
    )
    # A checkpoint an earlier proof left must not pass this one.
    for phase in phases:
        (root / phase).unlink(missing_ok=True)
        (root / (phase + ".ok")).unlink(missing_ok=True)
    named = rows = None
    waiting = []
    before = {}
    with subprocess.Popen(
        [binary, CLOSE, "--ignored", "--exact", "--nocapture"],
        env={
            **os.environ,
            "DS_MYSQL_TABLE_IPC": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search,
            "LD_LIBRARY_PATH": search,
        },
    ) as child:
        try:
            for phase in phases:
                wait_for(child, (root / phase).is_file, phase)
                if phase == "gate":
                    named = Holder(fixture, f"SELECT GET_LOCK('{GATE}', 0)")
                elif phase.endswith(("_waiting", "_read")):
                    until(lambda: len(gated()) == 1, phase)
                    waiting = gated()
                elif phase in ("tab_stopped", "early_stopped", "pend_cancelled"):
                    # The statement left the server.
                    until(lambda: not gated(), phase, 10)
                    if phase == "tab_stopped":
                        until(lambda: waiting[0] not in fixture.sessions(WRITER), phase, 10)
                elif phase == "pend_hold":
                    rows = Holder(fixture, f"BEGIN; SELECT id FROM {TABLE} FOR UPDATE")
                    before = {
                        "values": fixture._admin(f"SELECT id, exact_value FROM {TABLE} ORDER BY id"),
                        "commits": commits(),
                        "updates": updates(),
                    }
                elif phase == "pend_save":
                    until(lambda: updates() == before["updates"] + 1, phase)
                elif phase == "pend_release":
                    rows.end()
                elif phase == "pend_closed":
                    assert commits() == before["commits"], "the save committed"
                    assert fixture._admin(
                        f"SELECT id, exact_value FROM {TABLE} ORDER BY id"
                    ) == before["values"]
                else:
                    # The statement left the server and every session of the connection closed.
                    until(lambda: not gated(), phase, 10)
                    until(lambda: not fixture.sessions(WRITER), phase, 10)
                (root / (phase + ".ok")).touch()
            assert child.wait(timeout=30) == 0
        finally:
            for holder in (named, rows):
                if holder and holder.child.poll() is None:
                    holder.end()
            if child.poll() is None:
                child.terminate()
    print(
        f"{fixture.engine} {fixture.version}: a tab close, a disconnect and a workspace close "
        "each stopped a read waiting on a lock; a Cancel sent before its read started was "
        "kept; Cancel reached a read while another tab's close waited for a save.",
        flush=True,
    )


def page_gate(fixture, binary, search):
    """A replaced page's Apply writes nothing; the current page's Apply writes once."""
    root = fixture.root
    actor = f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}'"

    def updates():
        [number] = fixture._admin(
            f"SELECT COUNT(*) FROM mysql.general_log WHERE {actor} AND command_type='Execute' "
            "AND argument LIKE 'UPDATE /* datastratum_table_apply */ %'"
        )
        return int(number)

    def staged():
        [number] = fixture._admin(
            f"SELECT COUNT(*) FROM {TABLE} WHERE exact_value={PAGE_GATE_VALUE}"
        )
        return int(number)

    assert staged() == 0
    before = updates()
    with subprocess.Popen(
        [binary, PAGE_GATE, "--ignored", "--exact", "--nocapture"],
        env={
            **os.environ,
            "DS_MYSQL_TABLE_IPC": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search,
            "LD_LIBRARY_PATH": search,
        },
    ) as child:
        try:
            for phase in ("gate_refused", "gate_applied"):
                wait_for(child, (root / phase).is_file, phase)
                if phase == "gate_refused":
                    assert updates() == before and staged() == 0, (updates(), before)
                else:
                    assert updates() == before + 1 and staged() == 1, (updates(), before)
                (root / (phase + ".ok")).touch()
            assert child.wait(timeout=15) == 0
        finally:
            if child.poll() is None:
                child.terminate()
    print(
        f"{fixture.engine} {fixture.version}: a replaced page's open, reads and Apply were "
        "refused with no update sent; the current page's Apply sent one.",
        flush=True,
    )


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
    reload(fixture, binary, search)
    closing(fixture, binary, search)
    page_gate(fixture, binary, search)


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
