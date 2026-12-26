"""Exercise MySQL or MariaDB saved profiles in the real Debian desktop package."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
from uuid import uuid4

from fixtures.mysql_profile import DATABASE, DENIED_DB, MISSING_DB, USER, start


ROOT = Path(__file__).resolve().parents[1]
SMOKE = ROOT / "infrastructure/linux-smoke"
GUEST_IMAGE = "datastratum-linux-smoke-env:1.96.1-amd64"


def guest(package, fixture, bridge, name):
    mounts = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt"),
              (fixture.root / "unrelated.crt", "unrelated.crt")]
    for script in ("mysql-profile-deb.sh", "mysql-profile-ui.py", "profile-ui.py", "mongo-profile-ui.py", "mongo-ui.py"):
        mounts.append((SMOKE / script, script))
    command = ["docker", "run", "--rm", "--init", "--pull=never", "-i", "--name", name, "--platform", "linux/amd64",
               "--label", "org.datastratum.test=mysql-profile-ui", "--user", "smoketest", "--network",
               "container:" + fixture.container, "--shm-size=256m", "--mount", f"type=bind,src={bridge},dst=/capture"]
    for source, dest in mounts:
        command.extend(["--mount", f"type=bind,src={source},dst=/proof/{dest},readonly"])
    return [*command, GUEST_IMAGE, "timeout", "--kill-after=5s", "540s", "bash", "/proof/mysql-profile-deb.sh",
            fixture.engine, fixture.version, fixture.comment, USER, DATABASE, DENIED_DB, MISSING_DB]


def check_server(fixture, bridge, child):
    # Each explicit identity observation must use a new authenticated native connection.
    # TLS/auth/selection failures occur before the identity observation. A stale revision stays local.
    phases = [
        ("mismatch", 1, False), ("failed-checks", 1, False), ("tested", 2, False), ("saved", 2, False),
        ("connected", 3, True), ("disconnected", 3, False), ("stale", 3, False),
        ("reconnected", 4, True), ("closed", 4, False),
    ]
    seen = []
    for phase, expected_queries, opened in phases:
        deadline = time.monotonic() + 225
        while not (bridge / (phase + ".request")).is_file():
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError(f"The packaged desktop did not reach {phase}. "
                                   f"Server identity reads: {fixture.observations()}; active connections: {fixture.sessions()}.")
            time.sleep(.1)
        deadline = time.monotonic() + 6
        while True:
            observations = fixture.observations()
            active = fixture.sessions()
            if (len(observations) == expected_queries and len(set(observations)) == expected_queries and
                    observations[:len(seen)] == seen and active == ([observations[-1]] if opened else [])):
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{phase}: expected {expected_queries} distinct identity reads and "
                                   f"{int(opened)} live profile session(s), got {observations!r} / {active!r}")
            time.sleep(.1)
        seen = observations
        (bridge / (phase + ".ok")).touch()
        print(f"{fixture.engine} {phase}: {len(seen)} identity reads on distinct server threads, "
              f"{len(active)} active profile connection(s).", flush=True)
    check_statements(fixture, seen)


def check_statements(fixture, threads):
    # Compare exact statement digests on their original threads without bringing
    # any SQL text out of the server. A second discovery or any data read fails.
    charset = "SET NAMES utf8mb4;"
    verify = "SELECT @@session.character_set_client, @@session.character_set_connection, @@session.character_set_results"
    # MariaDB records the combined command. MySQL logs the two parts separately.
    setup = [charset, verify] if fixture.engine == "mysql" else [charset + " " + verify]
    marker = "server_uuid" if fixture.engine == "mysql" else "server_uid"
    authority = f"SELECT CURRENT_USER(),CAST(CURRENT_ROLE() AS CHAR),DATABASE(),@@global.{marker},CONNECTION_ID()"
    databases = """SELECT CAST(SCHEMA_NAME AS BINARY)
