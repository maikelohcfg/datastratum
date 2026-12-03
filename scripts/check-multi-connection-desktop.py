"""Hold PostgreSQL development and staging, MySQL and a SQLite file open in one desktop process.

The native proof drives the real command handlers with the workspace header. This observer
confirms each checkpoint from the database side: pg_stat_activity on both PostgreSQL fixtures
and the processlist of a disposable verified-TLS MySQL server on port 21020.

    python3 scripts/fixtures/manage.py up --profile relational
    python3 scripts/check-multi-connection-desktop.py
"""
from pathlib import Path
import json
import os
import subprocess
import tempfile
import time

import fixtures.mysql_profile as mysql_profile
from fixtures.manage import ROLES, STATE, TARGETS, pg, settings

TEST = "workspaces::live_proof::several_connections_stay_open_isolated_and_close_cleanly"
CARGO = ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", "--features", "fixtures", TEST]
MYSQL_PORT = 21020
READER = ROLES["reader"]


def pinned_port(run):
    # The shared MySQL harness publishes an ephemeral port; this proof keeps to 21000-21099.
    def wrapped(*args, **kwargs):
        args = tuple(f"127.0.0.1:{MYSQL_PORT}:3306" if a == "127.0.0.1::3306" else a for a in args)
        return run(*args, **kwargs)
    return wrapped


def backends(target):
    rows = pg(target, "SELECT pid, coalesce(state, ''), backend_start FROM pg_stat_activity "
              f"WHERE usename = '{READER}' ORDER BY pid;", capture=True)
    return {int(pid): state for pid, state, _ in (line.split("|") for line in rows.splitlines() if line)}


def wait_for(child, path):
    deadline = time.monotonic() + 120
    while not path.exists():
        if child.poll() is not None or time.monotonic() > deadline:
            raise RuntimeError(f"Native proof stopped before {path.name} ({child.poll()})")
        time.sleep(.1)


def private_file(path, text):
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as out:
        out.write(text)


def observe(step, fixture, log):
    seen = {"step": step, "development": backends("development"), "staging": backends("staging"),
            "mysql": fixture.sessions()}
    log.append(seen)
    print(json.dumps({k: (v if k in ("step", "mysql") else {str(p): s for p, s in v.items()}) for k, v in seen.items()}))
    return seen


def exercise(binary, libraries, root, fixture):
    values = settings()
    for target, (_, prefix) in TARGETS.items():
        private_file(root / f"{target}.port", values[f"DS_{prefix.upper()}_PORT"])
        private_file(root / f"{target}.user", READER)
        private_file(root / f"{target}.password", (STATE / f"{prefix}-reader").read_text().strip())
    (fixture.root / "port").write_text(str(fixture.port))
    before = observe("before", fixture, [])
    assert not before["development"] and not before["staging"] and not before["mysql"], before
    log = []
    # Run the test binary as `cargo test` would, with the native libraries it links.
    search = os.pathsep.join(libraries)
    with subprocess.Popen([binary, TEST, "--ignored", "--exact", "--test-threads=1"], env={
            **os.environ, "DATASTRATUM_MULTI_PROOF": str(root),
            "DYLD_FALLBACK_LIBRARY_PATH": search, "LD_LIBRARY_PATH": search}) as child:
        try:
            wait_for(child, root / "opened")
            seen = observe("opened", fixture, log)
            dev_pid = int((root / "dev-pid").read_text())
            # Development: the catalog session and the editor holding the transaction.
            assert seen["development"].get(dev_pid) == "idle in transaction", seen
            assert len(seen["development"]) == 2, seen
            assert len(seen["staging"]) == 1, seen
            assert len(seen["mysql"]) == 1, seen
            (root / "opened.ok").touch()

            wait_for(child, root / "queried")
            seen = observe("queried", fixture, log)
            staging_pid = int((root / "staging-pid").read_text())
            assert seen["development"].get(dev_pid) == "idle in transaction", seen
            assert staging_pid in seen["staging"] and staging_pid not in seen["development"], seen
            assert dev_pid not in seen["staging"] and len(seen["staging"]) == 2, seen
            assert len(seen["mysql"]) == 1, seen
            (root / "queried.ok").touch()

            wait_for(child, root / "mysql-closed")
            after = observe("mysql-closed", fixture, log)
            assert after["mysql"] == [], after
            assert after["development"] == seen["development"], after
            assert after["staging"] == seen["staging"], after
            (root / "mysql-closed.ok").touch()

            wait_for(child, root / "closed")
            deadline = time.monotonic() + 10
            while True:
                closed = observe("closed", fixture, log)
                if not closed["development"] and not closed["staging"] or time.monotonic() > deadline:
                    break
                time.sleep(.25)
            assert not closed["development"] and not closed["staging"] and not closed["mysql"], closed
            (root / "closed.ok").touch()
            assert child.wait(timeout=60) == 0
        finally:
            if child.poll() is None:
                child.terminate()
    return log


if __name__ == "__main__":
    mysql_profile.run = pinned_port(mysql_profile.run)
    build = subprocess.run([*CARGO, "--no-run", "--message-format=json"], check=True, capture_output=True, text=True)
    messages = [json.loads(line) for line in build.stdout.splitlines()]
    binary, = [m["executable"] for m in messages if m.get("executable") and m["target"]["name"] == "datastratum-desktop"]
    libraries = [path.split("=", 1)[-1] for m in messages if m.get("reason") == "build-script-executed"
                 for path in m.get("linked_paths", [])]
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        (root / "mysql").mkdir()
        with mysql_profile.start(root / "mysql", "mysql") as fixture:
            exercise(binary, libraries, root, fixture)
            print(f"PostgreSQL development and staging, {fixture.engine} {fixture.version} on {fixture.port} "
                  "and a SQLite file held open together; isolation, disconnect and shutdown verified.")
