"""Run the same read-only aggregation scenario through the macOS and Debian packages."""

import argparse
from collections import Counter
from contextlib import nullcontext
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import time
from uuid import UUID, uuid4

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, HIDDEN, MARKER, READER, REPO, start
from fixtures.mongo_edit import admin
from mac_mongo_acceptance import package_executable


def long(value):
    return {"$numberLong": str(value)}


def field(name):
    return {"$getField": {"field": {"$literal": name}, "input": "$$ROOT"}}


def pipeline(*, grouped=True, matching=None, ascending=False, limit=25):
    stages = []
    if matching is not None:
        key = field("numeric")
        stages.append({"$match": {"$expr": {"$and": [
            {"$eq": [{"$type": key}, "long"]}, {"$eq": [key, {"$literal": long(matching)}]}]}}})
    return [*stages, {"$group": {"_id": field("tag") if grouped else None, "count": {"$sum": long(1)}}},
            {"$sort": {"count": {"$numberInt": "1" if ascending else "-1"}, "_id": {"$numberInt": "1"}}},
            {"$limit": long(limit)}]


def group(key, count):
    return {"_id": key, "count": long(count)}


def scenario():
    initial = pipeline(grouped=False)
    tags = pipeline()
    filtered = pipeline(matching=7)
    limited = pipeline(ascending=True, limit=1)
    empty = pipeline(matching=9007199254740993, ascending=True, limit=1)
    all_tags = [group(None, 4), group("ABC", 1), group("abc", 1)]
    # Each action is performed by native accessibility on the package's own window.
    steps = [
        ["press", "Open activity collection"], ["press", "Aggregation…"], ["text", "Pipeline has not run"],
        ["pipeline", initial], ["checkpoint", "not-run"], ["press", "Run pipeline"], ["groups", [group(None, 6)]],
        ["press", "Edit group"], ["choose", "Group key", "Top-level field"],
        ["fill", "Literal top-level field", "tag"], ["press", "Apply stage"], ["pipeline", tags],
        ["press", "Run pipeline"], ["groups", all_tags], ["select", 1, all_tags[0]], ["screenshot"],
        ["press", "Add match"], ["fill", "Literal top-level field", "numeric"],
        ["fill", "Canonical Extended JSON value", '{"$numberLong":"7"}'], ["press", "Apply stage"],
        ["pipeline", filtered], ["groups", all_tags], ["text", "Draft changed"],
        ["press", "View run pipeline"], ["pipeline", tags], ["press", "Draft"], ["pipeline", filtered],
        ["checkpoint", "draft-changed"], ["press", "Run pipeline"], ["groups", [group("ABC", 1)]],
        ["press", "Edit match"], ["press", "Remove match"], ["press", "Edit sort"],
        ["choose", "Count order", "Ascending"], ["press", "Apply stage"], ["press", "Edit limit"],
        ["fill", "Output group limit", "1"], ["press", "Apply stage"], ["pipeline", limited],
        ["press", "Run pipeline"], ["groups", [group("ABC", 1)]],
        ["press", "Add match"], ["fill", "Literal top-level field", "numeric"],
        ["fill", "Canonical Extended JSON value", '{"$numberLong":"9007199254740993"}'], ["press", "Apply stage"],
        ["pipeline", empty], ["groups", [group("ABC", 1)]], ["checkpoint", "arm-cancel"],
        ["press", "Run pipeline"], ["text", "Running aggregation…"], ["no-groups"],
        ["checkpoint", "active-cancel"], ["press", "Cancel"], ["text", "Cancellation requested…"],
        ["checkpoint", "kill-requested"], ["text", "Run cancelled"], ["no-groups"],
        ["press", "Run pipeline"], ["text", "No groups returned"], ["no-groups"],
        ["checkpoint", "revoke-find"], ["press", "Run pipeline"], ["text", "Aggregation permission denied"],
        ["text", "code 13"], ["no-groups"],
    ]
    return steps, [initial, tags, filtered, limited, empty]


