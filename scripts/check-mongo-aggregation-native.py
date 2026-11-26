"""Run the read-only aggregation adapter against an isolated authenticated TLS MongoDB."""

import argparse
import os
from pathlib import Path
import struct
import subprocess
import tempfile
import time

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, REPO, run, start
from fixtures.mongo_edit import admin


TEST = "mongo::connection::aggregation_tests::restricted_aggregation"
GATE = "hangAfterCreatingAggregationPlan"


def seed(fixture):
    admin(
        fixture,
        """
database.bounded.deleteMany({});
database.bounded.insertMany(Array.from({length:7},(_,i)=>({_id:i,key:i.toString()+"w".repeat(80000)})));
database.wire_oversized.deleteMany({});
database.wire_oversized.insertOne({_id:1,key:"before"});
""",
    )

    # BSON can hold two independent elements of the same name. Writing this
    # fixture through a Python or JavaScript map would collapse them.
    def document(elements):
        return struct.pack("<i", len(elements) + 5) + elements + b"\0"

    repeated = document(
        b"\x10same\0" + struct.pack("<i", 1) + b"\x10same\0" + struct.pack("<i", 2)
    )
    fixture.root.joinpath("key.bson").write_bytes(
        document(b"\x10_id\0" + struct.pack("<i", 2) + b"\x03key\0" + repeated)
    )
    run(
        "docker",
        "exec",
        fixture.container,
        "mongorestore",
        "--quiet",
        "--config=/proof/dump.yml",
        "--host=127.0.0.1",
        "--ssl",
        "--sslCAFile=/proof/ca.crt",
        "--username=ds_fixture",
        "--authenticationDatabase=admin",
        "--db",
        DATABASE,
        "--collection",
        "wire_oversized",
        "/proof/key.bson",
    )
    admin(
        fixture,
        'assert.equal(database.setProfilingLevel(2,{filter:{"command.aggregate":"activity"}}).ok,1);',
    )


