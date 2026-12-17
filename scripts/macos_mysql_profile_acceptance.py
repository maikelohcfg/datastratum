"""Exercise a saved TLS profile through two normal launches of the packaged Mac application."""
import argparse
import hashlib
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile

from fixtures.mongo_browse import REPO
from fixtures.mysql_profile import DATABASE, USER, start
from mac_mongo_acceptance import package_executable


def exercise(executable, fixture, capture):
    state = fixture.root / "desktop"
    selected = fixture.root / "selected-fixture.pem"
    pem = (fixture.root / "ca.crt").read_bytes()
    selected.write_bytes(pem)
    digest = hashlib.sha256(pem).hexdigest()
    family = {"mysql": "MySQL", "mariadb": "MariaDB"}[fixture.engine]
    env = {**os.environ, "DATASTRATUM_STATE_DIR": str(state), "DS_PROOF_FAMILY": family,
           "DS_PROOF_VERSION": fixture.version, "DS_PROOF_COMMENT": fixture.comment,
           "DS_PROOF_PORT": str(fixture.port), "DS_PROOF_PASSWORD_FILE": str(fixture.root / "reader"),
           "DS_PROOF_CA_DIGEST": digest, "DS_PROOF_CA_SOURCE": str(selected)}
    for launch, mode in enumerate(("--mysql-profile-create", "--mysql-profile-reopen"), start=1):
        cmd = ["bash", "scripts/macos-sql-ui.sh", str(executable), mode]
        if capture and launch == 1:
            cmd.extend(["--screenshot", str(capture)])
        subprocess.run(cmd, cwd=REPO, env=env, timeout=215, check=True)
        observed = fixture.observations()
        assert len(observed) == 2 * launch and len(set(observed)) == len(observed)
        assert not fixture.sessions()
        with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as db:
            row, = db.execute("SELECT s.revision,s.engine,s.db_name,s.storage,s.native_ref,"
                              "d.ca_sha256,d.ca_pem FROM server_profile s JOIN direct_profile d ON s.id=d.profile_id")
            assert row == (1, fixture.engine, DATABASE, "session", None, digest, pem)
        if launch == 1:
            selected.rename(fixture.root / "moved-ca.pem")
    password = (fixture.root / "reader").read_bytes().rstrip(b"\n")
    for path in state.rglob("*"):
        if path.is_file():
            data = path.read_bytes()
            assert password not in data
            if path.name.startswith("activity.sqlite"):
                assert all(x.encode() not in data for x in [DATABASE, USER, fixture.comment, "127.0.0.1"])
    print(f"{family} {fixture.version}: two ordinary launches, four distinct TLS connections, zero remaining fixture sessions, retained CA and explicit credential re-entry.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot-dir", type=Path)
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    with package_executable(package) as exe:
        for family in ("mysql", "mariadb"):
            with tempfile.TemporaryDirectory(prefix="datastratum-macos-db-") as directory, start(Path(directory),family) as fixture:
                exercise(exe, fixture, (args.screenshot_dir / (family + "-connected.png")).resolve() if args.screenshot_dir else None)
    print("DMG SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest())
