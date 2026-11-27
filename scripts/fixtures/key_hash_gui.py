"""An isolated, read-only hash browser fixture and its independent server evidence."""

from contextlib import contextmanager, suppress
import hashlib
import re
import secrets
import socket
import threading

from .key_browser import command


KEY = b"ds:proof:hash:\x00\xff"
FIELD = b"sku:\x00\xff"
VALUE = bytes.fromhex("00 ff 41 0d 0a")
UTF8 = "Crème · 北".encode()
TRANSIENT = b"transient"
RESTORED = b"seen on another read"
LARGE = b"oversize"
LARGE_VALUE = (b"native-hash-value-private-proof!" * 140)[:4097]
FIELDS = {FIELD: VALUE, b"": b"", b"message": UTF8, TRANSIENT: b"before removal", LARGE: LARGE_VALUE}
PAGE_FIELDS = [f"batch-{i:03d}".encode() for i in range(145)]
LIMIT_FIELDS = [f"compact-{i:03d}".encode() for i in range(257)]
_BACKUP = b"ds:private:hash-backup"
_FIELDS_ONLY = {"hscan", "hget"}
_FORBIDDEN = {"hlen", "hgetall", "hkeys", "hvals", "hstrlen", "httl", "hpttl", "hexpiretime", "hpexpiretime"}


def escaped(raw):
    return "".join("\\\\" if b == 92 else chr(b) if 32 <= b <= 126 else f"\\x{b:02X}" for b in raw)


def field_label(field):
    return f"{escaped(field) or 'Empty field name'}, {len(field)} {'byte' if len(field) == 1 else 'bytes'}"


def provision(fixture, role, database=1):
    """Add one private hash on the selected DB and grant just field scans and reads."""
    with fixture.admin_session() as admin:
        assert (
            admin(
                "ACL",
                "SETUSER",
                "ds_" + role,
                "resetkeys",
                "~ds:proof:hash:*",
                "~db-one-only",
                "+select",
                "+hscan",
                "+hget",
            )
            == b"OK"
        )
        assert admin("SELECT", database) == b"OK"
        pairs = [element for pair in FIELDS.items() for element in pair]
        assert admin("HSET", KEY, *pairs) == len(FIELDS)
        assert admin("PEXPIRE", KEY, 900_000) == 1
        return admin("PEXPIRETIME", KEY)


def mutate(fixture, phase, role):
    """Advance one competing, fixture-owned change after the UI observation."""
    with fixture.admin_session() as admin:
        assert admin("SELECT", 1) == b"OK"
        if phase == "utf8":
            assert admin("HDEL", KEY, TRANSIENT) == 1
        elif phase == "nil":
            assert admin("HSET", KEY, TRANSIENT, RESTORED) == 1
        elif phase == "read-again":
            assert admin("ACL", "SETUSER", "ds_" + role, "-hget") == b"OK"
        elif phase == "read-denied":
            assert admin("ACL", "SETUSER", "ds_" + role, "+hget") == b"OK"
            assert admin("RENAME", KEY, _BACKUP) == b"OK"
            assert admin("SET", KEY, b"later string type") == b"OK"
        elif phase == "wrongtype":
            assert admin("RENAME", _BACKUP, KEY) == b"OK"
            assert admin("ACL", "SETUSER", "ds_" + role, "-hscan") == b"OK"
        elif phase == "scan-denied":
            assert admin("ACL", "SETUSER", "ds_" + role, "+hscan") == b"OK"
        elif phase == "continued":
            pairs = [item for field in PAGE_FIELDS for item in (field, b"unread page value")]
            assert admin("HSET", KEY, *pairs) == len(PAGE_FIELDS)
        elif phase == "pages":
            # Compact hashes on both engines can return 257 names in a single
            # HSCAN even with a COUNT 50 hint. Preserve the earlier fixture.
            assert admin("RENAME", KEY, _BACKUP) == b"OK"
            pairs = [item for field in LIMIT_FIELDS for item in (field, b"v")]
            assert admin("HSET", KEY, *pairs) == len(LIMIT_FIELDS)
        elif phase == "name-limit":
            assert admin("RENAME", _BACKUP, KEY) == b"OK"