FROM information_schema.SCHEMATA
WHERE CAST(SCHEMA_NAME AS BINARY) > CAST(? AS BINARY)
ORDER BY CAST(SCHEMA_NAME AS BINARY)
LIMIT 41"""
    objects = """SELECT /* datastratum_catalog_objects */
       CAST(t.TABLE_NAME AS BINARY), CAST(t.TABLE_TYPE AS BINARY), CAST(t.ENGINE AS BINARY)
FROM information_schema.TABLES AS t
WHERE t.TABLE_SCHEMA = ? AND CAST(t.TABLE_SCHEMA AS BINARY) = CAST(? AS BINARY)
  AND t.TABLE_TYPE IN ('BASE TABLE', 'VIEW')
  AND LOCATE(LOWER(?), LOWER(t.TABLE_NAME)) > 0
  AND CAST(t.TABLE_NAME AS BINARY) > CAST(? AS BINARY)
ORDER BY CAST(t.TABLE_NAME AS BINARY)
LIMIT 26"""
    expected = []
    for index, thread in enumerate(threads):
        statements = [("Query", sql) for sql in [*setup, "SELECT VERSION(), @@version_comment, DATABASE()"]]
        if index > 0:  # The first Test stops at a family mismatch.
            statements.append(("Query", authority))
        if index >= 2:  # Only Connect and Reconnect open Explorer.
            statements.extend([
                ("Prepare", databases), ("Execute", databases.replace("?", "''")),
                ("Prepare", objects), ("Execute", objects.replace("?", f"'{DATABASE}'", 2).replace("?", "''")),
            ])
        for kind, sql in statements:
            expected.append(f"{thread}\t{kind}\t{hashlib.sha256(sql.encode()).hexdigest()}")
    observed = fixture._admin(
        "SELECT thread_id, command_type, SHA2(argument,256) FROM mysql.general_log "
        "WHERE command_type IN ('Query','Prepare','Execute') "
        f"AND SUBSTRING_INDEX(user_host,'[',1)='{USER}'")
    if sorted(observed) != sorted(expected):
        raise RuntimeError("Expected only session setup, identity and authority checks, and one Explorer load per connection")


def exercise(package, fixture, screenshot):
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    # Only this directory, below the private fixture root, is shared with the guest UID.
    bridge.chmod(0o777)
    if fixture.observations() or fixture.sessions():
        raise RuntimeError("The disposable fixture already had application activity")
    name = "ds-sql-profile-ui-" + uuid4().hex
    with (fixture.root / "reader").open("rb") as secret:
        child = subprocess.Popen(guest(package, fixture, bridge, name), cwd=ROOT, stdin=secret)
    try:
        check_server(fixture, bridge, child)
        if child.wait(timeout=45):
            raise RuntimeError("The desktop profile or private-state checks failed")
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            try:
                child.wait(timeout=12)
            except subprocess.TimeoutExpired:
                subprocess.run(["docker", "stop", "-t", "1", name], capture_output=True, timeout=16)
                child.wait(timeout=15)
    if screenshot:
        image = bridge / "identity.png"
        if not image.is_file() or image.stat().st_size < 5000:
            raise RuntimeError("The native profile identity screenshot is missing")
        shutil.copyfile(image, screenshot)
    print(f"Verified Debian desktop against {fixture.engine} {fixture.version} ({fixture.comment}) on {DATABASE}.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("mysql", "mariadb"), required=True)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    package_path = args.package.resolve(strict=True)
    capture = args.screenshot.resolve() if args.screenshot else None
    if package_path.suffix != ".deb" or capture and (capture.suffix != ".png" or not capture.parent.is_dir()):
        parser.error("Supply a local Debian package and optionally a PNG path in an existing directory")
    digest = hashlib.sha256(package_path.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="datastratum-debian-sql-profile-") as directory:
        with start(Path(directory), args.engine) as fixture:
            exercise(package_path, fixture, capture)
    print("Debian package SHA-256 " + digest)
