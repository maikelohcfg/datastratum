"""Run the native guarded string editor against disposable verified-TLS Redis and Valkey."""

import argparse
from contextlib import contextmanager
import hashlib
import os
from pathlib import Path
import socket
import socketserver
import ssl
import subprocess
import tempfile
import threading
import time
from types import SimpleNamespace

from fixtures.key_browser import REPO, native_test, start


KEY = b"ds:guarded:string:\x00\xff"
ORIGINAL = b"old\x00\xff"
PROPOSED = b"new\x80\x00"
LATER = b"competing\x00writer"
ADDITIONAL = {
    "redis": "redis:8.2@sha256:b0b01167ff47bc3868e56a967895a26be4230891a1f42a78ab61cdd227accc8d",
    "valkey": "valkey/valkey:9-alpine@sha256:3ad5a213cb1bc2fd4a113c89b6248a88655a6bf1dda69519d04e03cd3e3d2742",
}


def packet(reader, depth=0):
    line = reader.readline(8192)
    if not line:
        raise EOFError
    if depth > 2 or not line.endswith(b"\r\n"):
        raise ValueError("Invalid fixture RESP header")
    kind, data = line[:1], line[1:-2]
    if kind == b"+":
        return line, data
    if kind in (b"-", b":"):
        return line, None
    length = int(data)
    if length == -1 and kind in (b"*", b"$"):
        return line, None
    if kind == b"*" and 0 <= length <= 64:
        parts = [packet(reader, depth + 1) for _ in range(length)]
        return line + b"".join(raw for raw, _ in parts), [value for _, value in parts]
    if kind == b"$" and 0 <= length <= 128 * 1024:
        body = reader.read(length + 2)
        if len(body) == length + 2 and body.endswith(b"\r\n"):
            return line + body, body[:-2]
    raise ValueError("Invalid fixture RESP body")


