"""Check standalone logical database selection and ACL behavior for the saved-profile design."""

import socket
import tempfile
from pathlib import Path

from fixtures.key_browser import ReplyError, command, start


def verify(fixture):
    account = fixture.env("reader")
    password = Path(account["DS_KEY_PASSWORD_FILE"]).read_bytes().removesuffix(b"\n")
    with socket.create_connection(("127.0.0.1", fixture.port), timeout=5) as tcp:
        with fixture.context.wrap_socket(tcp, server_hostname="127.0.0.1") as client, client.makefile("rb") as stream:
            def call(*args):
                return command(client, stream, *args)

            def rejected(code, *args):
                try:
                    call(*args)
                except ReplyError as error:
                    assert str(error) == code
                else:
                    raise AssertionError(f"Expected {args[0]} to return {code}")

            assert call("AUTH", account["DS_KEY_USERNAME"], password) == b"OK"
            assert call("TYPE", "db-one-only") == b"none"
            rejected("NOPERM", "SELECT", 1)
            assert fixture.admin("ACL", "SETUSER", account["DS_KEY_USERNAME"], "+select") == b"OK"
            assert call("SELECT", 1) == b"OK"
            assert call("GETRANGE", "db-one-only", 0, 7) == b"hidden"
            rejected("ERR", "SELECT", 2147483647)
            assert call("TYPE", "db-one-only") == b"string"
            assert call("SELECT", 0) == b"OK"
            assert call("TYPE", "db-one-only") == b"none"


if __name__ == "__main__":
    for engine in ("redis", "valkey"):
        with tempfile.TemporaryDirectory(prefix="datastratum-key-profile-") as root:
            with start(Path(root), engine) as fixture:
                verify(fixture)
                print(f"{engine} {fixture.version}: default DB 0, SELECT denial, DB 1 selection and range error passed.")