def exercise(fixture):
    seed(fixture)
    environment = {
        **os.environ,
        **fixture.cli_env(),
        "DS_MONGO_AGG_PROOF": str(fixture.root),
    }
    command = [
        "cargo",
        "test",
        "--locked",
        "--offline",
        "-p",
        "datastratum-application",
        "--features",
        "mongo",
        "--lib",
        TEST,
        "--",
        "--ignored",
        "--exact",
        "--nocapture",
    ]
    with (
        tempfile.TemporaryFile() as log,
        subprocess.Popen(
            command, cwd=REPO, env=environment, stdout=log, stderr=subprocess.STDOUT
        ) as child,
    ):

        def fail(stage):
            log.seek(0)
            raise RuntimeError(
                stage + "\n" + log.read()[-2400:].decode(errors="replace")
            )

        def wait(name):
            deadline = time.monotonic() + 45
            while not fixture.root.joinpath(name + ".request").exists():
                if child.poll() is not None or time.monotonic() > deadline:
                    fail("Native test stopped before " + name)
                time.sleep(0.04)

        def release(name):
            fixture.root.joinpath(name + ".ok").touch()

        try:
            wait("ordinary")
            admin(
                fixture,
                """
const commands=database.system.profile.find({"command.aggregate":"activity"}).toArray();
assert.equal(commands.length,7);
for (const record of commands) {
    const command=record.command;
    assert.equal(command.allowDiskUse,false);
    assert.equal(command.collation.locale,"simple");
    assert.equal(command.maxTimeMS.toString(),"20000");
    assert.ok(command.pipeline.every(stage=>["$match","$group","$sort","$limit"].includes(Object.keys(stage)[0])));
    assert.equal(command.pipeline.at(-1).$limit._bsontype,"Long");
    assert.equal(command.pipeline.at(-3).$group.count.$sum._bsontype,"Long");
}
""",
            )
            release("ordinary")
            wait("arm-catalog")
            entered = int(admin(fixture, """
const result=admin.runCommand({configureFailPoint:"failCommand",mode:{times:1},
data:{failCommands:["listCollections"],appName:"DataStratum",blockConnection:true,blockTimeMS:15000}});
print(result.count.toString());
"""))
            release("arm-catalog")
            wait("active-catalog")
            admin(fixture, """
assert.equal(admin.runCommand({waitForFailPoint:"failCommand",timesEntered:conf.enter,maxTimeMS:7000}).ok,1);
""", enter=entered + 1)
            release("active-catalog")
            wait("stopped-before-pipeline")
            admin(fixture, """
assert.equal(database.system.profile.countDocuments({"command.aggregate":"activity"}),7);
assert.equal(admin.runCommand({configureFailPoint:"failCommand",mode:"off"}).ok,1);
""")
            release("stopped-before-pipeline")
            for index, case in enumerate(("stop", "race", "external")):
                wait("arm-" + case)
                entered = int(
                    admin(
                        fixture,
                        """
const uuid=database.getCollectionInfos({name:"activity"})[0].info.uuid;
print(admin.runCommand({configureFailPoint:conf.gate,data:{uuid},mode:"alwaysOn"}).count.toString());
""",
                        gate=GATE,
                    )
                )
                if case != "stop":
                    rejected = int(
                        admin(
                            fixture,
                            """
const result=admin.runCommand({configureFailPoint:"failCommand",mode:{times:1},
data:{failCommands:["killSessions"],appName:"DataStratum",errorCode:13}});
print(result.count.toString());
""",
                        )
                    )
                release("arm-" + case)
                wait("active-" + case)
                admin(
                    fixture,
                    """
assert.equal(admin.runCommand({waitForFailPoint:conf.gate,timesEntered:conf.enter,maxTimeMS:7000}).ok,1);
""",
                    gate=GATE,
                    enter=entered + 1,
                )
                release("active-" + case)
                if case == "stop":
                    # The aggregate is paused after planning. Only release it
                    # when MongoDB itself shows the restricted user's kill.
                    admin(
                        fixture,
                        """
const deadline=Date.now()+6000;
let interrupted=false;
while(Date.now()<deadline) {
    const active=admin.currentOp({"command.aggregate":"activity"}).inprog;
    if (active.some(operation=>operation.killPending)) {interrupted=true; break;}
    sleep(40);
}
assert.ok(interrupted);
""",
                    )
                else:
                    admin(
                        fixture,
                        """
assert.equal(admin.runCommand({waitForFailPoint:"failCommand",timesEntered:conf.enter,maxTimeMS:6000}).ok,1);
const active=admin.currentOp({"command.aggregate":"activity"}).inprog;
assert.equal(active.length,1);
assert.ok(!active[0].killPending);
if(conf.separateKill) assert.equal(admin.runCommand({killOp:1,op:active[0].opid}).ok,1);
""",
                        enter=rejected + 1,
                        separateKill=(case == "external"),
                    )
                admin(
                    fixture,
                    'assert.equal(admin.runCommand({configureFailPoint:conf.gate,mode:"off"}).ok,1);',
                    gate=GATE,
                )
                wait("observed-" + case)
                admin(
                    fixture,
                    """
const rows=database.system.profile.find({"command.aggregate":"activity"}).toArray();
assert.equal(rows.length,conf.total);
assert.equal(rows.at(-1).errCode??0,conf.error);
""",
                    total=8 + index,
                    error=0 if case == "race" else 11601,
                )
                release("observed-" + case)
            if child.wait(timeout=25):
                fail("Native aggregation did not complete")
        finally:
            if child.poll() is None:
                child.terminate()
                child.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--replica-set", action="store_true")
    options = parser.parse_args()
    subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-application",
            "--features",
            "mongo",
            "--lib",
            "--no-run",
        ],
        cwd=REPO,
        check=True,
    )
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-aggregate-") as private:
        with start(
            Path(private),
            options.server,
            auth_database=AUTH_DATABASE,
            edit_faults=True,
            replica_set=options.replica_set,
        ) as fixture:
            exercise(fixture)
            print(
                f"MongoDB {fixture.version} passed typed grouping, partial result bounds, permission denial and confirmed cancellation."
            )


if __name__ == "__main__":
    main()
