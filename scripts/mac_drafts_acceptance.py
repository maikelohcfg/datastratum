"""Verify temporary editor behavior in two launches of the packaged Mac workbench."""

import os
import sqlite3


def verify(executable, password, root, port, screenshot, *, run, repo, host):
    state = root / "mac-private-drafts-state"
    env = dict(os.environ, PGHOST=host, PGHOSTADDR="127.0.0.1", PGPORT=str(port),
               PGUSER="ds_shell_reader", PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"),
               PGPASSWORD=password, DATASTRATUM_STATE_DIR=str(state))
    program = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve())]
    capture = ["--screenshot", str(screenshot.resolve())] if screenshot else []
    run(*program, "--drafts", *capture, cwd=repo, env=env, timeout=240)
    run(*program, "--drafts-restart", cwd=repo, env=env, timeout=240)
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as audit:
        executions = audit.execute("SELECT state FROM operation WHERE actor='desktop' AND action='sql'").fetchall()
    if executions != [("completed",)]:
        raise RuntimeError("Expected only the explicit fixture query across both packaged launches")
    if list(state.glob("private-drafts.sqlite*")) or list(state.glob("query-history.sqlite*")):
        raise RuntimeError("The temporary editor unexpectedly created a private persistence store")
    for file in state.glob("activity.sqlite*"):
        if file.is_file() and b"mac-private-draft-transient-only" in file.read_bytes():
            raise RuntimeError("An unsubmitted temporary edit reached the activity journal")
    print("Verified a TLS query in a temporary Mac editor, an empty editor after relaunch, "
          "one explicit execution, and no persistent draft or history file.", flush=True)