def observed(fixture):
    # Mongosh emits the wire types received by MongoDB. The user, arguments and results stay in this local process.
    raw = admin(fixture, """
const records = database.system.profile.find({"command.aggregate":"activity",allUsers:{$elemMatch:{
  user:conf.login,db:conf.auth}}}).sort({$natural:1}).toArray();
const commands=[];
for (const record of records) {
  if (record.errCode) continue;
  const command=record.command;
  commands.push({pipeline:EJSON.serialize(command.pipeline,{relaxed:false}),collation:command.collation,
    returned:record.nreturned,allowDiskUse:command.allowDiskUse,maxTimeMS:Number(command.maxTimeMS)});
}
print(JSON.stringify(commands));
""", login=READER)
    return json.loads(raw)


def inspect_commands(fixture, pipelines):
    records = observed(fixture)
    if ([row["pipeline"] for row in records] != pipelines
            or any(row.get("collation") != {"locale": "simple"} or row.get("allowDiskUse") is not False
                   or row.get("maxTimeMS") != 20000 for row in records)):
        raise RuntimeError("The server did not receive the expected typed aggregation, simple collation and resource bounds")
    counts = [row.get("returned") for row in records]
    if counts != [1, 3, 1, 1, 0][:len(pipelines)]:
        raise RuntimeError(f"Unexpected result group counts at the server: {counts}")


def inspect_journal(path, fixture, count, expected_profile=None):
    with sqlite3.connect(path.as_uri() + "?mode=ro", uri=True) as journal:
        rows = journal.execute("SELECT id,connection_id,revision,session_id,state FROM operation WHERE actor='desktop' "
                               "AND action='document_aggregate' ORDER BY rowid").fetchall()
        actions = set(journal.execute("SELECT DISTINCT action FROM operation").fetchall())
    if ([row[-1] for row in rows] != ["completed"] * (count - 1) + ["cancelled", "completed", "failed"]
            or not actions <= {("metadata",), ("document_browse",), ("document_aggregate",)}
            or len({row[0] for row in rows}) != len(rows) or len({row[3] for row in rows}) != len(rows)
            or len({row[1:3] for row in rows}) != 1
            or expected_profile is not None and any(row[1:3] != expected_profile for row in rows)):
        raise RuntimeError("The explicit runs did not receive separate operation and session IDs on one target revision")
    for ident, connection, _, session, _ in rows:
        for value in (ident, connection, session):
            UUID(value)
    for file in path.parent.glob(path.name + "*"):
        if not file.is_file():
            continue
        content = file.read_bytes()
        blocked = (fixture.password.strip(), fixture.owner, READER, DATABASE, fixture.auth_database, MARKER, HIDDEN, "127.0.0.1",
                   "9007199254740993", "numeric", "$group", "$getField", "$numberLong", "literal.path")
        if any(value.encode() in content for value in blocked):
            raise RuntimeError("The private aggregation journal retained a credential, target, pipeline or document value")
    return len(rows), len({row[3] for row in rows})


def guest_command(package, fixture, bridge, name, saved_profile):
    files = [(package, "app.deb"), (fixture.root / "ca.crt", "ca.crt")]
    for source in ("mongo-aggregation-deb.sh", "mongo-aggregation-ui.py", "profile-ui.py"):
        files.append((REPO / "infrastructure/linux-smoke" / source, source))
    if saved_profile:
        files.append((fixture.root / "unrelated.crt", "unrelated.crt"))
        for source in ("mongo-profile-ui.py", "mongo-ui.py"):
            files.append((REPO / "infrastructure/linux-smoke" / source, source))
    command = ["docker", "run", "--rm", "--init", "--pull=never", "-i", "--platform", "linux/amd64", "--name", name,
               "--network", f"container:{fixture.container}", "--user", "smoketest", "--shm-size=256m",
               "--label", "org.datastratum.test=mongo-aggregation-ui", "--mount", f"type=bind,src={bridge},dst=/capture"]
    for path, target in files:
        command.extend(["--mount", f"type=bind,src={path},dst=/proof/{target},readonly"])
    return [*command, "datastratum-linux-smoke-env:1.96.1-amd64", "timeout", "--kill-after=5s", "300s",
            "bash", "/proof/mongo-aggregation-deb.sh", "saved" if saved_profile else "environment"]


def checkpoint(bridge, process, name):
    deadline = time.monotonic() + 110
    marker = bridge / (name + ".request")
    while not marker.exists():
        if process.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError(f"The packaged aggregation did not reach {name}")
        time.sleep(.1)


