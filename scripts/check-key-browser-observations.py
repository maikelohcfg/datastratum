"""Check the Redis/Valkey browser design against isolated, disposable standalone servers."""

import re
import subprocess
import time
from pathlib import Path
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
BINARY_KEY = b"ds:fixture:bin:\x00\xff"
BINARY_VALUE = bytes.fromhex("00ff410d0a80007f")


def quoted(value):
    data = value if isinstance(value, bytes) else str(value).encode()
    return '"' + "".join(chr(n) if 32 <= n < 127 and n not in (34, 92) else f"\\x{n:02x}" for n in data) + '"'


def check_engine(engine):
    image = re.search(rf"(?m)^  {engine}:\n    image: (\S+)$", (ROOT / "compose.yaml").read_text())[1]
    name = f"datastratum-key-observations-{uuid4().hex}"
    subprocess.run(["docker", "run", "--rm", "-d", "--network", "none", "--name", name, image,
                    engine + "-server", "--save", "", "--appendonly", "no"], check=True, stdout=subprocess.DEVNULL)
    try:
        def call(*args, user=None):
            login = ["--user", user, "--pass", "", "--no-auth-warning"] if user else []
            reply = subprocess.run(["docker", "exec", name, engine + "-cli", "--raw", "--quoted-input",
                                    *login, *(quoted(arg) for arg in args)], capture_output=True, check=True)
            return reply.stdout.removesuffix(b"\n")

        for _ in range(30):
            if call("PING") == b"PONG":
                break
            time.sleep(0.2)
        assert call("PING") == b"PONG"
        info = call("INFO", "server").decode()
        version = re.search(rf"(?m)^{engine}_version:([^\r\n]+)", info)[1]
        # Data and ACL setup runs only inside this unpublished container.
        call("EVAL", "for i=1,512 do redis.call('SET','seed:'..i,'x') end return 512", 0)
        assert call("SET", BINARY_KEY, BINARY_VALUE) == b"OK"
        assert call("GETRANGE", BINARY_KEY, 0, 4096) == BINARY_VALUE
        assert call("TYPE", BINARY_KEY) == b"string" and call("PTTL", BINARY_KEY) == b"-1"
        assert call("PEXPIRE", BINARY_KEY, 120_000) == b"1" and 0 < int(call("PTTL", BINARY_KEY)) <= 120_000
        assert call("SET", "long", b"a" * 4100) == b"OK" and len(call("GETRANGE", "long", 0, 4096)) == 4097
        assert call("SET", "empty", "") == b"OK" and call("TYPE", "empty") == b"string"
        assert call("GETRANGE", "empty", 0, 4096) == b""

        cursor, keys, empty_nonfinal = b"0", [], 0
        for _ in range(128):
            reply = call("SCAN", cursor, "MATCH", "ds:fixture:bin:*", "COUNT", 50).split(b"\n")
            cursor = reply[0]
            assert cursor.isdigit()
            keys.extend(item for item in reply[1:] if item)
            empty_nonfinal += cursor != b"0" and not any(reply[1:])
            if cursor == b"0":
                break
        assert cursor == b"0" and set(keys) == {BINARY_KEY} and empty_nonfinal > 0

        for user, grants in (("listonly", ["+scan", "+type", "+pttl"]), ("readonly", ["+getrange"])):
            assert call("ACL", "SETUSER", user, "on", "nopass", "~*", *grants) == b"OK"
        assert call("TYPE", BINARY_KEY, user="listonly") == b"string"
        assert b"NOPERM" in call("GETRANGE", BINARY_KEY, 0, 4096, user="listonly")
        assert b"NOPERM" in call("SCAN", "0", "COUNT", "50", user="readonly")
        assert call("GETRANGE", BINARY_KEY, 0, 4096, user="readonly") == BINARY_VALUE
        assert call("DEL", BINARY_KEY) == b"1"
        assert call("TYPE", BINARY_KEY) == b"none" and call("PTTL", BINARY_KEY) == b"-2"
        assert call("HSET", BINARY_KEY, "id", "42") == b"1" and call("TYPE", BINARY_KEY) == b"hash"
        assert b"WRONGTYPE" in call("GETRANGE", BINARY_KEY, 0, 4096)
        print(f"{engine} {version}: binary identity, 4097-byte lookahead, TTL observations, missing/changed "
              f"type and separate SCAN/value ACLs passed. {empty_nonfinal} empty nonfinal filtered batches.", flush=True)
    finally:
        subprocess.run(["docker", "stop", "-t", "2", name], check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    for service in ("redis", "valkey"):
        check_engine(service)
