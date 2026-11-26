"""Exercise the production key-browser driver on a fresh, authenticated TLS Redis or Valkey."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import socket
import socketserver
import ssl
import struct
import subprocess
import tempfile
import threading
import time

from fixtures.key_browser import BINARY_KEY, BINARY_VALUE, REPO, ROLES, start


def frame(reader):
    line = reader.readline(8192)
    if not line:
        raise EOFError()
    if not line.endswith(b"\r\n"):
        raise RuntimeError("Incomplete relay header")
    kind = line[:1]
    if kind in (b"+", b"-", b":"):
        return line, None
    length = int(line[1:-2])
    if not 0 <= length <= 4 * 1024 * 1024:
        raise RuntimeError("Invalid fixture relay length")
    if kind == b"$":
        data = reader.read(length + 2)
        if len(data) != length + 2 or not data.endswith(b"\r\n"):
            raise RuntimeError("Incomplete fixture bulk")
        return line + data, data[:-2]
    if kind == b"*" and length <= 1024:
        entries = [frame(reader) for _ in range(length)]
        return line + b"".join(raw for raw, _ in entries), [
            value for _, value in entries
        ]
    raise RuntimeError("Unexpected fixture response")


@contextmanager
def observed_connection(fixture, case, spare=None):
    # Forward real TLS/RESP commands unchanged. Snapshot the actual response
    # before the adapter reads it; independently issued SCANs may be reordered.
    seen = threading.Event()
    routing = threading.Lock()
    client_number = 0
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(fixture.root / "server.crt", fixture.root / "server.key")

    class Forward(socketserver.BaseRequestHandler):
        def handle(self):
            nonlocal client_number
            # Simulate a load-balanced TLS name handing the next socket to a
            # different real server of the same product and version.
            with routing:
                backend = spare if spare is not None and client_number else fixture
                client_number += 1
                if backend is spare:
                    seen.set()
            try:
                with (
                    context.wrap_socket(self.request, server_side=True) as downstream,
                    downstream.makefile("rb") as requests,
                ):
                    with socket.create_connection(
                        ("127.0.0.1", backend.port), timeout=5
                    ) as tcp:
                        with (
                            backend.context.wrap_socket(
                                tcp, server_hostname="127.0.0.1"
                            ) as upstream,
                            upstream.makefile("rb") as replies,
                        ):
                            while True:
                                raw, args = frame(requests)
                                if (
                                    case.startswith("race-")
                                    and args == [b"GETRANGE", BINARY_KEY, b"0", b"4096"]
                                    and not seen.is_set()
                                ):
                                    with fixture.admin_session() as admin:
                                        assert admin("DEL", BINARY_KEY) == 1
                                        if case == "race-type":
                                            assert (
                                                admin("HSET", BINARY_KEY, "x", "1") == 1
                                            )
                                    seen.set()
                                upstream.sendall(raw)
                                raw_reply, reply = frame(replies)
                                if case.endswith("-limit") and args[0] == b"SCAN":
                                    assert args == [b"SCAN", b"0", b"COUNT", b"50"]
                                    keys = reply[1]
                                    kept = []
                                    size = 0
                                    for key in keys:
                                        if (
                                            len(kept) == 256
                                            or len(key) > 4096
                                            or size + len(key) > 131072
                                        ):
                                            break
                                        kept.append(key)
                                        size += len(key)
                                    assert len(kept) < len(keys)
                                    (fixture.root / "prefix").write_bytes(
                                        b"".join(
                                            struct.pack("<I", len(key)) + key
                                            for key in kept
                                        )
                                    )
                                    seen.set()
                                downstream.sendall(raw_reply)
            except (EOFError, ConnectionError, ssl.SSLEOFError):
                return

    class Server(socketserver.ThreadingTCPServer):
        daemon_threads = True

    with Server(("127.0.0.1", 0), Forward) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield str(server.server_address[1])
            if not seen.is_set():
                raise RuntimeError(
                    "The expected native command did not reach the fixture"
                )
        finally:
            server.shutdown()
            thread.join(timeout=3)
            if case.startswith("race-"):
                fixture.admin("SET", BINARY_KEY, BINARY_VALUE)


def native_test():
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-keyvalue",
            "--test",
            "fixture",
            "--no-run",
            "--message-format=json",
        ],
        cwd=REPO,
        check=True,
        stdout=subprocess.PIPE,
    )
    binaries = [
        artifact["executable"]
        for line in result.stdout.splitlines()
        if (artifact := json.loads(line)).get("executable")
        and artifact["target"]["name"] == "fixture"
    ]
    if len(binaries) != 1:
        raise RuntimeError("The native key browser test binary could not be identified")
    return binaries[0]


def exercise(fixture, executable):
    def run(case, user="reader", engine=None, extra=None, before_done=None):
        settings = {
            **os.environ,
            **fixture.env(user),
            "DS_KEY_TEST_ENGINE": engine or fixture.engine,
            "DS_KEY_VERSION": fixture.version,
            "DS_KEY_CASE": case,
            "DS_KEY_PROOF": str(fixture.root),
            **(extra or {}),
        }
        with subprocess.Popen(
            [executable, "--ignored", "--exact", "native_key_browser"],
            cwd=REPO,
            env=settings,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        ) as process:
            try:
                if before_done:
                    before_done(process)
                text, _ = process.communicate(timeout=30)
                if process.returncode:
                    raise RuntimeError(
                        "Native key browser case "
                        + case
                        + " failed\n"
                        + text[-2300:].decode(errors="replace")
                    )
            finally:
                if process.poll() is None:
                    process.kill()

    for user in ROLES:
        run(user, user)
    with tempfile.TemporaryDirectory(
        prefix="datastratum-key-replacement-"
    ) as spare_root:
        with start(Path(spare_root), fixture.engine, image=fixture.image) as spare:
            password = (fixture.root / "reader").read_bytes().removesuffix(b"\n")
            spare.admin(
                "ACL",
                "SETUSER",
                "ds_reader",
                "resetpass",
                "#" + hashlib.sha256(password).hexdigest(),
            )
            spare.admin("SET", "only-on-spare", "second-server")
            with observed_connection(fixture, "moved-endpoint", spare) as port:
                run("moved-endpoint", extra={"DS_KEY_PORT": port})

    def when_waiting(process, name, action):
        deadline = time.monotonic() + 15
        while not (fixture.root / (name + ".request")).exists():
            if process.poll() is not None or time.monotonic() > deadline:
                raise RuntimeError("Missed fixture gate " + name)
            time.sleep(0.03)
        action()
        (fixture.root / (name + ".ok")).touch()

    try:
        run(
            "identity-changed",
            before_done=lambda process: when_waiting(
                process,
                "revoke-info",
                lambda: fixture.admin("ACL", "SETUSER", "ds_reader", "-info"),
            ),
        )
    finally:
        fixture.admin("ACL", "SETUSER", "ds_reader", "+info")
    run("wrong-engine", engine="valkey" if fixture.engine == "redis" else "redis")
    run("wrong-ca", extra={"DS_KEY_CA_FILE": str(fixture.root / "unrelated.crt")})
    run("wrong-host", extra={"DS_KEY_HOST": "localhost"})
    run("wrong-password", extra={"DS_KEY_PASSWORD_FILE": str(fixture.root / "noinfo")})
    for case in ("race-type", "race-missing"):
        with observed_connection(fixture, case) as port:
            run(case, extra={"DS_KEY_PORT": port})
    with fixture.admin_session() as admin:
        for i in range(200):
            admin("SET", "many:" + str(i), "x")
    run("multiple")

    def disconnect(user, count):
        assert (
            fixture.admin("CLIENT", "KILL", "USER", "ds_" + user, "SKIPME", "yes")
            == count
        )

    for case, user, count in [
        ("disconnect", "reader", 2),
        ("noinfo-socket", "noinfo", 1),
    ]:
        run(
            case,
            user,
            before_done=lambda process: when_waiting(
                process, case, lambda: disconnect(user, count)
            ),
        )
    for case in ("key-limit", "byte-limit"):
        with fixture.admin_session() as admin:
            admin("FLUSHDB")
            if case == "key-limit":
                for i in range(25):
                    admin("SET", f"small:{i}", "v")
                for _ in range(128):
                    admin("EXISTS", "small:1")
                # Choose a hash-bucket position with a preceding key. The
                # instance randomizes its hash seed on every fresh fixture.
                for i in range(64):
                    too_large = f"huge:{i}:".encode() + b"h" * 65536
                    admin("SET", too_large, "v")
                    _, keys = admin("SCAN", 0, "COUNT", 50)
                    if keys.index(too_large) > 0:
                        break
                    admin("DEL", too_large)
                else:
                    raise RuntimeError(
                        "No ordered prefix preceded the fixture's large key"
                    )
            else:
                for i in range(75):
                    admin("SET", f"{i:02}".encode() + b"q" * 3998, "v")
        with observed_connection(fixture, case) as port:
            run(case, extra={"DS_KEY_PORT": port})
            run("noinfo-" + case, "noinfo", extra={"DS_KEY_PORT": port})
    with fixture.admin_session() as admin:
        admin("FLUSHDB")
        admin("SET", "a", "v")
        admin("SET", b"oversize:" + b"b" * 180_000, "v")
    run("noinfo-unbounded", "noinfo")
    print(
        f"{fixture.engine} {fixture.version}: verified TLS/ACL identity, ordered SCAN, bounded prefixes, independent "
        "TYPE/PTTL/GETRANGE, binary fidelity, real WRONGTYPE/deletion races and explicit reconnect."
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=("redis", "valkey"), required=True)
    parser.add_argument(
        "--image",
        help="A digest-pinned Redis or Valkey image from its official repository.",
    )
    options = parser.parse_args()
    binary = native_test()
    with tempfile.TemporaryDirectory(prefix="datastratum-key-browser-") as directory:
        with start(Path(directory), options.engine, image=options.image) as fixture:
            exercise(fixture, binary)


if __name__ == "__main__":
    main()