def confirm_cancel(fixture, bridge, process, preceding):
    # Only activity's collection UUID is stopped, after MongoDB has planned the real read.
    gate = "hangAfterCreatingAggregationPlan"
    checkpoint(bridge, process, "arm-cancel")
    inspect_commands(fixture, preceding)
    entered = int(admin(fixture, """
const uuid=database.getCollectionInfos({name:"activity"})[0].info.uuid;
print(admin.runCommand({configureFailPoint:conf.gate,data:{uuid},mode:"alwaysOn"}).count.toString());
""", gate=gate))
    try:
        (bridge / "arm-cancel.ok").touch()
        checkpoint(bridge, process, "active-cancel")
        admin(fixture, 'assert.equal(admin.runCommand({waitForFailPoint:conf.gate,timesEntered:conf.enter,maxTimeMS:7000}).ok,1);',
              gate=gate, enter=entered + 1)
        (bridge / "active-cancel.ok").touch()
        checkpoint(bridge, process, "kill-requested")
        admin(fixture, """
const deadline=Date.now()+6000;
let observed=false;
while (Date.now()<deadline) {
  const requests=admin.currentOp({"command.aggregate":"activity"}).inprog;
  if (requests.some(op=>op.killPending)) {observed=true; break;}
  sleep(40);
}
assert.ok(observed);
""")
    finally:
        admin(fixture, 'assert.equal(admin.runCommand({configureFailPoint:conf.gate,mode:"off"}).ok,1);', gate=gate)
    (bridge / "kill-requested.ok").touch()


