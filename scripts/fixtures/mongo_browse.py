"""Per-run MongoDB server, synthetic collections and independent raw BSON reader."""

from contextlib import contextmanager
from dataclasses import dataclass, field
import base64
import json
import os
from pathlib import Path
import re
import secrets
import struct
import subprocess
import time
import uuid


REPO = Path(__file__).resolve().parents[2]
DATABASE = "ds_collection_proof"
AUTH_DATABASE = "ds_identity_proof"
READER = "ds_find_only"
HIDDEN = "private_collection_sentinel"
MARKER = "synthetic-collection-value-λ"
VISIBLE = {"activity", "bounded", "counts_only", "empty_collection", "multi_batch", "oversized", "slow_reads", "wire_oversized"}

SEED = """
const admin = db.getSiblingDB("admin");
admin.createUser({user: "ds_fixture", pwd: config.owner, roles: ["root"]});
require("assert").strictEqual(admin.auth("ds_fixture", config.owner).ok, 1);
const target = db.getSiblingDB(config.database);
const id = n => ObjectId(n.toString(16).padStart(24, "0"));
const num = [NumberLong("7"), NumberInt(7), [NumberLong("7")], Double(7), Decimal128.fromString("7.00"), false];
const optional = [null, undefined, [null], "", "null", [null, "x"]];
const docs = num.map((n,i) => {
    const doc = {_id: id(i+1), row: "r"+(i+1), numeric: n};
    if (optional[i] !== undefined) doc.optional = optional[i];
    return doc;
});
Object.assign(docs[0], {
    wide: NumberLong("9007199254740993"), negative: NumberLong("-9007199254740993"),
    amount: Decimal128.fromString("12345678901234567890.2300"),
    at: new Date(-1234567890), opaque: Binary.createFromBase64("AP8q", 128),
    literal: {"$numberLong": "7"}, marker: config.marker, "literal.path": "dotted", "$label": "dollar", tag:"ABC"
});
Object.assign(docs[1], {literal:{path:"nested"}, tag:"abc", opaque:Binary.createFromBase64("AP8q",0)});
target.createCollection("activity", {collation:{locale:"en",strength:2}});
target.activity.insertMany([docs[3],docs[0],docs[4],docs[1],docs[5],docs[2]]);
target.multi_batch.insertMany(Array.from({length:37}, (_,i) => ({_id:id(i+1),row:i+1})));
target.bounded.insertMany(Array.from({length: 7}, (_,i) => ({_id: id(i+1), text: "x".repeat(70000)})));
target.oversized.insertMany([{_id: id(1), row:"before"}, {_id: id(2), text:"z".repeat(300000)}, {_id:id(3), row:"after"}]);
target.wire_oversized.insertMany([{_id:id(1),row:"before"}, {_id:id(2),text:"x".repeat(245000)}, {_id:id(3),row:"after"}]);
target.createCollection("empty_collection");
target.counts_only.insertOne({_id: id(1)});
target.getCollection(config.hidden).insertOne({_id: id(1), marker: "private-document-sentinel"});
target.createView("view_should_stay_hidden", "activity", []);
// A plain collection the desktop tests hold a read on: with their test-only hook
// installed, each document waits a second on the server and matches nothing, so a read
// scans all 40 for about 40 s. Without the hook it reads normally.
target.slow_reads.insertMany(Array.from({length:40}, (_,i) => ({_id:id(i+1),row:i+1})));
const privileges = ["activity","bounded","empty_collection","multi_batch","oversized","wire_oversized","view_should_stay_hidden",
    "slow_reads"].map(
    collection => ({resource:{db:config.database,collection},actions:["find"]}));
privileges.push({resource:{db:config.database,collection:"counts_only"}, actions:["collStats"]});
target.createRole({role:"conformance_reader",privileges,roles:[]});
db.getSiblingDB(config.authDatabase).createUser({user:config.reader,pwd:config.password,
    roles:[{role:"conformance_reader", db:config.database}]});
print(db.version());
"""

VERIFY_ROLE = """
const target = db.getSiblingDB(config.database);
require("assert").strictEqual(db.getSiblingDB(config.authDatabase).auth(config.reader, config.password).ok, 1);
require("assert").strictEqual(target.activity.countDocuments({}), 6);
function denied(action) {
    try {
        const result = action();
        return result.ok === 0 && result.code === 13;
    } catch (error) {
        return error.code === 13;
    }
}
assert(denied(() => target.getCollection(config.hidden).findOne({})));
assert(denied(() => target.counts_only.findOne({})));
assert(denied(() => target.runCommand({update:"activity", updates:[{
    q:{_id:ObjectId("ffffffffffffffffffffffff")},u:{$set:{unchanged:true}},upsert:false}]})));
print("reader verified");
"""


