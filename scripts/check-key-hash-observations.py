"""Observe standalone hash-field reads on the supported Redis and Valkey fixtures."""

from pathlib import Path
import tempfile

from fixtures.key_browser import ReplyError, start


def observe(fixture):
    key = b"ds:design:hash:\x00\xff"
    field = b"sku:\x00\xff"
    fields = {field: b"\x00\xffA\r\n", b"": b"", b"large": b"x" * 4097}
    with fixture.admin_session() as setup, fixture.admin_session() as viewer:
        for name, value in fields.items():
            assert setup("HSET", key, name, value) == 1
        assert setup("ACL", "SETUSER", "ds_noinfo", "+hscan", "+hget") == b"OK"
        assert viewer("AUTH", "ds_noinfo", (fixture.root / "noinfo").read_bytes().removesuffix(b"\n")) == b"OK"
        try:
            cursor, names = viewer("HSCAN", key, 0, "COUNT", 1, "NOVALUES")
        except ReplyError as cause:
            assert str(cause) == "ERR"
            mode = "field/value pairs"
            cursor, pairs = viewer("HSCAN", key, 0, "COUNT", 1)
            names = pairs[::2]
            assert all(fields[name] == value for name, value in zip(names, pairs[1::2]))
        else:
            mode = "field-only NOVALUES"
        seen = set(names)
        while cursor != b"0":
            if mode == "field-only NOVALUES":
                cursor, names = viewer("HSCAN", key, cursor, "COUNT", 1, "NOVALUES")
            else:
                cursor, pairs = viewer("HSCAN", key, cursor, "COUNT", 1)
                names = pairs[::2]
            seen.update(names)
        assert seen == fields.keys()
        assert viewer("HGET", key, field) == fields[field]
        assert viewer("HGET", key, b"") == b""
        assert viewer("HGET", key, b"missing") is None
        assert setup("HDEL", key, field) == 1 and viewer("HGET", key, field) is None
        assert setup("SET", key, "now a string") == b"OK"
        try:
            viewer("HGET", key, b"")
        except ReplyError as cause:
            assert str(cause) == "WRONGTYPE"
        else:
            raise AssertionError("Expected a native type change")
        assert setup("ACL", "SETUSER", "ds_noinfo", "-hscan") == b"OK"
        try:
            viewer("HSCAN", key, 0)
        except ReplyError as cause:
            assert str(cause) == "NOPERM"
        else:
            raise AssertionError("Expected a native HSCAN denial")
        print(f"{fixture.engine} {fixture.version}: {mode}, binary and empty fields/values, missing field, WRONGTYPE and NOPERM passed.", flush=True)


if __name__ == "__main__":
    for engine, image in (
        ("redis", None), ("valkey", None),
        ("redis", "redis:8.2@sha256:b0b01167ff47bc3868e56a967895a26be4230891a1f42a78ab61cdd227accc8d"),
        ("valkey", "valkey/valkey:9-alpine@sha256:3ad5a213cb1bc2fd4a113c89b6248a88655a6bf1dda69519d04e03cd3e3d2742"),
    ):
        with tempfile.TemporaryDirectory(prefix="datastratum-hash-design-") as tmp:
            with start(Path(tmp), engine, image=image) as fixture:
                observe(fixture)