def exercise(package, executable, fixture, destination, visual_notice, saved_profile):
    linux = package.suffix.lower() == ".deb"
    bridge = fixture.root / "gui"
    bridge.mkdir(mode=0o700)
    steps, pipelines = scenario()
    if visual_notice:
        steps[steps.index(["text", "Draft changed"])] = ["screenshot", "draft-notice"]
    (bridge / "steps.json").write_text(json.dumps(steps), encoding="utf-8")
    guest = "ds-mongo-aggregation-" + uuid4().hex
    state = fixture.root / "desktop"
    env = os.environ.copy()
    if linux:
        bridge.chmod(0o777)  # The disposable guest UID needs this directory within the private parent.
        command = guest_command(package, fixture, bridge, guest, saved_profile)
    else:
        env.update(fixture.cli_env(), DATASTRATUM_STATE_DIR=str(state), DS_PROOF_AGG_DIRECTORY=str(bridge))
        command = ["bash", "scripts/macos-sql-ui.sh", str(executable), "--mongo-aggregation",
                   "--screenshot", str(bridge / "aggregation.png")]
    originals = Counter(fixture.bson("activity"))
    _, before_cursors = fixture.cursor_counts()
    admin(fixture, 'assert.equal(database.setProfilingLevel(2,{filter:{"command.aggregate":"activity"}}).ok,1);')
    process = subprocess.Popen(command, cwd=REPO, env=env, stdin=subprocess.PIPE if linux else subprocess.DEVNULL)
    try:
        if linux:
            process.stdin.write((fixture.root / "reader").read_bytes())
            process.stdin.close()
        for phase, count in (("not-run", 0), ("draft-changed", 2)):
            checkpoint(bridge, process, phase)
            inspect_commands(fixture, pipelines[:count])
            if phase == "draft-changed" and visual_notice:
                rendered = subprocess.check_output(["tesseract", str(bridge / "draft-notice.png"), "stdout", "--psm", "6"],
                                                    text=True, stderr=subprocess.DEVNULL, timeout=20)
                if "Draft changed. These results belong to Run 2" not in " ".join(rendered.split()):
                    raise RuntimeError("The actual package window did not display the draft-change message for Run 2")
                print("Confirmed the changed-draft message in the actual rendered window using local OCR.", flush=True)
            (bridge / (phase + ".ok")).touch()
        confirm_cancel(fixture, bridge, process, pipelines[:-1])
        checkpoint(bridge, process, "revoke-find")
        inspect_commands(fixture, pipelines)
        # The sole test app is the only client issuing activity aggregates after profiling began.
        # MongoDB may omit authenticated identities on the interrupted command's profiler record.
        errors = admin(fixture, """
const rows=database.system.profile.find({"command.aggregate":"activity",errCode:{$exists:true}}).toArray();
print(JSON.stringify(rows.map(row=>Number(row.errCode))));
""")
        if json.loads(errors) != [11601]:
            raise RuntimeError(f"MongoDB returned unexpected terminal aggregate error codes: {errors.decode()}")
        admin(fixture, """
const resource = {db:conf.database,collection:"activity"};
database.grantPrivilegesToRole("conformance_reader",[{resource,actions:["collStats"]}]);
database.revokePrivilegesFromRole("conformance_reader",[{resource,actions:["find"]}]);
assert.equal(admin.runCommand({invalidateUserCache:1}).ok,1);
""")
        (bridge / "revoke-find.ok").touch()
        if process.wait(timeout=65):
            raise RuntimeError("The packaged desktop did not pass its final aggregation observation")
    finally:
        if process.poll() is None:
            # Let the AX/AT-SPI driver close the instance it launched before unmounting its image.
            (bridge / "abort").touch()
            try:
                process.wait(timeout=17)
            except subprocess.TimeoutExpired:
                if linux:
                    subprocess.run(["docker", "stop", "-t", "1", guest], timeout=20, capture_output=True)
                process.terminate()
                try:
                    process.wait(timeout=6)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=5)
    inspect_commands(fixture, pipelines)
    identity = tuple(json.loads((bridge / "profile.json").read_text())) if saved_profile else None
    receipts, sessions = inspect_journal((bridge if linux else state) / "activity.sqlite", fixture, len(pipelines), identity)
    if Counter(fixture.bson("activity")) != originals or fixture.cursor_counts()[1] != before_cursors:
        raise RuntimeError("The aggregation changed raw source BSON or retained a server cursor")
    if destination:
        image = bridge / "aggregation.png"
        if not image.is_file() or image.stat().st_size < 5000:
            raise RuntimeError("The packaged grouped output was not captured")
        shutil.copyfile(image, destination)
    print(f"MongoDB {fixture.version}: five explicit typed pipelines returned 1, 3, 1, 1 and 0 groups, "
          f"then a server-confirmed cancellation (11601) and permission denial (13). "
          f"{receipts} private aggregation receipts on {sessions} separate sessions. "
          "All six source documents and the open cursor count were unchanged.")
    print("Native entry: " + ("normal launch with a saved profile after restart" if saved_profile else "verified TLS environment launch"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--screenshot", type=Path)
    parser.add_argument("--saved-profile", action="store_true", help="On Debian, create a real saved MongoDB profile "
                        "with the GTK certificate picker and temporary keyring, restart, and open it to run aggregation")
    parser.add_argument("--frozen-notice-ocr", action="store_true", help="Check the visible changed-draft message on "
                        "the initial Debian aggregation release, whose WebKitGTK status omitted its accessible text")
    args = parser.parse_args()
    package = args.package.resolve(strict=True)
    destination = args.screenshot.resolve() if args.screenshot else None
    if package.suffix.lower() not in (".dmg", ".deb") or destination and (
            destination.suffix.lower() != ".png" or not destination.parent.is_dir()):
        parser.error("Pass the local release DMG or DEB and optionally a PNG path in an existing directory")
    if args.frozen_notice_ocr and (package.suffix.lower() != ".deb" or not shutil.which("tesseract")):
        parser.error("--frozen-notice-ocr requires a Debian package and local Tesseract")
    if args.saved_profile and package.suffix.lower() != ".deb":
        parser.error("--saved-profile uses the Debian native keyring harness")
    mount = package_executable(package) if package.suffix.lower() == ".dmg" else nullcontext(None)
    with tempfile.TemporaryDirectory(prefix="datastratum-aggregation-") as working, mount as executable:
        with start(Path(working).resolve(), args.server, auth_database=AUTH_DATABASE if args.saved_profile else DATABASE, edit_faults=True) as fixture:
            exercise(package, executable, fixture, destination, args.frozen_notice_ocr, args.saved_profile)
    print("Verified package SHA-256 " + hashlib.sha256(package.read_bytes()).hexdigest() + ".")


if __name__ == "__main__":
    main()
