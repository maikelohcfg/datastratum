"""Run release scenario 2 (million-row table) through the packaged Debian desktop and a disposable TLS PostgreSQL server."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import secrets
import shutil
import subprocess
import tempfile
import time
import uuid

from scale_evidence import partial_csv_progress, verify_activity, verify_csv


ROOT = Path(__file__).resolve().parents[1]
GUEST = ROOT / "infrastructure/linux-smoke"
DATABASE = "ds_scale"
WRITER = "ds_scale_writer"
PEER = "ds_scale_peer"
LOCK = "classid=74041 AND objid=17 AND objsubid=2"


def client(server, database=DATABASE, role="postgres"):
    return ["docker", "exec", "-i", server, "psql", "-XqAt", "-v", "ON_ERROR_STOP=1",
            "-U", role, "-d", database]


def sql(server, statement, database=DATABASE, role="postgres", timeout=20):
    result = subprocess.run(client(server, database, role), input=statement, text=True,
                            capture_output=True, check=False, timeout=timeout)
    if result.returncode:
        if "PASSWORD" in statement:
            raise RuntimeError("Could not create the disposable scale database roles")
        raise RuntimeError("Scale fixture query failed: " + result.stderr.strip()[:1000])
    return result.stdout.strip()


def seed(server, password):
    sql(server, f"""CREATE DATABASE {DATABASE};
        CREATE ROLE {WRITER} LOGIN PASSWORD '{password}';
        CREATE ROLE {PEER} LOGIN;""", database="postgres")
    # The canonical seed expects one freshly initialized fixture identity. Its
    # own row lock and null-size check protect against seeding over existing data.
    sql(server, """REVOKE CREATE ON SCHEMA public FROM PUBLIC;
        CREATE SCHEMA ds_fixture_control;
        CREATE TABLE ds_fixture_control.identity (
            target text PRIMARY KEY, size text
        );
        INSERT INTO ds_fixture_control.identity VALUES ('development', NULL);""")
    print("Seeding the disposable PostgreSQL database with the canonical large fixture.", flush=True)
    subprocess.run([*client(server), "-v", "target=development", "-v", "size=large", "-v", "customers=100000",
                    "-v", "products=10000", "-v", "orders=1000000"],
                   input=(ROOT / "fixtures/postgres/seed.sql").read_text(), text=True,
                   stdout=subprocess.DEVNULL, check=True, timeout=420)
    sql(server, (ROOT / "fixtures/postgres/scale-acceptance.sql").read_text(), timeout=120)
    counts = sql(server, """SELECT (SELECT count(*) FROM orders), (SELECT count(*) FROM customers),
        (SELECT count(*) FROM order_items), (SELECT size FROM ds_fixture_control.identity)""")
    if counts != "1000000|100000|3000000|large":
        raise RuntimeError("The large fixture did not match its expected counts: " + counts)


def until(description, predicate, alive, timeout=150):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        alive()
        observed = predicate()
        if observed:
            return observed
        time.sleep(.12)
    raise RuntimeError("Timed out waiting for " + description)


@contextmanager
def gate(server, alive):
    # Closing the psql input ends this one connection and releases its lock.
    app = "ds_scale_gate_" + uuid.uuid4().hex[:8]
    command = client(server)
    command[3:3] = ["-e", "PGAPPNAME=" + app]
    holder = subprocess.Popen(command, stdin=subprocess.PIPE, text=True, stdout=subprocess.DEVNULL)
    try:
        holder.stdin.write("SELECT pg_advisory_lock(74041,17);\n")
        holder.stdin.flush()

        def granted():
            if holder.poll() is not None:
                raise RuntimeError("The scale fixture lock holder exited")
            return sql(server, f"""SELECT count(*) FROM pg_locks JOIN pg_stat_activity USING(pid)
                WHERE locktype='advisory' AND {LOCK} AND granted AND application_name='{app}'""") == "1"

        until("the fixture lock holder", granted, alive, timeout=120)
        yield
    finally:
        holder.stdin.close()
        try:
            holder.wait(timeout=15)
        except subprocess.TimeoutExpired:
            holder.terminate()
            holder.wait(timeout=5)


def blocked_pid(server):
    return sql(server, f"""SELECT a.pid FROM pg_locks l JOIN pg_stat_activity a USING(pid)
        JOIN pg_stat_ssl s USING(pid)
        WHERE l.locktype='advisory' AND {LOCK} AND NOT l.granted AND l.mode='ShareLock'
          AND a.datname='{DATABASE}' AND a.usename='{WRITER}' AND a.state='active'
          AND s.ssl AND EXISTS (SELECT FROM pg_stat_activity h
              WHERE h.pid=ANY(pg_blocking_pids(a.pid)) AND h.application_name LIKE 'ds_scale_gate_%')""")


def cancelled_backend(server, pid):
    # Inspect the same backend while the fixture still holds the exclusive lock.
    # An idle, retained connection is sufficient if its transaction has ended.
    status = sql(server, f"""SELECT COALESCE((SELECT CASE
        WHEN state='idle' AND xact_start IS NULL AND NOT EXISTS (
            SELECT FROM pg_locks WHERE pid={pid} AND locktype='advisory' AND {LOCK}
        ) THEN 'idle' ELSE 'in use (' || state || ')' END
        FROM pg_stat_activity WHERE pid={pid}), 'disconnected')""")
    if status not in ("idle", "disconnected"):
        raise RuntimeError(f"Desktop confirmed cancellation while PostgreSQL backend {pid} remained {status}")
    return status


def checkpoint(server, capture, alive):
    pid = until("the streaming job's PostgreSQL snapshot to reach order 16385",
                lambda: blocked_pid(server), alive, timeout=60)
    if not pid.isdecimal():
        raise RuntimeError("Expected exactly one TLS export waiting at the fixture lock")

    def written():
        partials = list(capture.glob(".datastratum-*.partial"))
        return partials[0].stat().st_size if len(partials) == 1 else 0

    size = until("the export writer to place completed batches on disk", written, alive, timeout=20)
    return int(pid), size


def check_orders(server, expected, expected_events):
    statuses = sql(server, "SELECT id,status FROM orders WHERE id IN (1,2,999995) ORDER BY id").splitlines()
    events = sql(server, """SELECT actor,order_id,before_status,after_status
        FROM ds_scale_evidence.changes ORDER BY seq""").splitlines()
    if statuses != expected or events != expected_events:
        raise RuntimeError(f"Unexpected committed orders {statuses!r} or change records {events!r}")


def coordinate(server, capture, alive):
    def request(name):
        until(name + " from the packaged desktop", (capture / (name + ".request")).is_file, alive)

    def acknowledge(name):
        (capture / (name + ".ok")).touch()

    peer_events = [f"{PEER}|2|shipped|open", f"{PEER}|999995|shipped|refunded"]
    combined = [*peer_events, f"{WRITER}|1|paid|refunded", f"{WRITER}|2|open|refunded"]
    with gate(server, alive):
        request("export-blocked")
        first, first_bytes = checkpoint(server, capture, alive)
        locked = time.monotonic()
        acknowledge("export-blocked")
        request("staged")
        check_orders(server, ["1|paid", "2|shipped", "999995|shipped"], [])
        # The far-tail edit verifies snapshot isolation even for a row the
        # blocked export has yet to reach. The two staged rows are near its head.
        sql(server, """BEGIN;
            UPDATE orders SET status='open' WHERE id=2 AND status='shipped';
            UPDATE orders SET status='refunded' WHERE id=999995 AND status='shipped';
            COMMIT;""", role=PEER)
        acknowledge("staged")
        request("rolled-back")
        check_orders(server, ["1|paid", "2|open", "999995|refunded"], peer_events)
        acknowledge("rolled-back")
        request("committed")
        check_orders(server, ["1|refunded", "2|refunded", "999995|refunded"], combined)
        transactions = sql(server, f"SELECT count(DISTINCT transaction_id) FROM ds_scale_evidence.changes WHERE actor='{WRITER}'")
        if transactions != "1" or blocked_pid(server) != str(first):
            raise RuntimeError("Both reviewed writes must commit together while the same export is still active")
        acknowledge("committed")
        request("release-export")
    held_ms = round((time.monotonic() - locked) * 1000)
    acknowledge("release-export")

    # Arm the next export while the UI waits for the published file. The app
    # releases its shared lock at the end of the first snapshot.
    with gate(server, alive):
        request("cancel-blocked")
        second, second_bytes = checkpoint(server, capture, alive)
        if first == second:
            raise RuntimeError("Expected the replacement to use a fresh PostgreSQL backend")
        partial, = capture.glob(".datastratum-*.partial")
        with partial.open("rb") as reader:
            def completed_prefix():
                prefix = partial_csv_progress(reader)
                return prefix if prefix["rows"] else None

            before_cancel = until("completed rows in the replacement CSV", completed_prefix, alive, timeout=20)
            # Unix keeps this read-only descriptor valid after the writer unlinks
            # its file. Windows file sharing requires the reader to close first.
            if os.name != "posix":
                reader.close()
            (capture / "replacement-prefix.json").write_text(json.dumps(before_cancel))
            acknowledge("cancel-blocked")
            request("cancelled")
            status = cancelled_backend(server, second)
            final_partial = None if reader.closed else partial_csv_progress(reader)
            if final_partial is not None and final_partial["bytes"] != os.fstat(reader.fileno()).st_size:
                raise RuntimeError("The stopped CSV ended with an incomplete row")
            acknowledge("cancelled")
    return {"firstPartialBytesAtGate": first_bytes, "cancelledPartialBytesAtGate": second_bytes,
            "firstGateObservedMs": held_ms, "ordersAfterRollback": ["paid", "open"],
            "ordersAfterCommit": ["refunded", "refunded"], "farOrderChangedDuringSnapshot": 999995,
            "replacementBeforeCancel": before_cancel, "replacementAtStop": final_partial,
            "backendAfterCancellation": status}


def verify(package, root, server, network, host, evidence=None):
    capture = root / "scale-capture"
    capture.mkdir(mode=0o700)
    # The only other writer is the disposable, unprivileged container user.
    # The parent TemporaryDirectory is accessible only to the current host user.
    capture.chmod(0o777)
    snapshot = root / "scale-desktop.deb"
    shutil.copyfile(package, snapshot)
    digest = hashlib.sha256()
    with snapshot.open("rb") as data:
        while chunk := data.read(1024 * 1024):
            digest.update(chunk)
    checksum = digest.hexdigest()
    password = secrets.token_hex(32)
    seed(server, password)
    name = "datastratum-workbench-scale-" + uuid.uuid4().hex[:12]
    command = ["docker", "run", "--rm", "--init", "-i", "--name", name, "--pull=never",
               "--platform", "linux/amd64", "--user", "smoketest", "--network", network,
               "--label", "org.datastratum.test=m2-scale", "--shm-size=256m"]
    inputs = {"desktop.deb": snapshot, "ca.crt": root / "ca.crt"}
    for filename in ("scale-deb.sh", "scale-ui.py", "profile-ui.py", "scale_edits.py", "scale_memory.py"):
        inputs[filename] = GUEST / filename
    for filename, path in inputs.items():
        command.extend(["--mount", f"type=bind,src={path},dst=/input/{filename},readonly"])
    command.extend(["--mount", f"type=bind,src={capture},dst=/capture", "-e", "PGHOST=" + host, "-e", "PGPORT=5432",
                    "-e", "PGDATABASE=" + DATABASE, "-e", "PGUSER=" + WRITER, "-e", "PGSSLROOTCERT=/input/ca.crt",
                    "datastratum-linux-smoke-env:1.96.1-amd64", "/bin/bash", "/input/scale-deb.sh"])
    desktop = subprocess.Popen(command, stdin=subprocess.PIPE, text=True)
    try:
        desktop.stdin.write(password + "\n")
        desktop.stdin.close()

        def alive():
            if desktop.poll() is not None:
                raise RuntimeError(f"The packaged scale workflow exited early ({desktop.returncode})")

        observation = coordinate(server, capture, alive)
        if desktop.wait(timeout=120) != 0:
            raise RuntimeError("The packaged scale workflow failed after cancellation")
    finally:
        if desktop.poll() is None:
            subprocess.run(["docker", "rm", "-f", name], capture_output=True, timeout=20)
            desktop.wait(timeout=15)
    artifact = verify_csv(capture / "orders.csv")
    journal = verify_activity(capture / "state")
    if (journal["publishedBytes"], journal["publishedSha256"]) != (artifact["bytes"], artifact["sha256"]):
        raise RuntimeError("The final CSV differs from the published file selected for replacement")
    written = {"rows": journal["cancelledCheckpointRows"], "bytes": journal["cancelledCheckpointBytes"]}
    before_cancel = observation["replacementBeforeCancel"]
    if written["bytes"] is None or any(written[k] < before_cancel[k] for k in written):
        raise RuntimeError(f"Cancelled export recorded {written}, but its CSV already contained {before_cancel}")
    final_partial = observation["replacementAtStop"]
    if final_partial is not None and written != final_partial:
        raise RuntimeError(f"Cancelled export recorded {written}, but its final temporary CSV contained {final_partial}")
    server_version = sql(server, "SHOW server_version")
    report = {"packageSha256": checksum, "packageBytes": snapshot.stat().st_size,
              "postgresql": server_version, "guest": "Debian 12 amd64", "host": platform.platform(),
              "csv": artifact, "journal": journal, "serverChecks": observation,
              "ui": json.loads((capture / "ui-metrics.json").read_text()),
              "memory": json.loads((capture / "memory.json").read_text())}
    encoded = json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False) + "\n"
    if evidence:
        evidence.mkdir(parents=True, exist_ok=True)
        directory = Path(tempfile.mkdtemp(prefix="run-", dir=evidence)).resolve()
        shutil.copyfile(capture / "conflict.png", directory / "conflict.png")
        (directory / "metrics.json").write_text(encoded)
        print("Scale evidence:", directory, flush=True)
    print(encoded, flush=True)
