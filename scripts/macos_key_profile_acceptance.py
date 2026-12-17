"""Exercise a saved Redis or Valkey profile through two normal launches of a packaged macOS app."""

import argparse
import hashlib
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from fixtures.key_browser import REPO, start
from key_browser_acceptance import calls
from mac_mongo_acceptance import package_executable


def exercise(executable, fixture, capture):
    state = fixture.root / "desktop"
    role = "noinfo" if fixture.engine == "valkey" else "reader"
    assert fixture.admin("ACL", "SETUSER", "ds_" + role, "+select") == b"OK"
    count = calls(fixture, "scan")
    selected = fixture.root / "selected-fixture.pem"
    pem = (fixture.root / "ca.crt").read_bytes()
    selected.write_bytes(pem)
    digest = hashlib.sha256(pem).hexdigest()
    family = {"redis": "Redis", "valkey": "Valkey"}[fixture.engine]
    connect_env = fixture.env(role)
    env = {**os.environ, **connect_env, "DATASTRATUM_STATE_DIR": str(state), "DS_PROOF_KEY_FAMILY": family,
           "DS_PROOF_KEY_VERSION": fixture.version, "DS_PROOF_CA_DIGEST": digest, "DS_PROOF_CA_SOURCE": str(selected)}
    for launch, mode in enumerate(("--key-profile-create", "--key-profile-reopen"), start=1):
        cmd = ["bash", "scripts/macos-sql-ui.sh", str(executable), mode]
        if launch == 1 and capture:
            cmd.extend(["--screenshot", str(capture)])
        subprocess.run(cmd, cwd=REPO, env=env, timeout=220, check=True)
        assert calls(fixture, "scan") == count + launch
        with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as db:
            row, = db.execute("SELECT s.id,s.revision,s.engine,s.db_name,s.storage,s.native_ref,"
                              "d.ca_sha256,d.ca_pem FROM server_profile s JOIN direct_profile d ON s.id=d.profile_id").fetchall()
            assert row[1:] == (1, fixture.engine, "1", "session", None, digest, pem)
        with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as db:
            reads = db.execute("SELECT connection_id,revision,session_id,action,state FROM operation ORDER BY rowid").fetchall()
            assert len({r[2] for r in reads}) == launch
            assert all(r[:2] == row[:2] and r[4] == "completed" for r in reads)
            assert [r[3] for r in reads] == ["key_scan", "key_inspect"] * launch
        if launch == 1:
            selected.rename(fixture.root / "moved-ca.pem")
    password = Path(connect_env["DS_KEY_PASSWORD_FILE"]).read_bytes().removesuffix(b"\n")
    for path in state.rglob("*"):
        if path.is_file():
            data = path.read_bytes()
            assert password not in data
            if path.name.startswith("activity.sqlite"):
                assert all(marker not in data for marker in [b"db-one-only", b"hidden", b"ds_reader", b"ds_noinfo", b"127.0.0.1"])
    print(f"{family} {fixture.version}: two ordinary app launches, retained private CA, DB 1, "
          f"explicit session-only credential re-entry, two scans, two inspections and explicit disconnect passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    capture = args.screenshot.resolve() if args.screenshot else None
    with tempfile.TemporaryDirectory(prefix="datastratum-macos-key-profile-") as root, package_executable(package) as app:
        with start(Path(root), args.engine) as fixture:
            exercise(app, fixture, capture)
    print("DMG SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest())
