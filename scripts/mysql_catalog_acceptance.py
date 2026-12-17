"""Drive the MySQL/MariaDB catalog through an actual macOS DMG or Debian desktop package."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import plistlib
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import UUID, uuid4

from debian_mysql_profile_acceptance import GUEST_IMAGE, ROOT, SMOKE
from fixtures.mysql_catalog import QUOTED, reads, remove_gone, seed
from fixtures.mysql_profile import DATABASE, USER, start
from mac_mongo_acceptance import package_executable


def steps(engine):
    integer = "int" if engine == "mysql" else "int(11)"
    unsigned = "bigint unsigned" if engine == "mysql" else "bigint(20) unsigned"
    sample = [
        [1, "id", integer, "No", 1], [2, "unsigned_value", unsigned, "No", None],
        [3, "exact_value", "decimal(38,18)", "No", None], [4, "binary_value", "varbinary(8)", "Yes", None],
        [5, "local_time", "datetime(6)", "No", None], [6, "notes", "varchar(40)", "Yes", None],
    ]
    def wide(n):
        return [n, f"field_{n:02d}", integer, "Yes", None]

    return [
        ["text", "Session open"], ["checkpoint", "connected"],
        ["press", "Browse objects"], ["text", "25 objects · Page 1"], ["text", "Select an object"],
        ["present", "Inspect table CaseTwin"], ["present", "Inspect table caseTwin"],
        ["present", "Inspect table " + QUOTED], ["absent", "Inspect table other_schema_only"], ["checkpoint", "listed"],
        ["press", "Inspect table fixture_type_samples"], ["text", "6 visible columns · Page 1"],
        ["text", "BASE TABLE"], ["text", "InnoDB"], ["rows", "fixture_type_samples", 6, sample],
        ["screenshot", "catalog"], ["checkpoint", "sample"],
        ["tab", "Connection"], ["text", "Session open"], ["press", "Browse objects"],
        ["rows", "fixture_type_samples", 6, sample], ["checkpoint", "cached"],
        ["press", "Next objects"], ["text", "2 objects · Page 2"], ["text", "Select an object"],
        ["present", "Inspect table page_17"], ["present", "Inspect table page_18"], ["absent", "Inspect table fixture_type_samples"],
        ["press", "Previous objects"], ["text", "25 objects · Page 1"], ["text", "Select an object"], ["checkpoint", "paged"],
        ["press", "Inspect view fixture_view"], ["text", "VIEW"], ["text", "Not reported"], ["text", "2 visible columns · Page 1"],
        ["rows", "fixture_view", 2, [[2, "notes", "varchar(40)", "Yes", None]]],
        ["press", "Inspect table fixture_composite"], ["rows", "fixture_composite", 3, [
            [1, "first_part", integer, "No", 2], [2, "second_part", integer, "No", 1], [3, "public_note", "varchar(40)", "Yes", None]
        ]],
        ["open-spaced"], ["heading", "fixture  tag"],
        ["rows", "fixture  tag", 2, [[2, "field  label", "enum('x  y')", "Yes", None]]],
        ["screenshot", "identifiers"], ["checkpoint", "structures"],
        ["press", "Inspect table fixture_wide"], ["text", "50 visible columns · Page 1"],
        ["rows", "fixture_wide", 50, [wide(1), wide(50)]],
        ["press", "Next columns"], ["text", "3 visible columns · Page 2"],
        ["rows", "fixture_wide", 3, [wide(51), wide(52), wide(53)]],
        ["press", "Previous columns"], ["text", "50 visible columns · Page 1"],
        ["rows", "fixture_wide", 50, [wide(1), wide(50)]], ["checkpoint", "wide"],
        ["press", "Refresh catalog"], ["text", "Select an object"], ["absent", "Column structure of fixture_wide"],
        ["press", "Inspect table fixture_large"], ["text", "Column definition exceeds the limit"], ["checkpoint", "drop-listed"],
        ["press", "Inspect table fixture_gone"], ["text", "Object no longer visible"],
        ["press", "Reload objects"], ["text", "Select an object"], ["text", "25 objects · Page 1"],
        ["absent", "Inspect table fixture_gone"], ["checkpoint", "reloaded"],
        ["tab", "Connection"], ["press", "Connection profile"], ["press", "Disconnect"],
        ["text", "Session disconnected"], ["checkpoint", "disconnected"],
    ]


# Each explicit production page read makes one prepared metadata query on the saved connection.
PHASES = [
    ("connected", ""), ("listed", "o"), ("sample", "c"), ("cached", ""), ("paged", "oo"),
    ("structures", "ccc"), ("wide", "ccc"), ("drop-listed", "oc"), ("reloaded", "co"), ("disconnected", ""),
]
STATES = ["completed"] * 11 + ["failed", "failed", "completed"]


def server_checks(fixture, bridge, child):
    expected = []
    for phase, new in PHASES:
        deadline = time.monotonic() + 140
        while not (bridge / (phase + ".request")).is_file():
            if child.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("The packaged catalog did not reach " + phase + "; metadata reads " + repr(reads(fixture)))
            time.sleep(.1)
        expected.extend("objects" if kind == "o" else "columns" for kind in new)
        identity = fixture.observations()
        observed = reads(fixture)
        if not identity or [kind for _, kind in observed] != expected or any(thread != identity[-1] for thread, _ in observed):
            raise RuntimeError(f"{phase}: expected {expected!r} on the selected server session, got {observed!r}")
        if fixture.sessions() != ([] if phase == "disconnected" else [identity[-1]]):
            raise RuntimeError("Unexpected number or owner of live profile connections at " + phase)
        if phase == "connected" and (len(identity) < 2 or len(set(identity)) != len(identity)):
            raise RuntimeError("Test and saved-session connection did not use distinct server threads")
        if phase == "drop-listed":
            remove_gone(fixture)
        (bridge / (phase + ".ok")).touch()
        print(f"{phase}: {len(observed)} scoped metadata reads.", flush=True)
    [other] = fixture._admin(
        "SELECT COUNT(*) FROM mysql.general_log WHERE command_type IN ('Query','Prepare','Execute') "
        f"AND SUBSTRING_INDEX(user_host,'[',1)='{USER}' "
        "AND BINARY argument <> BINARY 'SELECT VERSION(), @@version_comment, DATABASE()' "
        "AND LOCATE('/* datastratum_catalog_objects */',argument)=0 AND LOCATE('/* datastratum_catalog_columns */',argument)=0"
    )
    if other != "0":
        raise RuntimeError("The catalog account executed SQL outside the identity and metadata reads")


def private_receipts(state, fixture):
    with sqlite3.connect((state / "profiles.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        saved, = db.execute("SELECT id,revision,engine,db_name,username FROM server_profile").fetchall()
    if saved[1:] != (1, fixture.engine, DATABASE, USER):
        raise RuntimeError("The saved catalog target, account, engine or revision changed during the proof")
    owner = saved[:2]
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as db:
        rows = db.execute("SELECT id,connection_id,revision,session_id,actor,action,state FROM operation ORDER BY rowid").fetchall()
    if ([r[6] for r in rows] != STATES or len({r[0] for r in rows}) != len(rows) or len({r[3] for r in rows}) != 1
            or any(r[1:3] != owner or r[4:6] != ("desktop", "metadata") for r in rows)):
        raise RuntimeError("Unexpected local metadata operations, target, session, or terminal outcome: " +
                           repr([(r[4], r[5], r[6]) for r in rows]))
    for row in rows:
        for index in (0, 1, 3):
            UUID(row[index])
    history = state / "query-history.sqlite"
    if history.is_file():
        with sqlite3.connect(history.as_uri() + "?mode=ro", uri=True) as db:
            if db.execute("SELECT COUNT(*) FROM entry").fetchone()[0]:
                raise RuntimeError("Metadata browsing recorded a statement in SQL history")
    leases = state / "activity.sqlite.sessions"
    if leases.exists() and any(item.name != "registry.lock" for item in leases.iterdir()):
        raise RuntimeError("A local workbench session lease remained after Disconnect")
    secret = (fixture.root / "reader").read_bytes().rstrip(b"\n")
    for file in state.rglob("*"):
        if file.is_file():
            data = file.read_bytes()
            if secret in data:
                raise RuntimeError("The password appeared in application state")
            if file.name.startswith("activity.sqlite") and any(x.encode() in data for x in
                    (USER, DATABASE, "fixture_type_samples", "unsigned_value", "decimal(38,18)",
                     "fixture_gone", "field  label", "enum('x  y')", "127.0.0.1")):
                raise RuntimeError("The activity journal contained a database identifier, definition or endpoint")


def debian(package, fixture, bridge, *, workflow="catalog", observe=server_checks, user=USER):
    if workflow not in ("catalog", "sql", "table"):
        raise ValueError("Unknown relational desktop proof")
    name = f"ds-mysql-{workflow}-ui-" + uuid4().hex
    command = ["docker", "run", "--rm", "--init", "--pull=never", "-i", "--name", name, "--platform", "linux/amd64",
               "--label", f"org.datastratum.test=mysql-{workflow}-ui", "--user", "smoketest", "--network", "container:" + fixture.container,
               "--shm-size=256m", "--mount", f"type=bind,src={bridge},dst=/capture"]
    mounts = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt")]
    for script in ("mysql-catalog-deb.sh", "mysql-catalog-ui.py", "mysql-profile-ui.py", "profile-ui.py", "mongo-profile-ui.py", "mongo-ui.py"):
        mounts.append((SMOKE / script, script))
    if workflow != "catalog":
        script = f"mysql-{workflow}-ui.py"
        mounts.append((SMOKE / script, script))
    for source, dest in mounts:
        command.extend(["--mount", f"type=bind,src={source},dst=/proof/{dest},readonly"])
    command.extend([GUEST_IMAGE, "timeout", "--kill-after=5s", "430s", "bash", "/proof/mysql-catalog-deb.sh",
                    fixture.engine, fixture.version, fixture.comment, user, DATABASE, workflow])
    with (fixture.root / "reader").open("rb") as secret:
        child = subprocess.Popen(command, cwd=ROOT, stdin=secret)
    try:
        observe(fixture, bridge, child)
        if child.wait(timeout=35):
            raise RuntimeError("The Debian GUI or state capture failed")
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            subprocess.run(["docker", "stop", "-t", "1", name], capture_output=True, timeout=20)
            child.wait(timeout=20)
    return bridge / "state"


def macos(executable, fixture, bridge, *, workflow="catalog", observe=server_checks, before_restart=reads, user=USER):
    if workflow not in ("catalog", "sql", "table"):
        raise ValueError("Unknown relational desktop proof")
    info = Path("/System/Library/Frameworks/WebKit.framework/Resources/Info.plist")
    with info.open("rb") as source:
        webkit = plistlib.load(source)["CFBundleVersion"]
    print(f"macOS {platform.mac_ver()[0]} {platform.machine()}, system WebKit {webkit}", flush=True)
    state = fixture.root / "desktop"
    selected = fixture.root / "selected-fixture.pem"
    pem = (fixture.root / "ca.crt").read_bytes()
    selected.write_bytes(pem)
    env = {**os.environ, "DATASTRATUM_STATE_DIR": str(state),
           "DS_PROOF_FAMILY": {"mysql":"MySQL", "mariadb":"MariaDB"}[fixture.engine],
           "DS_PROOF_VERSION": fixture.version, "DS_PROOF_COMMENT": fixture.comment, "DS_PROOF_PORT": str(fixture.port),
           "DS_PROOF_PASSWORD_FILE": str(fixture.root / "reader"), "DS_PROOF_CA_SOURCE": str(selected),
           "DS_PROOF_SQL_USER": user,
           "DS_PROOF_CA_DIGEST": hashlib.sha256(pem).hexdigest(), "DS_PROOF_CATALOG_DIRECTORY": str(bridge)}
    runner = ["bash", "scripts/macos-sql-ui.sh", str(executable)]
    subprocess.run([*runner, "--mysql-profile-create"], cwd=ROOT, env=env, check=True, timeout=215)
    if before_restart(fixture) or fixture.sessions(user):
        raise RuntimeError("The first ordinary profile workflow executed a user operation or left a connection before restart")
    selected.rename(fixture.root / "moved-ca.pem")
    child = subprocess.Popen([*runner, f"--mysql-{workflow}", "--screenshot", str(bridge / (workflow + ".png"))], cwd=ROOT, env=env)
    try:
        observe(fixture, bridge, child)
        if child.wait(timeout=45):
            raise RuntimeError("The macOS package acceptance failed")
    finally:
        if child.poll() is None:
            (bridge / "abort").touch()
            try:
                child.wait(timeout=55)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.wait(timeout=10)
    return state


def exercise(package, fixture, capture, identifiers):
    seed(fixture)
    # Keep both page boundaries while making visually similar quoted names independently selectable.
    fixture._admin(f"USE {DATABASE}; RENAME TABLE page_01 TO `fixture tag`, page_02 TO `fixture  tag`; "
                   "ALTER TABLE `fixture  tag` ADD COLUMN `field  label` ENUM('x  y')")
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    (bridge / "steps.json").write_text(json.dumps(steps(fixture.engine)), encoding="utf-8")
    if package.suffix == ".deb":
        bridge.chmod(0o777)  # The guest's unprivileged UID shares only this directory under the 0700 fixture root.
        state = debian(package, fixture, bridge)
    else:
        with package_executable(package) as executable:
            state = macos(executable, fixture, bridge)
    private_receipts(state, fixture)
    for destination, filename in ((capture, "catalog.png"), (identifiers, "identifiers.png")):
        if not destination:
            continue
        screenshot = bridge / filename
        if not screenshot.is_file() or screenshot.stat().st_size < 5000:
            raise RuntimeError("No native catalog screenshot was recorded")
        shutil.copyfile(screenshot, destination)
    print(f"{fixture.engine} {fixture.version}: {len(STATES)} journaled metadata reads on the one saved lease; "
          "all database sessions closed.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--engine", choices=("mysql", "mariadb"), required=True)
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--identifier-screenshot", type=Path, help="Optionally retain the space-distinct identifier check")
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    capture = args.screenshot.resolve() if args.screenshot else None
    identifiers = args.identifier_screenshot.resolve() if args.identifier_screenshot else None
    app_executable = package.name == "datastratum-desktop" and package.parents[2].name == "DataStratum.app"
    if (package.suffix not in (".deb", ".dmg") and not app_executable
            or any(path.suffix != ".png" or not path.parent.is_dir() for path in (capture,identifiers) if path)):
        parser.error("Supply a Debian package, macOS DMG or DataStratum.app executable and an optional PNG in an existing directory")
    digest = hashlib.sha256(package.read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory(prefix="datastratum-native-sql-catalog-") as tmpdir, start(Path(tmpdir), args.engine) as f:
        exercise(package, f, capture, identifiers)
    if hashlib.sha256(package.read_bytes()).hexdigest() != digest:
        raise RuntimeError("The tested package changed during the acceptance run")
    print(("Application executable" if app_executable else "Package") + " SHA-256 " + digest)
