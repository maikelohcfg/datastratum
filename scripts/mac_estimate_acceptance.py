"""Compare the packaged macOS Plan view and its journal to the disposable PostgreSQL fixture."""

import json
import os
import sqlite3


def verify(executable, password, root, port, database, screenshot, *, run, repo, host):
    reference = run(
        "docker", "exec", "-i", database, "psql", "-XqtA", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "postgres",
        input=("SET ROLE ds_shell_reader;\n"
               "EXPLAIN (ANALYZE FALSE, FORMAT JSON) SELECT count(*) FROM public.desktop_tls_sample "
               "WHERE sample_id=74041::integer AND 'ds-mac-estimate-private'::text IS NOT NULL;\n"),
        text=True, capture_output=True,
    )
    plan = json.loads(reference.stdout, parse_float=str, parse_int=str)[0]["Plan"]
    scan, = plan["Plans"]
    if plan["Node Type"] != "Aggregate" or (scan["Node Type"], scan["Relation Name"]) != ("Seq Scan", "desktop_tls_sample"):
        raise RuntimeError("Unexpected official PostgreSQL plan for the throwaway table and selected count")
    state = root / "mac-estimate-state"
    env = dict(os.environ, PGHOST=host, PGHOSTADDR="127.0.0.1", PGPORT=str(port), PGUSER="ds_shell_reader",
               PGDATABASE="postgres", PGSSLROOTCERT=str(root / "ca.crt"), PGPASSWORD=password,
               DATASTRATUM_STATE_DIR=str(state))
    for prefix, node in (("DS_MAC_PLAN_ROOT", plan), ("DS_MAC_PLAN_SCAN", scan)):
        for key, native in (("COST", "Total Cost"), ("ROWS", "Plan Rows"), ("WIDTH", "Plan Width")):
            env[f"{prefix}_{key}"] = node[native]
    command = ["bash", "scripts/macos-sql-ui.sh", str(executable.resolve()), "--estimate"]
    if screenshot:
        command.extend(["--screenshot", str(screenshot.resolve())])
    run(*command, cwd=repo, env=env, timeout=240)
    with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as journal:
        records = journal.execute("SELECT action,state,id,session_id,connection_id,revision FROM operation "
                                  "WHERE actor='desktop' AND action IN ('sql','estimate') ORDER BY rowid").fetchall()
        if [row[:2] for row in records] != [("sql", "completed"), ("estimate", "completed"), ("estimate", "failed")]:
            raise RuntimeError("Expected one ordinary SQL result and the two separately requested estimates")
        if len({row[3:] for row in records}) != 1:
            raise RuntimeError("The estimates and original SQL used different native editor targets")
        for _, terminal, identifier, *_ in records[1:]:
            events = journal.execute("SELECT state,affected_rows FROM event WHERE operation_id=? ORDER BY seq",
                                     (identifier,)).fetchall()
            if events != [("queued", None), ("running", None), (terminal, None)]:
                raise RuntimeError("The native estimate's journal recorded an unexpected transition or affected count")
        for path in state.glob("activity.sqlite*"):
            if path.is_file():
                data = path.read_bytes()
                if any(value in data for value in (b"ds-mac-estimate-private", b"ds-mac-estimate-invalid", b"mac-estimate-unselected")):
                    raise RuntimeError("The private fixture SQL or a supplied value appeared in the journal")
    print(f"macOS verified {plan['Node Type']} cost {plan['Total Cost']}, {plan['Plan Rows']} row(s), "
          f"{plan['Plan Width']} bytes; {scan['Node Type']} cost {scan['Total Cost']}, {scan['Plan Rows']} row(s), "
          f"{scan['Plan Width']} bytes. One prior SQL result, a completed estimate and a failed estimate shared one editor.",
          flush=True)