@contextmanager
def relay(fixture, mode, spare=None, *, before_getrange=None, after_queued_set=None):
    """Forward real TLS/RESP. Expose command names and a lost-reply event, never arguments."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(fixture.root / "server.crt", fixture.root / "server.key")
    proof = SimpleNamespace(commands=[], dropped=threading.Event(), fired=threading.Event())
    lock = threading.Lock()
    errors = []
    allowed = {b"AUTH", b"SELECT", b"INFO", b"TYPE", b"PTTL", b"GETRANGE", b"WATCH",
               b"UNWATCH", b"MULTI", b"SET", b"EXEC", b"DISCARD", b"SCAN"}

    class Forward(socketserver.BaseRequestHandler):
        def handle(self):
            with lock:
                backend = spare if spare is not None and proof.commands else fixture
                trace = []
                proof.commands.append(trace)
            queued_set = False
            try:
                with context.wrap_socket(self.request, server_side=True) as downstream, downstream.makefile("rb") as requests:
                    with socket.create_connection(("127.0.0.1", backend.port), timeout=12) as tcp:
                        with backend.context.wrap_socket(tcp, server_hostname="127.0.0.1") as upstream, upstream.makefile("rb") as replies:
                            while True:
                                request, args = packet(requests)
                                if not isinstance(args, list) or not args or args[0] not in allowed:
                                    raise ValueError("Unexpected command in the guarded editor fixture")
                                cmd = args[0]
                                trace.append(cmd.decode("ascii"))
                                if cmd == b"GETRANGE" and before_getrange is not None:
                                    before_getrange()
                                if cmd == b"SET":
                                    if len(args) != 5 or args[3:] != [b"XX", b"KEEPTTL"]:
                                        raise ValueError("Unguarded SET reached the fixture")
                                if cmd == b"EXEC" and queued_set and not proof.fired.is_set():
                                    proof.fired.set()
                                    if mode == "lost-original":
                                        proof.dropped.set()
                                        return
                                    if mode.startswith("watched-") or mode == "revoked-member":
                                        with fixture.admin_session() as independent:
                                            assert independent("SELECT", 3) == b"OK"
                                            if mode == "watched-ttl":
                                                assert independent("PEXPIRE", KEY, 120000) == 1
                                            elif mode == "watched-delete":
                                                assert independent("DEL", KEY) == 1
                                            elif mode == "revoked-member":
                                                assert independent("ACL", "SETUSER", "ds_reader", "-set") == b"OK"
                                            else:
                                                assert independent("SET", KEY, LATER) == b"OK"
                                                if mode == "watched-restore":
                                                    assert independent("SET", KEY, ORIGINAL) == b"OK"
                                upstream.sendall(request)
                                response, parsed = packet(replies)
                                if cmd == b"SET" and parsed == b"QUEUED":
                                    queued_set = True
                                    if after_queued_set is not None:
                                        after_queued_set()
                                    if mode == "lost-queued" and not proof.dropped.is_set():
                                        proof.dropped.set()
                                        return
                                if cmd == b"EXEC" and queued_set:
                                    queued_set = False
                                    if mode in ("lost-applied", "lost-noinfo", "lost-later", "lost-missing", "changed-server") and not proof.dropped.is_set():
                                        if parsed != [b"OK"]:
                                            raise ValueError("No acknowledged guarded replacement was available to withhold")
                                        if mode in ("lost-later", "lost-missing"):
                                            with fixture.admin_session() as independent:
                                                assert independent("SELECT", 3) == b"OK"
                                                if mode == "lost-later":
                                                    assert independent("SET", KEY, LATER) == b"OK"
                                                else:
                                                    assert independent("DEL", KEY) == 1
                                        proof.dropped.set()
                                        return
                                if cmd == b"DISCARD":
                                    queued_set = False
                                downstream.sendall(response)
            except (EOFError, ConnectionError, ssl.SSLEOFError):
                return
            except Exception as error:
                errors.append(type(error).__name__)

    class Server(socketserver.ThreadingTCPServer):
        daemon_threads = True

    with Server(("127.0.0.1", 0), Forward) as server:
        proof.port = server.server_address[1]
        thread = threading.Thread(target=lambda: server.serve_forever(poll_interval=0.02), daemon=True)
        thread.start()
        try:
            yield proof
        finally:
            server.shutdown()
            thread.join(timeout=2)
        if errors:
            raise RuntimeError(f"Guarded edit relay failed ({errors[0]})")


CASES = (
    "ttl", "persistent", "boundary", "to-empty", "from-empty", "noinfo", "invalid-bytes",
    "missing", "type", "changed", "oversize", "watched-value", "watched-ttl", "watched-delete", "watched-restore",
    "watch-denied", "multi-denied", "set-denied", "exec-denied", "unwatch-denied", "discard-denied", "revoked-member",
    "admission", "cancel-before-exec", "snapshot-type", "snapshot-denied", "ttl-denied-empty", "lost-queued",
    "lost-applied", "lost-original", "lost-later", "lost-missing", "lost-noinfo", "changed-server",
)


def prepare(admin, case):
    grants = ["+watch", "+unwatch", "+getrange", "+pttl", "+multi", "+set", "+exec", "+discard", "+select"]
    if case in ("watch-denied", "multi-denied", "set-denied", "exec-denied", "unwatch-denied"):
        grants += ["-" + case.removesuffix("-denied")]
    if case == "discard-denied":
        grants += ["-set", "-discard"]
    if case == "snapshot-denied":
        grants += ["-getrange"]
    if case == "ttl-denied-empty":
        grants += ["-pttl", "-discard"]
    for user in ("ds_reader", "ds_noinfo"):
        assert admin("ACL", "SETUSER", user, *grants) == b"OK"
    assert admin("SELECT", 0) == b"OK"
    assert admin("SET", KEY, b"DB zero canary") == b"OK"
    assert admin("SELECT", 3) == b"OK"
    admin("DEL", KEY)
    if case in ("type", "snapshot-type"):
        assert admin("HSET", KEY, b"field", b"stable") == 1
    elif case != "missing":
        value = {"boundary": b"\xfa" * 4096, "from-empty": b"", "ttl-denied-empty": b"", "changed": LATER,
                 "unwatch-denied": LATER, "oversize": b"x" * 4097}.get(case, ORIGINAL)
        assert admin("SET", KEY, value, *(["PX", 120000] if case == "ttl" else [])) == b"OK"
    return admin("PEXPIRETIME", KEY)


def physical_check(admin, case, original_expiry):
    if case in ("type", "snapshot-type"):
        assert admin("TYPE", KEY) == b"hash" and admin("HGET", KEY, b"field") == b"stable"
    else:
        expected = {
            "missing": None, "watched-delete": None, "lost-missing": None,
            "changed": LATER, "unwatch-denied": LATER, "watched-value": LATER, "lost-later": LATER,
            "boundary": b"", "to-empty": b"", "from-empty": b"\xfa" * 4096, "oversize": b"x" * 4097,
            **dict.fromkeys(("ttl", "persistent", "noinfo", "ttl-denied-empty", "lost-applied", "lost-noinfo", "changed-server"), PROPOSED),
        }.get(case, ORIGINAL)
        assert admin("GET", KEY) == expected, f"Independent DB 3 bytes differ for {case}"
    if case == "watched-ttl":
        assert admin("PEXPIRETIME", KEY) > 0
    elif case not in ("watched-delete", "lost-missing"):
        assert admin("PEXPIRETIME", KEY) == original_expiry
    assert admin("SELECT", 0) == b"OK"
    assert admin("GET", KEY) == b"DB zero canary"


def run_case(executable, fixture, spare, admin, case):
    expiry = prepare(admin, case)
    with relay(fixture, case, spare if case == "changed-server" else None) as proof:
        result = subprocess.run(
            [executable, "--ignored", "--exact", "native_guarded_string_edit"], cwd=REPO,
            env={**os.environ, "DS_KEY_EDIT_ROOT": str(fixture.root), "DS_KEY_EDIT_CASE": case,
                 "DS_KEY_EDIT_ENGINE": fixture.engine, "DS_KEY_EDIT_PORT": str(proof.port)},
            capture_output=True, timeout=30,
        )
        if result.returncode:
            raise RuntimeError(f"{fixture.engine} native guarded edit failed at {case}\n"
                               + (result.stdout + result.stderr)[-2200:].decode(errors="replace"))
        assert all(cmds[:3] == ["AUTH", "SELECT", "INFO"] for cmds in proof.commands)
        fresh = case.startswith("lost-") and case != "lost-queued" or case in ("changed-server", "ttl-denied-empty")
        assert len(proof.commands) == (2 if fresh else 1)
        first = proof.commands[0]
        assert first.count("SET") <= 1, "A staged edit was replayed"
        if case.startswith("lost-") or case == "changed-server":
            assert proof.dropped.is_set() and first.count("SET") == 1
            if case != "lost-queued":
                assert first.count("EXEC") == 1 and "SET" not in proof.commands[1]
        if case == "changed-server":
            assert proof.commands[1] == ["AUTH", "SELECT", "INFO"], "Read after identity changed"
        if case == "invalid-bytes":
            assert first == ["AUTH", "SELECT", "INFO"]
        if case in ("missing", "type", "changed", "oversize", "unwatch-denied", "multi-denied"):
            assert "UNWATCH" in first and "SET" not in first
        if case in ("set-denied", "discard-denied", "admission", "snapshot-denied"):
            assert "DISCARD" in first and not proof.fired.is_set()
        if case in ("cancel-before-exec", "lost-queued"):
            assert "EXEC" not in first
        if case in ("ttl", "persistent", "boundary", "from-empty", "to-empty", "noinfo"):
            assert first[3:9] == ["WATCH", "TYPE", "GETRANGE", "MULTI", "SET", "EXEC"]
            assert first[9:] == ["MULTI", "TYPE", "GETRANGE", "EXEC", "PTTL"]
        if case == "ttl-denied-empty":
            assert first[3:] == ["MULTI", "TYPE", "GETRANGE", "EXEC", "PTTL", "WATCH", "TYPE", "GETRANGE", "MULTI", "SET", "EXEC"]
            assert proof.commands[1][3:] == ["MULTI", "TYPE", "GETRANGE", "EXEC", "PTTL"]
    physical_check(admin, case, expiry)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=("redis", "valkey"), help="Run one engine; default runs all four versions.")
    parser.add_argument("--image", help="Official digest-pinned custom version for --engine.")
    options = parser.parse_args()
    if options.image and not options.engine:
        parser.error("--image requires --engine")
    versions = [(options.engine, options.image)] if options.engine else [
        (engine, image) for engine in ADDITIONAL for image in (None, ADDITIONAL[engine])
    ]
    executable = native_test("string_edit")
    for engine, image in versions:
        started = time.monotonic()
        with tempfile.TemporaryDirectory(prefix="ds-guarded-edit-") as directory, tempfile.TemporaryDirectory(prefix="ds-new-identity-") as other:
            with start(Path(directory), engine, image=image) as fixture, start(Path(other), engine, image=fixture.image) as spare:
                # A second real backend at the same TLS relay address accepts
                # the original ACL account but has its own independently observed run ID.
                password = (fixture.root / "reader").read_bytes().removesuffix(b"\n")
                assert spare.admin("ACL", "SETUSER", "ds_reader", "resetpass",
                                   "#" + hashlib.sha256(password).hexdigest(), "+select") == b"OK"
                with fixture.admin_session() as admin:
                    for case in CASES:
                        run_case(executable, fixture, spare, admin, case)
                print(f"{engine} {fixture.version} passed {len(CASES)} guarded native cases "
                      f"in {time.monotonic() - started:.2f}s.", flush=True)


if __name__ == "__main__":
    main()
