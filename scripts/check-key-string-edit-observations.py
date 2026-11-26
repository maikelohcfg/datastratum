"""Observe the proposed guarded string edit on disposable standalone Redis and Valkey."""

import tempfile
from pathlib import Path

from fixtures.key_browser import ReplyError, start


def exercise(fixture):
    name = b"ds:design:string:\0\xff"
    original, proposed = b"old\x00\xff", b"new\x80\x00"
    with fixture.admin_session() as reader, fixture.admin_session() as other:
        for ttl in (True, False):
            assert other("SET", name, original, *(["PX", 120000] if ttl else [])) == b"OK"
            before = reader("PEXPIRETIME", name)
            assert (before > 0) if ttl else (before == -1)
            assert reader("WATCH", name) == b"OK"
            assert reader("TYPE", name) == b"string"
            assert reader("GETRANGE", name, 0, 4096) == original
            assert reader("MULTI") == b"OK"
            assert reader("SET", name, proposed, "XX", "KEEPTTL") == b"QUEUED"
            assert reader("EXEC") == [b"OK"]
            assert other("GET", name) == proposed
            assert other("PEXPIRETIME", name) == before
        for change in ("value", "ttl", "delete"):
            assert other("SET", name, original) == b"OK"
            assert reader("WATCH", name) == b"OK"
            assert reader("GETRANGE", name, 0, 4096) == original
            if change == "value":
                assert other("SET", name, b"competing") == b"OK"
            elif change == "ttl":
                assert other("PEXPIRE", name, 120000) == 1
            else:
                assert other("DEL", name) == 1
            assert reader("MULTI") == b"OK"
            assert reader("SET", name, proposed, "XX", "KEEPTTL") == b"QUEUED"
            assert reader("EXEC") is None
            assert other("GET", name) == {"value": b"competing", "ttl": original, "delete": None}[change]
        assert other("SET", name, b"z" * 4097) == b"OK"
        assert len(reader("GETRANGE", name, 0, 4096)) == 4097

        assert other("SET", name, original) == b"OK"
        assert other("ACL", "SETUSER", "ds_noinfo", "+watch", "+multi", "+exec", "+set") == b"OK"
        password = (fixture.root / "noinfo").read_bytes().removesuffix(b"\n")
        assert reader("AUTH", "ds_noinfo", password) == b"OK"
        try:
            reader("INFO", "server")
        except ReplyError as error:
            assert str(error) == "NOPERM"
        else:
            raise AssertionError("Expected the restricted identity check to be denied")
        assert reader("WATCH", name) == b"OK"
        assert reader("TYPE", name) == b"string"
        assert reader("GETRANGE", name, 0, 4096) == original
        assert reader("MULTI") == b"OK"
        assert reader("SET", name, proposed, "XX", "KEEPTTL") == b"QUEUED"
        assert reader("EXEC") == [b"OK"]
        assert other("GET", name) == proposed


if __name__ == "__main__":
    for engine in ("redis", "valkey"):
        with tempfile.TemporaryDirectory(prefix="datastratum-string-edit-design-") as path:
            with start(Path(path), engine) as fixture:
                exercise(fixture)
                print(f"{engine} {fixture.version}: binary replacement, expiry preservation, three WATCH conflicts, bounded read and INFO-denied edit passed.")
