"""Independent server observations for guarded string edits in the disposable key fixture."""

import re
import importlib.util
from pathlib import Path
import time

KEY = b"ds:edit:proof:\x00\xff"
ORIGINAL = b"old\x00\xff"
RIVAL = b"rival\xfe\x00"
PROPOSED = b"new\x80\x00"
UNCERTAIN = b"ack?\x00\xff\x7f"
OTHER_DATABASE = b"DB-zero-edit-sentinel"


def provision(fixture, role):
    user = "ds_" + role
    grants = ("+select", "+watch", "+unwatch", "+multi", "+discard", "+exec", "+set")
    with fixture.admin_session() as admin:
        # Redis ACL rules reject literal NUL. Two single-byte glob positions
        # match the binary suffix; only this test key fits in the fixture.
        assert admin("ACL", "SETUSER", user, "resetkeys", "~ds:edit:proof:??", *grants) == b"OK"
        assert admin("SET", KEY, OTHER_DATABASE) == b"OK"
        assert admin("SELECT", "1") == b"OK"
        assert admin("GET", "db-one-only") == b"hidden"
        assert admin("SET", KEY, ORIGINAL, "PX", "900000") == b"OK"
        expires = admin("PEXPIRETIME", KEY)
        assert expires > 0
    return expires


def counts(fixture):
    stats = fixture.admin("INFO", "commandstats")

    def successful(command):
        found = re.search(rb"^cmdstat_" + command + rb":calls=(\d+),", stats, re.MULTILINE)
        return int(found[1]) if found else 0

    return successful(b"exec"), successful(b"set")


def observed(fixture, expires, value):
    with fixture.admin_session() as admin:
        assert admin("GET", KEY) == OTHER_DATABASE, "The same-named value in DB 0 changed"
        assert admin("SELECT", "1") == b"OK"
        assert admin("GET", "db-one-only") == b"hidden", "An unrelated key changed"
        assert admin("TYPE", KEY) == b"string" and admin("GET", KEY) == value, "Guarded value differs"
        assert admin("PEXPIRETIME", KEY) == expires, "The absolute key expiry changed"


def compete(fixture):
    with fixture.admin_session() as admin:
        assert admin("SELECT", "1") == b"OK"
        assert admin("SET", KEY, RIVAL, "XX", "KEEPTTL") == b"OK"


def checkpoint(bridge: Path, process, phase, timeout=110):
    deadline = time.monotonic() + timeout
    while not (bridge / (phase + ".request")).is_file():
        if process.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("The guarded key exercise did not reach " + phase)
        time.sleep(0.05)


def confirm(bridge, phase):
    (bridge / (phase + ".ok")).touch()


def live_relay(fixture, mode, **hooks):
    runner = Path(__file__).resolve().parents[1] / "check-key-string-edit-native.py"
    spec = importlib.util.spec_from_file_location("native_key_edit_relay", runner)
    native = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(native)
    return native.relay(fixture, mode, **hooks)


def lost_reply_relay(fixture):
    return live_relay(fixture, "lost-applied")
