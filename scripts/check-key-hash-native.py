"""Exercise the production hash reader against four standalone TLS Redis and Valkey versions."""

import argparse
from contextlib import nullcontext
import hashlib
import importlib.util
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

from fixtures.key_browser import REPO, native_test, start

KEY = b"ds:hash:\x00\xff"
FIELD = b"sku:\x00\xff"
VALUE = b"\x00\xffA\r\n"
ADDITIONAL = {
    "redis": "redis:8.2@sha256:b0b01167ff47bc3868e56a967895a26be4230891a1f42a78ab61cdd227accc8d",
    "valkey": "valkey/valkey:9-alpine@sha256:3ad5a213cb1bc2fd4a113c89b6248a88655a6bf1dda69519d04e03cd3e3d2742",
}
CASES = (
    "values", "oversize", "entry-limit", "field-limit", "byte-limit", "read-denied",
    "scan-denied", "deleted-field", "deleted-parent", "changed-type",
)
RACES = {"deleted-field", "deleted-parent", "changed-type"}


def moved_endpoint(fixture, spare):
    # The key-browser TLS relay selects a second real server on the next
    # authenticated socket, keeping the endpoint, CA and account identical.
    script = Path(__file__).with_name("check-key-browser-native.py")
    spec = importlib.util.spec_from_file_location("hash_fixture_endpoint", script)
    runner = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(runner)
    return runner.observed_connection(fixture, "moved-endpoint", spare)


def seed(admin):
    assert admin("CONFIG", "SET", "hash-max-listpack-value", 8192) == b"OK"
    assert admin("CONFIG", "SET", "hash-max-listpack-entries", 512) == b"OK"
    assert admin("SELECT", 0) == b"OK"
    admin("HSET", KEY, FIELD, b"DB zero")
    assert admin("SELECT", 3) == b"OK"
    admin("HSET", "field-limit", "000", "ok", b"q" * 4097, "off limits", "later", "not reached")
    for key, count, length in (("entry-limit", 257, 3), ("byte-limit", 33, 4096), ("ds:hash:many", 1100, 4)):
        pairs = []
        for i in range(count):
            field = f"{i:03}".encode().ljust(length, b"z")
            pairs.extend([field, b"ok"])
        assert admin("HSET", key, *pairs) == count


def fill_key(admin):
    admin("DEL", KEY)
    assert admin("HSET", KEY, FIELD, VALUE, b"", b"", b"max", b"\xa1" * 4096,
                 b"large", b"x" * 4097, b"gone", b"earlier") == 5


def calls(admin):
    # Count both executed and ACL-rejected commands. Redis/Valkey expose
    # failed executions in 'calls', ACL rejections separately.
    info = admin("INFO", "commandstats")
    totals = {}
    for command, executed, denied in re.findall(
        rb"(?m)^cmdstat_(\w+):calls=(\d+),[^\n]*?rejected_calls=(\d+)", info
    ):
        totals[command.decode()] = int(executed) + int(denied)
    return totals


def check_counts(before, after, case, shared):
    scans, reads = {
        "values": (2, 5),
        "oversize": (1 if shared else 2, 2),
        "entry-limit": (1, int(not shared)),
        "byte-limit": (1, int(not shared)),
        "field-limit": (1, int(not shared)),
        "read-denied": (2, 1),
        "scan-denied": (1, 1),
        "deleted-field": (1, 1),
        "deleted-parent": (1, 1),
        "changed-type": (2, 1),
        "new-server-read": (0, 0),
        "new-server-scan": (0, 0),
    }[case]
    for cmd, expected in {"hscan": scans, "hget": reads, **dict.fromkeys(
        ("hgetall", "hkeys", "hvals", "hlen", "hstrlen", "type", "pttl", "httl", "hpttl"), 0
    )}.items():
        actual = after.get(cmd, 0) - before.get(cmd, 0)
        assert actual == expected, f"{case}: expected {expected} {cmd}, observed {actual}"


def run_case(executable, fixture, admin, case, role, spare=None):
    fill_key(admin)
    assert admin("ACL", "SETUSER", "ds_" + role, "+select", "+hget", "+hscan") == b"OK"
    if case == "read-denied":
        assert admin("ACL", "SETUSER", "ds_" + role, "-hget") == b"OK"
    if case == "scan-denied":
        assert admin("ACL", "SETUSER", "ds_" + role, "-hscan") == b"OK"
    for flag in ("scanned", "changed"):
        (fixture.root / flag).unlink(missing_ok=True)
    before = calls(admin)
    with moved_endpoint(fixture, spare) if spare else nullcontext(fixture.port) as port:
        env = {**os.environ, "DS_HASH_ROOT": str(fixture.root), "DS_HASH_CASE": case,
               "DS_HASH_PORT": str(port), "DS_HASH_ENGINE": fixture.engine, "DS_HASH_USER": role}
        with subprocess.Popen([executable, "--ignored", "--exact", "native_hash_fields"],
                              cwd=REPO, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
            try:
                if case in RACES:
                    deadline = time.monotonic() + 12
                    while not (fixture.root / "scanned").is_file():
                        if process.poll() is not None or time.monotonic() > deadline:
                            raise RuntimeError("The hash fixture did not reach its completed scan")
                        time.sleep(0.01)
                    if case == "deleted-field":
                        assert admin("HDEL", KEY, "gone") == 1
                    elif case == "deleted-parent":
                        assert admin("DEL", KEY) == 1
                    else:
                        assert admin("SET", KEY, "now a string") == b"OK"
                    (fixture.root / "changed").touch()
                output, _ = process.communicate(timeout=25)
            finally:
                if process.poll() is None:
                    process.kill()
            if process.returncode:
                raise RuntimeError(f"{fixture.engine} {case} ({role}) failed\n" + output[-2000:].decode(errors="replace"))
    check_counts(before, calls(admin), case, role == "noinfo")


def exercise(executable, fixture, spare):
    with fixture.admin_session() as admin:
        seed(admin)
        for role in ("reader", "noinfo"):
            for case in CASES:
                run_case(executable, fixture, admin, case, role)
        password = (fixture.root / "reader").read_bytes().removesuffix(b"\n")
        assert spare.admin("ACL", "SETUSER", "ds_reader", "resetpass",
                           "#" + hashlib.sha256(password).hexdigest(), "+select", "+hget", "+hscan") == b"OK"
        with spare.admin_session() as replacement:
            before = calls(replacement)
            for case in ("new-server-scan", "new-server-read"):
                run_case(executable, fixture, admin, case, "reader", spare)
            check_counts(before, calls(replacement), "new-server-scan", False)
        assert admin("SELECT", 0) == b"OK" and admin("HGET", KEY, FIELD) == b"DB zero"
    print(f"{fixture.engine} {fixture.version}: {len(CASES) * 2 + 2} native hash cases passed "
          "(saved DB 3; exact ACL, scan and read counts; distinct replacement server).", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=tuple(ADDITIONAL), help="Only run the baseline and additional version of this engine")
    args = parser.parse_args()
    binary = native_test("hash_fields")
    for engine in [args.engine] if args.engine else ADDITIONAL:
        for image in (None, ADDITIONAL[engine]):
            with tempfile.TemporaryDirectory(prefix="ds-hash-reader-") as here, tempfile.TemporaryDirectory(prefix="ds-hash-spare-") as other:
                with start(Path(here), engine, image=image) as primary, start(Path(other), engine, image=primary.image) as replacement:
                    exercise(binary, primary, replacement)