def run(*args, **options):
    return subprocess.run(args, cwd=REPO, timeout=75, check=True, capture_output=True, **options)


def certificates(directory, replica_set=False):
    def openssl(*args):
        run("openssl", *args)

    for name in ("ca", "unrelated"):
        openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-sha256",
                "-subj", f"/CN=DataStratum {name}", "-keyout", directory / f"{name}.key",
                "-out", directory / f"{name}.crt")
    openssl("req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=DataStratum fixture",
            "-keyout", directory / "server.key", "-out", directory / "server.csr")
    names = "IP:127.0.0.1,DNS:localhost" if replica_set else "IP:127.0.0.1"
    (directory / "extensions").write_text("subjectAltName=" + names + "\nextendedKeyUsage=serverAuth\n")
    openssl("x509", "-req", "-days", "2", "-sha256", "-in", directory / "server.csr",
            "-CA", directory / "ca.crt", "-CAkey", directory / "ca.key", "-CAcreateserial",
            "-extfile", directory / "extensions", "-out", directory / "server.crt")
    (directory / "server.pem").write_bytes(
        (directory / "server.crt").read_bytes() + (directory / "server.key").read_bytes())


def read_raw_documents(stream):
    records = []
    offset = 0
    while offset < len(stream):
        size, = struct.unpack_from("<i", stream, offset)
        if size < 5 or size > len(stream) - offset or stream[offset + size - 1] != 0:
            raise RuntimeError("Invalid BSON record from the independent MongoDB dump")
        records.append(stream[offset:offset + size])
        offset += size
    return records


@dataclass
class Fixture:
    container: str
    root: Path
    port: str
    version: str
    password: str = field(repr=False)
    owner: str = field(repr=False)
    auth_database: str = DATABASE

    def cli_env(self):
        return dict(DS_MONGO_HOST="127.0.0.1", DS_MONGO_PORT=self.port, DS_MONGO_DATABASE=DATABASE,
                    DS_MONGO_USERNAME=READER, DS_MONGO_AUTH_DATABASE=self.auth_database,
                    DS_MONGO_PASSWORD_FILE=str(self.root / "reader"), DS_MONGO_CA_FILE=str(self.root / "ca.crt"))

    def bson(self, collection):
        result = run("docker", "exec", self.container, "mongodump", "--quiet", "--config=/proof/dump.yml",
                     "--host=127.0.0.1", "--ssl", "--sslCAFile=/proof/ca.crt", "--username=ds_fixture",
                     "--authenticationDatabase=admin", "--db", DATABASE, "--collection", collection, "--out=-")
        return read_raw_documents(result.stdout)

    def cursor_counts(self):
        _, get_more, opened = self.browse_counts()
        return get_more, opened

    def browse_counts(self):
        """Track keyed page reads as well as streaming cursor operations."""
        script = """
const admin = db.getSiblingDB("admin");
require("assert").strictEqual(admin.auth("ds_fixture", pwd).ok, 1);
const status = admin.serverStatus();
print([status.metrics.commands.find.total, status.opcounters.getmore, status.metrics.cursor.open.total].map(x => x.toString()).join(" "));
"""
        result = run("docker", "exec", "-i", self.container, "mongosh", "--quiet", "--norc", "--host", "127.0.0.1",
                     "--tls", "--tlsCAFile", "/proof/ca.crt", "--file", "/dev/stdin",
                     input=("const pwd = " + json.dumps(self.owner) + ";\n" + script).encode())
        finds, get_more, opened = result.stdout.split()
        return int(finds), int(get_more), int(opened)

    def auth_counts(self):
        """Count the restricted user's authentications on this run's server without retaining its log."""
        logs = subprocess.check_output(["docker", "logs", self.container], stderr=subprocess.STDOUT, timeout=15)
        passed, failed = set(), set()
        for line in logs.splitlines():
            try:
                entry = json.loads(line)
            except (ValueError, UnicodeDecodeError):
                continue
            attributes = entry.get("attr", {})
            if attributes.get("user") != READER or attributes.get("db") != self.auth_database:
                continue
            if entry.get("msg") == "Successfully authenticated":
                passed.add(entry["ctx"])
            elif entry.get("msg") == "Failed to authenticate":
                failed.add(entry["ctx"])
        return len(passed), len(failed)


