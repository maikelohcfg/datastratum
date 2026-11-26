"""Restricted update account and an independent BSON oracle for the disposable MongoDB fixture."""

from collections import Counter
import json
import os
import secrets
import struct

from .mongo_browse import AUTH_DATABASE, DATABASE, run


WRITER = "ds_edit_one"
ROLE = "guarded_activity_editor"
ORIGINAL = 9007199254740993
COMPETING = ORIGINAL + 1
PROPOSED = ORIGINAL + 2
UNCERTAIN = ORIGINAL + 3
SIBLING = "XYZ"


def admin(fixture, script, **arguments):
    settings = dict(owner=fixture.owner, database=DATABASE, auth=fixture.auth_database, writer=WRITER, role=ROLE, **arguments)
    source = """
const conf = JSON.parse(SETTINGS);
const assert = require("assert").strict;
const admin = db.getSiblingDB("admin");
assert.equal(admin.auth("ds_fixture", conf.owner).ok, 1);
const database = db.getSiblingDB(conf.database);
const identity = db.getSiblingDB(conf.auth);
const target = ObjectId("000000000000000000000001");
""".replace("SETTINGS", json.dumps(json.dumps(settings), ensure_ascii=True)) + script
    result = run("docker", "exec", "-i", fixture.container, "mongosh", "--quiet", "--norc", "--host", "127.0.0.1",
                 "--tls", "--tlsCAFile", "/proof/ca.crt", "--file", "/dev/stdin", input=source.encode())
    return result.stdout.strip()


def provision(fixture):
    """Create only find/update privileges on the working database's activity collection."""
    if fixture.auth_database != AUTH_DATABASE:
        raise ValueError("Use the separate authentication database for the edit fixture")
    password = " " + secrets.token_urlsafe(32) + " "
    with os.fdopen(os.open(fixture.root / "writer", os.O_EXCL | os.O_CREAT | os.O_WRONLY, 0o600), "w") as out:
        out.write(password + "\n")
    admin(fixture, """
const resource = {db:conf.database, collection:"activity"};
database.createRole({role:conf.role, privileges:[{resource,actions:["find","update"]}],roles:[]});
identity.createUser({user:conf.writer, pwd:conf.password, roles:[{role:conf.role,db:conf.database}]});
const grants = database.getRole(conf.role, {showPrivileges:true});
assert.equal(grants.inheritedPrivileges.length, 1);
const grant = grants.inheritedPrivileges[0];
assert.equal(grant.resource.db, resource.db);
assert.equal(grant.resource.collection, resource.collection);
assert.equal(grant.actions.sort().join(","), "find,update");
""", password=password)


def writer_env(fixture):
    return {**fixture.cli_env(), "DS_MONGO_USERNAME": WRITER, "DS_MONGO_PASSWORD_FILE": str(fixture.root / "writer")}


def capture(fixture):
    raw = fixture.bson("activity")
    # The independent mongodump stream preserves each original BSON record. The seeded _id is first.
    prefix = b"\x07_id\x00" + (1).to_bytes(12, "big")
    selected = [document for document in raw if document[4:].startswith(prefix)]
    if len(raw) != 6 or len(selected) != 1:
        raise RuntimeError("Expected six complete raw BSON documents and one measured ObjectId")
    return selected[0], Counter(doc for doc in raw if doc != selected[0])


def assert_documents(fixture, before, wide, sibling):
    original, peers = before
    field = b"\x12wide\x00"
    tag = b"\x02tag\x00" + struct.pack("<I", 4)
    old_wide = field + struct.pack("<q", ORIGINAL)
    old_tag = tag + b"ABC\x00"
    if original.count(old_wide) != 1 or original.count(old_tag) != 1 or sibling not in ("ABC", SIBLING):
        raise RuntimeError("The independent seed's BSON layout did not contain the expected typed sentinels")
    expected = original.replace(old_wide, field + struct.pack("<q", wide)).replace(old_tag, tag + sibling.encode() + b"\x00")
    if capture(fixture) != (expected, peers):
        raise RuntimeError("The guarded field, a sibling, or a different document diverged from the expected raw BSON bytes")


def compete(fixture):
    admin(fixture, """
const result = database.activity.updateOne({_id:target,wide:NumberLong(conf.original)},{$set:{wide:NumberLong(conf.competing)}});
assert.equal(result.modifiedCount, 1);
""", original=str(ORIGINAL), competing=str(COMPETING))


def change_sibling(fixture):
    admin(fixture, """
const result = database.activity.updateOne({_id:target,tag:"ABC"},{$set:{tag:conf.sibling}},{collation:{locale:"simple"}});
assert.equal(result.modifiedCount, 1);
""", sibling=SIBLING)


def revoke_update(fixture):
    admin(fixture, """
database.updateRole(conf.role, {privileges:[{resource:{db:conf.database,collection:"activity"},actions:["find"]}],roles:[]});
assert.equal(admin.runCommand({invalidateUserCache:1}).ok, 1);
""")


def lose_write_concern(fixture):
    # Only one update, on this isolated fixture, receives an injected acknowledgement failure.
    admin(fixture, """
const result = admin.runCommand({configureFailPoint:"failCommand",mode:{times:1},data:{
    failCommands:["update"], writeConcernError:{code:64,codeName:"WriteConcernFailed",errmsg:"disposable write concern timeout",errInfo:{wtimeout:true}}
}});
assert.equal(result.ok, 1);
""")


def start_update_count(fixture):
    admin(fixture, """
assert.equal(database.setProfilingLevel(2, {filter:{op:"update",ns:conf.database+".activity"}}).ok, 1);
""")


def updates(fixture):
    raw = admin(fixture, """
const rows = database.system.profile.find({op:"update",ns:conf.database+".activity",
    allUsers:{$elemMatch:{user:conf.writer,db:conf.auth}}},{nMatched:1,nModified:1,errCode:1}).toArray();
print(JSON.stringify(rows.map(row=>[row.nMatched??null,row.nModified??null,row.errCode??null])));
""")
    return json.loads(raw)