def totals(fixture):
    raw = fixture.admin("INFO", "commandstats")
    totals = {name: 0 for name in _FIELDS_ONLY | _FORBIDDEN}
    for name, detail in re.findall(rb"(?m)^cmdstat_([a-z]+):([^\r\n]+)", raw):
        name = name.decode()
        if name in totals:
            counts = dict(re.findall(rb"(?:^|,)([a-z_]+)=(\d+)", detail))
            totals[name] = int(counts.get(b"calls", 0)) + int(counts.get(b"rejected_calls", 0))
    return totals


def assert_log_denial(fixture, role, name):
    for entry in fixture.admin("ACL", "LOG", 16):
        values = dict(zip(entry[::2], entry[1::2]))
        if (values[b"username"], values[b"reason"], values[b"object"]) == (
            ("ds_" + role).encode(),
            b"command",
            name.encode(),
        ):
            return
    raise RuntimeError(f"The fixture server did not attest denied {name.upper()} for its selected account")


def _quoted(value):
    # Redis MONITOR renders these exact synthetic bytes with lower-case digits.
    return b"".join(bytes([b]) if 32 <= b <= 126 else f"\\x{b:02x}".encode() for b in value)


@contextmanager
def observe_wire(fixture):
    """Retain only sanitized HSCAN/HGET shapes. Never persist or print a MONITOR stream."""
    user = "ds_hash_evidence_" + secrets.token_hex(6)
    password = secrets.token_hex(24)
    assert (
        fixture.admin(
            "ACL", "SETUSER", user, "reset", "on", "#" + hashlib.sha256(password.encode()).hexdigest(), "+monitor"
        )
        == b"OK"
    )
    gate, events = threading.Condition(), []
    run = secrets.token_hex(12).encode()
    barriers = set()
    known_fields = {_quoted(field): field for field in FIELDS}
    with (
        socket.create_connection(("127.0.0.1", fixture.port), timeout=5) as raw,
        fixture.context.wrap_socket(raw, server_hostname="127.0.0.1") as tls,
        tls.makefile("rb") as stream,
    ):
        assert command(tls, stream, "AUTH", user, password) == b"OK"
        assert command(tls, stream, "MONITOR") == b"OK"
        tls.settimeout(None)

        def collect():
            while True:
                try:
                    line = stream.readline(1 << 20)
                except (OSError, ValueError):
                    return
                if not line:
                    return
                match = re.match(rb'^\+[^ ]+ \[(\d+) [^]]+] "([a-zA-Z]+)"(.*)\r\n$', line)
                if not match:
                    continue
                db, verb, tail = match.groups()
                verb = verb.upper()
                if verb not in (b"HSCAN", b"HGET", b"ECHO"):
                    continue
                args = re.findall(rb' "((?:\\.|[^"\\])*)"', tail)
                with gate:
                    if verb == b"ECHO" and len(args) == 1 and args[0].startswith(run):
                        barriers.add(args[0])
                    elif verb == b"HSCAN":
                        safe = (
                            len(args) == 5
                            and args[0] == _quoted(KEY)
                            and args[1].isdigit()
                            and sorted(a.upper() for a in args[2:]) == [b"50", b"COUNT", b"NOVALUES"]
                        )
                        events.append((int(db), "scan", args[1] if safe else None))
                    elif verb == b"HGET":
                        field = known_fields.get(args[1]) if len(args) == 2 and args[0] == _quoted(KEY) else None
                        events.append((int(db), "read", field))
                    gate.notify_all()

        worker = threading.Thread(target=collect, daemon=True)
        worker.start()

        def snapshot():
            token = run + secrets.token_hex(8).encode()
            assert fixture.admin("ECHO", token) == token
            with gate:
                if not gate.wait_for(lambda: token in barriers, timeout=6):
                    raise RuntimeError("The disposable command observer did not reach its read barrier")
                barriers.discard(token)
                return list(events)

        try:
            yield snapshot
        finally:
            with suppress(OSError):
                tls.shutdown(socket.SHUT_RDWR)
            worker.join(timeout=5)
            assert fixture.admin("ACL", "DELUSER", user) == 1
            assert not worker.is_alive(), "The disposable server observer did not stop"
