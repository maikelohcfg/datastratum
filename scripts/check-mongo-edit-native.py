"""Exercise the production native MongoDB edit primitives on an isolated TLS fixture."""

import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import socket
import socketserver
import subprocess
import tempfile
import threading
import time

from fixtures.mongo_browse import AUTH_DATABASE, REPO, run, start
from fixtures import mongo_edit as case


TEST = "mongo::connection::edit_tests::guarded_write_and_fresh_observation"


class Relay(socketserver.ThreadingTCPServer):
    """Pass TLS bytes unchanged, with a gate on replies from the real server."""
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, port):
        super().__init__(("127.0.0.1", 0), Forward)
        self.upstream_port = int(port)
        self.allow_replies = threading.Event()
        self.allow_replies.set()
        self.lock = threading.Lock()
        self.sockets = set()

    def cut(self):
        with self.lock:
            for stream in list(self.sockets):
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
        self.allow_replies.set()


class Forward(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.create_connection(("127.0.0.1", self.server.upstream_port), timeout=5) as remote:
            remote.settimeout(None)
            with self.server.lock:
                self.server.sockets.update((self.request, remote))

            def copy(source, destination, gated):
                try:
                    while block := source.recv(65536):
                        if gated and not self.server.allow_replies.wait(30):
                            break
                        destination.sendall(block)
                except OSError:
                    pass
                finally:
                    try:
                        destination.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass

            up = threading.Thread(target=copy, args=(self.request, remote, False), daemon=True)
            up.start()
            try:
                copy(remote, self.request, True)
                up.join(timeout=10)
            finally:
                with self.server.lock:
                    self.server.sockets.difference_update((self.request, remote))


@contextmanager
def relay(port):
    with Relay(port) as forwarding:
        thread = threading.Thread(target=forwarding.serve_forever, daemon=True)
        thread.start()
        try:
            yield forwarding
        finally:
            forwarding.cut()
            forwarding.shutdown()
            thread.join(timeout=3)


def authenticated(fixture):
    events = run("docker", "logs", fixture.container).stdout.splitlines()
    connections = set()
    for item in events:
        try:
            event = json.loads(item)
        except ValueError:
            continue
        attr = event.get("attr", {})
        if (event.get("msg") == "Successfully authenticated" and attr.get("user") == case.WRITER
                and attr.get("db") == fixture.auth_database):
            connections.add(event.get("ctx"))
    return len(connections)


def check(value, message):
    if not value:
        raise RuntimeError(message)


def exercise(fixture, forwarding, replica_set):
    case.provision(fixture)
    before = case.capture(fixture)
    case.start_update_count(fixture)
    args = ["cargo", "test", "--locked", "--offline", "-p", "datastratum-application", "--features", "mongo",
            "--lib", TEST, "--", "--ignored", "--exact", "--nocapture"]
    environment = {**os.environ, **case.writer_env(fixture), "DS_MONGO_PORT": str(forwarding.server_address[1]),
                   "DS_MONGO_EDIT_PROOF": str(fixture.root)}
    if replica_set:
        environment["DS_MONGO_EDIT_REPLICA"] = "1"
    else:
        environment.pop("DS_MONGO_EDIT_REPLICA", None)
    with tempfile.TemporaryFile() as output, subprocess.Popen(args, env=environment, cwd=REPO, stdout=output,
                                                             stderr=subprocess.STDOUT) as proc:
        try:
            def wait_gate(name):
                deadline = time.monotonic() + 60
                while not (fixture.root / (name + ".request")).exists():
                    if proc.poll() is not None:
                        output.seek(0)
                        # The native test only asserts public fixture values and redacted statuses.
                        raise RuntimeError("Native check stopped before " + name + ": " + output.read()[-2200:].decode(errors="replace"))
                    if time.monotonic() > deadline:
                        raise RuntimeError("Native check timed out before " + name)
                    time.sleep(0.04)

            def release(name):
                (fixture.root / (name + ".ok")).touch()

            wait_gate("sibling")
            case.change_sibling(fixture)
            release("sibling")
            wait_gate("applied")
            case.assert_documents(fixture, before, case.PROPOSED, case.SIBLING)
            check(len(case.updates(fixture)) == 1, "One acknowledged write should have reached the database")
            release("applied")
            wait_gate("coercion")
            case.admin(fixture, """
const modified=database.activity.updateOne({_id:target},[
  {$set:{numeric:NumberInt(7)}},
  {$replaceWith:{$setField:{field:{$literal:"literal.path"},input:"$$ROOT",value:NumberLong("12")}}},
  {$replaceWith:{$setField:{field:{$literal:"$flag"},input:"$$ROOT",value:NumberLong("13")}}}]);
assert.equal(modified.modifiedCount,1);
assert.equal(database.activity.updateOne({_id:ObjectId("000000000000000000000002")},{$set:{negative:NumberLong("-84")}}).modifiedCount,1);
""")
            release("coercion")
            wait_gate("large")
            case.admin(fixture, """
const viewed=database.activity.findOne({_id:target});
assert.equal(viewed["literal.path"].toString(),"12");
assert.equal(viewed["$flag"].toString(),"13");
assert.equal(viewed.literal["$numberLong"],"7");
assert.equal(viewed.numeric,7);
database.activity.updateOne({_id:target},{$set:{numeric:"v".repeat(7000)}});
""")
            release("large")
            wait_gate("missing")
            case.admin(fixture, "database.activity.updateOne({_id:target},{$unset:{numeric:1}});")
            release("missing")
            wait_gate("concern")
            baseline = len(case.updates(fixture))
            case.lose_write_concern(fixture)
            release("concern")
            wait_gate("verify_concern")
            check(len(case.updates(fixture)) == baseline + 1, "Uncertain write was issued more than once")
            previous_auth = authenticated(fixture)
            release("verify_concern")
            wait_gate("drop_reply")
            check(authenticated(fixture) > previous_auth, "Fresh observation did not independently authenticate")
            check(len(case.updates(fixture)) == baseline + 1, "Verification issued an update")
            forwarding.allow_replies.clear()
            release("drop_reply")
            deadline = time.monotonic() + 8
            while time.monotonic() < deadline:
                if len(case.updates(fixture)) == baseline + 2:
                    break
            else:
                raise RuntimeError("MongoDB did not observe the write before the held-reply deadline")
            # Only cut once the real MongoDB journal records the actual update.
            forwarding.cut()
            wait_gate("verify_drop")
            previous_auth = authenticated(fixture)
            release("verify_drop")
            wait_gate("verified")
            check(authenticated(fixture) > previous_auth, "Lost-reply verification reused an authenticated socket")
            check(len(case.updates(fixture)) == baseline + 2, "Lost acknowledgement or verification replayed an update")
            release("verified")
            if replica_set:
                wait_gate("secondary")
                try:
                    case.admin(fixture, 'assert.equal(admin.runCommand({replSetStepDown:60,force:true}).ok,1);')
                except subprocess.CalledProcessError:
                    # Stepping down can disconnect the control shell. Require hello
                    # from the same fixed endpoint to establish its actual new role.
                    pass
                status = run("docker","exec",fixture.container,"mongosh","--quiet","--norc","--host","127.0.0.1",
                             "--tls","--tlsCAFile","/proof/ca.crt","--eval","print(db.hello().secondary)")
                check(status.stdout.strip() == b"true", "Fixture did not become a direct secondary")
                release("secondary")
            check(proc.wait(timeout=25) == 0, "Native check failed to release the fixture client")
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--replica-set",action="store_true",help="Run on a primary and prove a direct secondary cannot verify a write.")
    options = parser.parse_args()
    subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "datastratum-application", "--features", "mongo",
                    "--lib", "--no-run"], cwd=REPO, check=True)
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-edit-") as private:
        with start(Path(private), options.server, auth_database=AUTH_DATABASE, edit_faults=True,
                   replica_set=options.replica_set) as fixture, relay(fixture.port) as forwarding:
            exercise(fixture, forwarding, options.replica_set)
            print(f"MongoDB {fixture.version} passed guarded Int64 edits, raw BSON sibling preservation, error 13, "
                  "two independent uncertain outcomes, fresh authentication and no write replay.")
            if options.replica_set:
                print("The same pinned endpoint passed primary verification and refused verification after stepping down to secondary.")


if __name__ == "__main__":
    main()