@contextmanager
def start(directory, server="8.0", *, auth_database=DATABASE, edit_faults=False, replica_set=False):
    if server == "7.0":
        image = "mongo:7.0@sha256:41e8195b2791692695e1dc9bd21cd51d0a3af05fff8ace9304a5c1acf94f1ae1"
    elif server == "8.0":
        image = run("docker", "compose", "--profile", "nosql", "config", "--images", "mongo").stdout.decode().strip()
    else:
        raise ValueError("Choose the 7.0 or 8.0 MongoDB fixture")
    if not re.fullmatch(r"mongo:[\w.-]+@sha256:[0-9a-f]{64}", image):
        raise RuntimeError("Expected the project's pinned MongoDB image")
    certificates(directory, replica_set=replica_set)
    owner, password = secrets.token_urlsafe(32), " " + secrets.token_urlsafe(32) + " "
    for name, value in (("reader", password), ("dump.yml", "password: " + json.dumps(owner))):
        with os.fdopen(os.open(directory / name, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as out:
            out.write(value + "\n")
    # The image drops privileges; only its private copy of the TLS key needs to be readable by mongod.
    command = """
set -eu
install -d -o mongodb -g mongodb -m 0700 /run/ds-mongo
install -o mongodb -g mongodb -m 0600 /proof/server.pem /run/ds-mongo/server.pem
install -o mongodb -g mongodb -m 0644 /proof/ca.crt /run/ds-mongo/ca.crt
exec docker-entrypoint.sh mongod --bind_ip_all --auth --tlsMode requireTLS \
    --tlsCertificateKeyFile /run/ds-mongo/server.pem --tlsCAFile /run/ds-mongo/ca.crt \
    --tlsAllowConnectionsWithoutCertificates
"""
    if edit_faults:
        command = command.rstrip() + " --setParameter enableTestCommands=1\n"
    if replica_set:
        with os.fdopen(os.open(directory / "replica.key", os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as key:
            key.write(base64.b64encode(os.urandom(48)) + b"\n")
        command = command.replace("exec docker-entrypoint.sh",
            "install -o mongodb -g mongodb -m 0600 /proof/replica.key /run/ds-mongo/replica.key\nexec docker-entrypoint.sh")
        command = command.rstrip() + " --replSet ds_local_proof --keyFile /run/ds-mongo/replica.key\n"
    instance = run("docker", "run", "-d", "--rm", "--name", "datastratum-mongo-" + uuid.uuid4().hex,
                   "--label", "org.datastratum.test=mongo-browse", "-p", "127.0.0.1::27017",
                   "--mount", f"type=bind,src={directory},dst=/proof,readonly", "--entrypoint", "sh",
                   image, "-ec", command).stdout.decode().strip()
    try:
        port = run("docker", "port", instance, "27017/tcp").stdout.decode().strip()
        if not re.fullmatch(r"127\.0\.0\.1:\d+", port):
            raise RuntimeError("Expected a single loopback-only MongoDB port")
        shell = ["docker", "exec", "-i", instance, "mongosh", "--quiet", "--norc", "--host", "127.0.0.1",
                 "--tls", "--tlsCAFile", "/proof/ca.crt"]
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            ping = subprocess.run([*shell, "--eval", "print(db.runCommand({ping:1}).ok)"],
                                  timeout=7, capture_output=True)
            if ping.returncode == 0 and ping.stdout.strip() == b"1":
                break
            time.sleep(0.4)
        else:
            raise RuntimeError("Isolated MongoDB server did not become ready")
        config = dict(owner=owner, password=password, reader=READER, database=DATABASE,
                      authDatabase=auth_database, hidden=HIDDEN, marker=MARKER)

        def js(code):
            # Only stdin carries credentials. Do not echo shell diagnostics that might quote source.
            source = "const config = " + json.dumps(config) + ";\n" + code
            result = run(*shell, "--file", "/dev/stdin", input=source.encode("utf-8"))
            return result.stdout.decode().strip()

        if replica_set:
            js("""
const reply = db.adminCommand({replSetInitiate:{_id:"ds_local_proof",members:[{_id:0,host:"localhost:27017"}]}});
require("assert").strictEqual(reply.ok,1);
""")
            deadline = time.monotonic() + 30
            while time.monotonic() < deadline:
                try:
                    if js("print(db.hello().isWritablePrimary)") == "true":
                        break
                except subprocess.CalledProcessError:
                    pass
                time.sleep(0.2)
            else:
                raise RuntimeError("Isolated MongoDB replica set did not elect its primary")
        version = js(SEED)
        if (not version.startswith(server + ".") or not re.fullmatch(r"\d+\.\d+\.\d+(?:[-.\w]*)?", version)
                or js(VERIFY_ROLE) != "reader verified"):
            raise RuntimeError("MongoDB fixture did not confirm its version and restricted login")
        yield Fixture(instance, directory, port.split(":")[1], version, password, owner, auth_database)
    finally:
        subprocess.run(["docker", "rm", "-fv", instance], check=True, timeout=30, stdout=subprocess.DEVNULL)
