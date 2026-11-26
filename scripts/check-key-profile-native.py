"""Exercise saved native profiles against isolated, verified-TLS standalone Redis and Valkey."""

import argparse
from collections import Counter
import hashlib
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import tempfile
import time

from fixtures.key_browser import REPO, native_test, start


ADDITIONAL = {
    "redis": "redis:8.2@sha256:b0b01167ff47bc3868e56a967895a26be4230891a1f42a78ab61cdd227accc8d",
    "valkey": "valkey/valkey:9-alpine@sha256:3ad5a213cb1bc2fd4a113c89b6248a88655a6bf1dda69519d04e03cd3e3d2742",
}
CASES = (
    "test-zero", "test-three", "verified-three", "noinfo-three", "select-denied",
    "out-of-range", "invalid-index", "wrong-engine", "wrong-password",
    "wrong-ca", "wrong-host", "public-roots",
)


def prepare(fixture, admin):
    for user in ("reader", "noinfo"):
        assert admin("ACL", "SETUSER", "ds_" + user, "+select") == b"OK"
    for role, grants in (("probe_zero", []), ("probe_three", ["+select"])):
        # The native profile accepts these password bytes exactly, including
        # the trailing CRLF. Store only the hash in the disposable server.
        password = b"\0\xff " + secrets.token_bytes(28) + b"\r\n"
        with os.fdopen(os.open(fixture.root / role, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as out:
            out.write(password)
        assert admin("ACL", "SETUSER", "ds_" + role, "reset", "on",
                     "#" + hashlib.sha256(password).hexdigest(), "-@all", "+info", *grants) == b"OK"
    shared = b"profile:logical:\x00\xff"
    assert admin("SET", shared, b"\x00\xffzero\r\n") == b"OK"
    assert admin("SELECT", 3) == b"OK"
    assert admin("SET", shared, b"\x00\xffthree\r\n") == b"OK"
    assert admin("SET", "profile:only:3", "present") == b"OK"
    assert admin("DBSIZE") == 2
    shutil.copyfile(fixture.root / "ca.crt", fixture.root / "profile-ca.pem")


def counts(admin):
    result = Counter()
    for line in admin("INFO", "commandstats").splitlines():
        if line.startswith(b"cmdstat_"):
            label, _, columns = line.removeprefix(b"cmdstat_").partition(b":")
            fields = dict(field.split(b"=", 1) for field in columns.split(b","))
            # ACL rejections precede execution and do not increment calls.
            result[label.decode("ascii")] = int(fields[b"calls"]) + int(fields[b"rejected_calls"])
    return result


def exercise(fixture, executable):
    with fixture.admin_session() as admin:
        prepare(fixture, admin)
        for case in CASES:
            settings = {
                **os.environ, "DS_PROFILE_ENGINE": fixture.engine, "DS_PROFILE_VERSION": fixture.version,
                "DS_PROFILE_ROOT": str(fixture.root), "DS_PROFILE_PORT": str(fixture.port), "DS_PROFILE_CASE": case,
                # Every data-plane value comes from the explicit profile. Public-roots
                # must fail even though the launcher could trust the fixture CA file.
                "DS_KEY_HOST": "unusable.invalid", "DS_KEY_PORT": "0", "DS_KEY_USERNAME": "unusable",
                "DS_KEY_PASSWORD_FILE": str(fixture.root / "absent"),
                "DS_KEY_CA_FILE": str(fixture.root / ("profile-ca.pem" if case == "verified-three" else "ca.crt")),
            }
            before = counts(admin)
            process = subprocess.run(
                [executable, "--ignored", "--exact", "native_saved_key_profile"],
                cwd=REPO, env=settings, capture_output=True, timeout=35,
            )
            if process.returncode:
                raise RuntimeError(f"Native saved profile {case} failed\n"
                                   + (process.stdout + process.stderr)[-2000:].decode(errors="replace"))
            # Use the same independent admin socket across both readings.
            # Subtract this observer's INFO command to isolate the driver.
            changes = counts(admin) - before
            changes["info"] -= 1
            if case in ("test-zero", "test-three"):
                assert +changes == Counter(auth=1, info=1, select=int(case == "test-three")), (case, changes)
            elif case in ("verified-three", "noinfo-three"):
                sockets = 4 if case == "verified-three" else 2
                assert changes["scan"] >= 2, (case, changes)
                assert +changes == Counter(auth=sockets, info=sockets, select=sockets, scan=changes["scan"],
                                           type=2, pttl=2, getrange=2), (case, changes)
            elif case in ("invalid-index", "wrong-ca", "wrong-host", "public-roots"):
                assert not +changes, (case, changes)
            elif case == "wrong-engine":
                assert +changes == Counter(auth=1, select=1, info=1), (case, changes)
            elif case == "wrong-password":
                assert +changes == Counter(auth=1), (case, changes)
            else:
                assert +changes == Counter(auth=1, select=1), (case, changes)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=("redis", "valkey"), help="Run one engine; default runs all four versions.")
    parser.add_argument("--image", help="Official digest-pinned custom version for --engine.")
    options = parser.parse_args()
    if options.image and not options.engine:
        parser.error("--image requires --engine")
    cases = [(options.engine, options.image)] if options.engine else [
        (engine, image) for engine in ADDITIONAL for image in (None, ADDITIONAL[engine])
    ]
    executable = native_test("saved_profile")
    for engine, image in cases:
        started = time.monotonic()
        with tempfile.TemporaryDirectory(prefix="datastratum-saved-key-") as directory:
            with start(Path(directory), engine, image=image) as fixture:
                exercise(fixture, executable)
                print(f"{engine} {fixture.version} passed {len(CASES)} native saved-profile cases "
                      f"in {time.monotonic() - started:.2f}s.", flush=True)


if __name__ == "__main__":
    main()
