"""Exercise the DataStratum CLI against a disposable, authenticated MongoDB TLS server."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
import tempfile
from uuid import UUID, uuid4

from fixtures.mongo_browse import AUTH_DATABASE, DATABASE, HIDDEN, MARKER, READER, REPO, VISIBLE, start


WRONG_PASSWORD = "fixture-password-negative-sentinel"


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


class Client:
    def __init__(self, executable, fixture):
        self.executable = executable
        self.fixture = fixture
        self.state = fixture.root / "cli-state"
        self.identity = str(uuid4())
        self.operations = set()
        self.sessions = set()

    def run(self, *arguments, stdin=b"", success=True, partial=False, overrides=None, plaintext=False, timeout=25):
        base = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "TEMP", "SYSTEMROOT") if k in os.environ}
        env = {**base, **self.fixture.cli_env(), **(overrides or {})}
        command = [self.executable, "--state-dir", self.state, "--connection-id", self.identity]
        if plaintext:
            command.append("--fixture")
            env.pop("DS_MONGO_CA_FILE", None)
        result = subprocess.run([*command, "documents", *arguments], input=stdin, capture_output=True,
                                cwd=REPO, env=env, timeout=timeout)
        for secret in (self.fixture.password.strip().encode(), WRONG_PASSWORD.encode(),
                       str(self.fixture.root / "reader").encode()):
            check(secret not in result.stdout + result.stderr, "CLI exposed credential material")
        diagnostics = result.stderr.decode("utf-8")
        for private in (DATABASE, self.fixture.auth_database, READER, HIDDEN, MARKER, "private-document-sentinel", "absent_namespace_sentinel"):
            check(private not in diagnostics, "CLI diagnostics disclosed a target or document value")
        check((result.returncode == 0) == success,
              f"Unexpected exit status on {arguments[0]} ({result.returncode}): {diagnostics[:240]}")
        check(success or partial or not result.stdout, "Failed CLI operation emitted unrequested document data")
        check(not success or not diagnostics.strip(), "Successful CLI operation emitted diagnostics")
        records = [json.loads(line) for line in result.stdout.splitlines()]
        if records:
            session = records[0]["context"]["sessionId"]
            check(session not in self.sessions, "Separate CLI calls shared a MongoDB session")
            self.sessions.add(session)
            UUID(session)
            for record in records:
                context = record["context"]
                check(context["sessionId"] == session and context["connectionId"] == self.identity
                      and context["connectionRevision"] == 1, "Result escaped its CLI session or connection")
                UUID(context["operationId"])
                self.operations.add(context["operationId"])
        return [record["page"] for record in records], diagnostics

    def find(self, collection="activity", limit=2, pages=8, **options):
        return self.run("find", collection, "--limit", str(limit), "--pages", str(pages), **options)[0]

    def filtered(self, field, scalar, *wanted):
        pages, _ = self.run("find", "activity", "--field", field, "--value-stdin", "--limit", "2",
                            "--pages", "8", stdin=compact(scalar))
        check(pages[-1]["end"] == "exhausted", f"Filter did not finish for {field}")
        rows = [json.loads(doc["canonicalExtendedJson"])["row"] for page in pages for doc in page["documents"]]
        check(rows == list(wanted), f"Wrong exact scalar matches for {field}")

    def verify_journal(self):
        with sqlite3.connect(f"file:{self.state / 'activity.sqlite'}?mode=ro", uri=True) as journal:
            operations = journal.execute("SELECT id, connection_id, session_id, actor, state FROM operation").fetchall()
        check(self.operations <= {row[0] for row in operations}, "CLI pages had no native activity receipts")
        check(all(row[1] == self.identity and row[3] == "cli" and row[4] in ("completed", "failed")
                  for row in operations), "Activity retained an invalid actor, target or unfinished operation")
        check(any(row[4] == "failed" for row in operations), "Failed database permission check had no receipt")
        blocked = (self.fixture.password.strip(), WRONG_PASSWORD, str(self.fixture.root), DATABASE, self.fixture.auth_database, READER, HIDDEN, MARKER,
                   "private-document-sentinel", "9007199254740993", "literal.path", "127.0.0.1")
        for file in self.state.rglob("*"):
            if file.is_file():
                content = file.read_bytes()
                check(all(value.encode("utf-8") not in content for value in blocked),
                      "Private state retained fixture credentials, target data, filter values or BSON")
        return len(operations)


def verify_collections(client):
    pages, _ = client.run("collections", "--limit", "2", "--pages", "8")
    names = [name for page in pages for name in page["collections"]]
    check(len(pages) > 1 and set(names) == VISIBLE and len(names) == len(VISIBLE),
          "Authorization-aware metadata missed, duplicated or disclosed a collection")
    check(all(len(page["collections"]) <= 2 and page["hasMore"] for page in pages[:-1])
          and not pages[-1]["hasMore"], "Collection page boundary was incorrect")
    errors = [client.run("find", name, success=False)[1]
              for name in (HIDDEN, "absent_namespace_sentinel", "view_should_stay_hidden")]
    check(len(set(errors)) == 1, "Hidden, missing and view collection errors disclosed the distinction")
    _, message = client.run("find", "counts_only", success=False)
    check(re.search(r"\b13\b", message), "Native permission-denied error lost MongoDB code 13")
    check(client.find("empty_collection") == [{"documents": [], "end": "exhausted"}],
          "Empty, authorized collection did not report exhaustion")


def verify_documents(client):
    pages = client.find()
    check([len(page["documents"]) for page in pages] == [2, 2, 2]
          and [page["end"] for page in pages] == ["more", "more", "exhausted"],
          "Document cursor did not preserve the exact row-boundary or last page")
    docs = [doc for page in pages for doc in page["documents"]]
    raw = [bytes(doc["bson"]) for doc in docs]
    native = client.fixture.bson("activity")
    check(Counter(raw) == Counter(native), "CLI BSON changed bytes from the independent MongoDB dump")
    projection = [json.loads(doc["canonicalExtendedJson"]) for doc in docs]
    check([doc["_id"] for doc in projection] == [{"$oid": f"{n:024x}"} for n in range(1, 7)],
          "Collection was not browsed in ascending native ObjectId order")
    wide, negative = {"$numberLong": "9007199254740993"}, {"$numberLong": "-9007199254740993"}
    decimal = {"$numberDecimal": "12345678901234567890.2300"}
    binary = {"$binary": {"base64": "AP8q", "subType": "80"}}
    date = {"$date": {"$numberLong": "-1234567890"}}
    first = projection[0]
    wanted = dict(wide=wide, negative=negative, amount=decimal, at=date, opaque=binary, marker=MARKER)
    check(all(first[k] == v for k, v in wanted.items()), "Canonical Extended JSON lost native BSON values")
    seven = {"$numberLong": "7"}
    check(first["literal"] == first["numeric"] == seven and b"\x03literal\0" in raw[0]
          and b"\x12numeric\0" in raw[0], "Literal BSON marker-shaped document lost its original type")
    check("optional" not in projection[1] and projection[2]["optional"] == [None],
          "Missing array or null distinctions were lost")
    for field, value, rows in (
        ("_id", first["_id"], ["r1"]), ("wide", wide, ["r1"]), ("negative", negative, ["r1"]),
        ("amount", decimal, ["r1"]), ("at", date, ["r1"]), ("opaque", binary, ["r1"]),
        ("opaque", {"$binary": {"base64": "AP8q", "subType": "00"}}, ["r2"]),
        ("optional", None, ["r1"]), ("optional", "", ["r4"]), ("numeric", seven, ["r1"]),
        ("numeric", {"$numberInt": "7"}, ["r2"]), ("numeric", {"$numberDouble": "7.0"}, ["r4"]),
        ("numeric", {"$numberDecimal": "7.00"}, ["r5"]), ("numeric", False, ["r6"]),
        ("literal", seven, []), ("literal.path", "dotted", ["r1"]), ("literal.path", "nested", []),
        ("$label", "dollar", ["r1"]), ("tag", "ABC", ["r1"]), ("marker", MARKER, ["r1"]),
    ):
        client.filtered(field, value, *rows)


def verify_bounds(client):
    pages = client.find("bounded", limit=100)
    check(len(pages) > 1 and all(p["end"] == "more" for p in pages[:-1])
          and pages[-1]["end"] == "exhausted", "Byte-limited output did not resume through exhaustion")
    check(all(0 < len(p["documents"]) < 100 and len(compact(p["documents"])) <= 1_048_576 for p in pages),
          "Documents array exceeded its 1 MiB wire budget")
    rows = [bytes(doc["bson"]) for p in pages for doc in p["documents"]]
    check(Counter(rows) == Counter(client.fixture.bson("bounded")), "Byte boundary skipped or changed documents")
    for name in ("oversized", "wire_oversized"):
        blocked = client.find(name, limit=100, success=False, partial=True)
        check(len(blocked) == 1 and blocked[0]["end"] == "document_too_large",
              f"Missing terminal document boundary for {name}")
        partial = blocked[0]["documents"]
        check(len(partial) == 1 and json.loads(partial[0]["canonicalExtendedJson"])["row"] == "before"
              and bytes(partial[0]["bson"]) == client.fixture.bson(name)[0],
              "Terminal input lost its preceding document or disclosed the unreturned document")
    for invalid in (b'{"synthetic":"not a scalar"}', b"[null]", b"\xff", b'"' + b"x" * 8192 + b'"'):
        client.run("find", "activity", "--field", "optional", "--value-stdin", stdin=invalid, success=False)
    for limit in ("0", "101"):
        client.run("find", "activity", "--limit", limit, success=False)
    return len(pages)


def verify_server_cursor(client):
    before_get_more, before_open = client.fixture.cursor_counts()
    preview = client.find("multi_batch", limit=2, pages=1)
    check(len(preview) == 1 and preview[0]["end"] == "more" and len(preview[0]["documents"]) == 2,
          "A bounded preview did not indicate the remaining server results")
    _, after_preview = client.fixture.cursor_counts()
    check(after_preview == before_open, "Early close left the native MongoDB cursor open")
    pages = client.find("multi_batch", limit=5, pages=10)
    check(len(pages) == 8 and [len(p["documents"]) for p in pages] == [5] * 7 + [2]
          and all(p["end"] == "more" for p in pages[:-1]) and pages[-1]["end"] == "exhausted",
          "Multi-batch cursor lost its final boundary")
    records = [doc for page in pages for doc in page["documents"]]
    check([json.loads(doc["canonicalExtendedJson"])["_id"]["$oid"] for doc in records]
          == [f"{n:024x}" for n in range(1, 38)], "getMore pages skipped or duplicated an ObjectId")
    after_get_more, after_open = client.fixture.cursor_counts()
    check(after_get_more > before_get_more and after_open == before_open,
          "Expected native getMore operations and a fully closed cursor")
    check(Counter(bytes(doc["bson"]) for doc in records) == Counter(client.fixture.bson("multi_batch")),
          "Multi-batch result does not match the original BSON")
    return after_get_more - before_get_more


def verify_transport(client):
    for overrides in ({"DS_MONGO_CA_FILE": str(client.fixture.root / "unrelated.crt")},
                      {"DS_MONGO_HOST": "localhost"}):
        client.run("collections", success=False, overrides=overrides)
    # A nonexistent credential also ensures a regression cannot proceed to opening a remote socket.
    _, error = client.run("collections", success=False, plaintext=True, overrides={
        "DS_MONGO_HOST": "192.0.2.7", "DS_MONGO_PASSWORD_FILE": str(client.fixture.root / "absent")})
    check("loopback" in error.lower() or "fixture" in error.lower(), "Non-loopback plaintext reached transport")
    for name, contents in (("crlf", client.fixture.password.encode() + b"\r\n"), ("wrong", WRONG_PASSWORD.encode())):
        path = client.fixture.root / name
        with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as stream:
            stream.write(contents)
        _, error = client.run("collections", success=name == "crlf", overrides={"DS_MONGO_PASSWORD_FILE": str(path)})
        if name == "wrong":
            check("authentication" in error.lower() or re.search(r"\b18\b", error),
                  "Failed credential did not report a redacted authentication error")
    if hasattr(os, "mkfifo"):
        fifo = client.fixture.root / "unconnected-fifo"
        os.mkfifo(fifo, 0o600)
        _, error = client.run("collections", success=False, timeout=5, overrides={"DS_MONGO_PASSWORD_FILE": str(fifo)})
        check("password file" in error.lower(), "A FIFO was accepted as a regular credential file")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, default=REPO / "target/debug/datastratum")
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    parser.add_argument("--desktop-ipc", action="store_true",
                        help="also exercise desktop cursor ownership and saved-profile revisions with a separate authentication database")
    args = parser.parse_args()
    executable = args.cli.resolve()
    if not executable.is_file():
        parser.error("Build datastratum-cli with --features fixtures or specify --cli")
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-browse-") as directory:
        with start(Path(directory).resolve(), args.server, auth_database=AUTH_DATABASE if args.desktop_ipc else DATABASE) as fixture:
            client = Client(executable, fixture)
            verify_transport(client)
            verify_collections(client)
            verify_documents(client)
            get_more = verify_server_cursor(client)
            page_count = verify_bounds(client)
            receipts = client.verify_journal()
            print(f"MongoDB {fixture.version} via verified TLS: {len(VISIBLE)} authorized collections, "
                  f"6 original BSON documents across 3 pages, 20 exact scalar filters, "
                  f"37 documents across 8 pages with {get_more} native getMores and no leaked cursors, "
                  f"7 medium documents across {page_count} byte-bounded pages, "
                  f"2 preserved partial-page boundaries, native permission code 13, {receipts} redacted receipts.",
                  flush=True)
            if args.desktop_ipc:
                groups = {"mongo_ipc_tests": ("live_cursor_ownership", "live_saved_profile_revision",
                                              "live_collection_open_runs_until_cancelled_and_keeps_its_bound"),
                          "mongo_profile_race_tests": ("live_changed_during_denied_read",
                                                       "live_revision_changed_while_aggregation_waited_for_admission"),
                          "mongo_aggregation_ipc_tests": ("live_aggregation_ownership_and_audit",)}
                for module, cases in groups.items():
                    ipc = subprocess.run(["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop",
                                          module + "::live_", "--", "--ignored", "--test-threads=1"], cwd=REPO,
                                         env={**os.environ, **fixture.cli_env()}, stdout=subprocess.PIPE, text=True)
                    print(ipc.stdout, end="", flush=True)
                    ipc.check_returncode()
                    for case in cases:
                        check(re.search(rf"(?m)^test [^\n]*{module}::{case} \.\.\. ok$", ipc.stdout),
                              f"The native desktop {case} test was not executed")


if __name__ == "__main__":
    main()
