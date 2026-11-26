"""Match the packaged macOS Query history interaction against its two local SQLite stores."""

import os
import sqlite3


def verify(executable, password, root, port, screenshot, *, run, repo, host):
    state = root / "mac-history-state"
    env = dict(os.environ, PGHOST=host, PGHOSTADDR="127.0.0.1", PGPORT=str(port), PGUSER="ds_shell_reader",
               PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"), PGPASSWORD=password,
               DATASTRATUM_STATE_DIR=str(state))
    command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--history"]
    if screenshot:
        command.extend(["--screenshot", str(screenshot.resolve())])
    run(*command, cwd=repo, env=env, timeout=240)
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as audit:
        runs = audit.execute("SELECT id,session_id,connection_id,revision,state FROM operation "
                             "WHERE actor='desktop' AND action='sql'").fetchall()
    if len(runs) != 1 or runs[0][-1] != "completed":
        raise RuntimeError("Opening and inspecting the second draft must leave one completed SQL statement")
    with sqlite3.connect((state / "query-history.sqlite").as_uri() + "?mode=ro", uri=True) as history:
        recorded = history.execute("SELECT id,session,connection,revision FROM entry").fetchall()
        templates = history.execute("SELECT body FROM template").fetchall()
    if recorded != [runs[0][:4]] or len(templates) != 1:
        raise RuntimeError("Expected one local template matching the original SQL editor's audit receipt")
    if not all(key in templates[0][0] for key in ("public.desktop_tls_sample", ":history_value_1", ":sample")):
        raise RuntimeError("The template did not preserve the target and unbound placeholders")
    for pattern in ("activity.sqlite*", "query-history.sqlite*"):
        for file in state.glob(pattern):
            if file.is_file():
                contents = file.read_bytes()
                if any(marker in contents for marker in (b"ds-history-private", b"ds-history-comment",
                                                         b"ds-history-bound-a775", b"DS-HISTORY-BOUND-A775")):
                    raise RuntimeError("A literal, comment, bound value or result was retained in the local stores")
    print("Verified one completed PostgreSQL statement, a matching private template and an unsent "
          "second SQL draft with both parameters unset.", flush=True)
