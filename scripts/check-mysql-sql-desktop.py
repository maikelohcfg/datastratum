"""Exercise SQL scopes, editor ownership, execution and cancellation through the production Tauri commands."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

from fixtures.mysql_profile import DATABASE, start
from fixtures.mysql_editor import WRITER, executions, seed
from fixtures.tls_relay import relay

TEST = "mysql_sql_ipc_tests::independent_editors_resolve_scopes_and_reconcile_native_outcomes"


def wait_for(child, check, label):
    deadline = time.monotonic() + 24
    while not check():
        if child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("Editor fixture did not reach " + label)
        time.sleep(0.025)


def exercise(binary, search, fixture, forwarding):
    root = fixture.root
    (root / "port").write_text(str(forwarding.server_address[1]))
    (root / "family").write_text(fixture.engine)
    seed(fixture)
    fixture._admin(
        f"USE {DATABASE};\nCREATE TABLE fixture_numbers (seq INT PRIMARY KEY);\n"
        "INSERT INTO fixture_numbers(seq) VALUES "
        + ",".join(f"({n})" for n in range(1, 1061))
        + f";\nINSERT INTO {DATABASE}.editor_ledger VALUES (2,0),(3,0)"
    )
    (host,) = fixture._admin(f"SELECT host FROM mysql.user WHERE user='{WRITER}'")
    account = f"'{WRITER}'@'{host}'"
    # A procedure the editor's KILL QUERY cannot find: the process list shows its
    # sub-statement, not the editor's marked CALL, and the definer as its user.
    fixture._admin(
        f"USE {DATABASE};\nDELIMITER //\nCREATE PROCEDURE editor_slow_write() SQL SECURITY DEFINER "
        "BEGIN DO SLEEP(16); UPDATE editor_ledger SET amount=amount+1 WHERE id=3; END//\n"
        "CREATE PROCEDURE editor_long_write() SQL SECURITY DEFINER "
        "BEGIN DO SLEEP(30); UPDATE editor_ledger SET amount=amount+1 WHERE id=3; END//\n"
        # Review F1: procedures that return rows and leave a transaction open.
        "CREATE PROCEDURE editor_open_rows() SQL SECURITY DEFINER "
        "BEGIN START TRANSACTION; UPDATE editor_ledger SET amount=amount WHERE id=1; "
        "SELECT id, amount FROM editor_ledger ORDER BY id; END//\n"
        "CREATE PROCEDURE editor_autocommit_rows() SQL SECURITY DEFINER "
        "BEGIN SET autocommit=0; UPDATE editor_ledger SET amount=amount WHERE id=1; "
        "SELECT id, amount FROM editor_ledger ORDER BY id; END//\n"
        # Recheck n3: the order inside the procedure decides the state after it.
        "CREATE PROCEDURE editor_commit_rows() SQL SECURITY DEFINER "
        "BEGIN START TRANSACTION; UPDATE editor_ledger SET amount=amount WHERE id=1; "
        "SELECT id, amount FROM editor_ledger ORDER BY id; COMMIT; END//\n"
        "CREATE PROCEDURE editor_rollback_rows() SQL SECURITY DEFINER "
        "BEGIN START TRANSACTION; UPDATE editor_ledger SET amount=amount+1000 WHERE id=1; "
        "SELECT amount FROM editor_ledger WHERE id=1; ROLLBACK; END//\n"
        "CREATE PROCEDURE editor_rows_then_open() SQL SECURITY DEFINER "
        "BEGIN SELECT id, amount FROM editor_ledger ORDER BY id; START TRANSACTION; END//\n"
        f"DELIMITER ;\nGRANT EXECUTE ON PROCEDURE {DATABASE}.editor_slow_write TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_long_write TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_commit_rows TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_rollback_rows TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_rows_then_open TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_open_rows TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_autocommit_rows TO {account}"
    )
    # A procedure that runs with its caller's rights: the editor's KILL QUERY can
    # stop it. Its UPDATE waits for a row lock another tab holds.
    fixture._admin(
        f"USE {DATABASE};\nCREATE TABLE editor_invoker (id INT PRIMARY KEY, n INT NOT NULL) ENGINE=InnoDB;\n"
        "INSERT INTO editor_invoker VALUES (1,0);\nDELIMITER //\n"
        "CREATE PROCEDURE editor_invoker_write() SQL SECURITY INVOKER "
        "BEGIN UPDATE editor_invoker SET n=n+1 WHERE id=1; END//\n"
        f"DELIMITER ;\nGRANT UPDATE ON {DATABASE}.editor_invoker TO {account};\n"
        f"GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_invoker_write TO {account}"
    )
    # A table only the reload's kept-for-export case writes to.
    fixture._admin(
        f"CREATE TABLE {DATABASE}.editor_kept (id INT PRIMARY KEY, n INT NOT NULL) ENGINE=InnoDB;\n"
        f"INSERT INTO {DATABASE}.editor_kept VALUES (1,0);\n"
        f"GRANT UPDATE ON {DATABASE}.editor_kept TO {account}"
    )
    # A table only the batch on a kept tab writes to, in its second statement.
    fixture._admin(
        f"CREATE TABLE {DATABASE}.editor_batch (id INT PRIMARY KEY, n INT NOT NULL) ENGINE=InnoDB;\n"
        f"INSERT INTO {DATABASE}.editor_batch VALUES (1,0);\n"
        f"GRANT UPDATE ON {DATABASE}.editor_batch TO {account}"
    )
    batch_sent = (
        "SELECT COUNT(*) FROM mysql.general_log WHERE "
        f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}' AND LOCATE('editor_batch SET n=n+1',argument)>0"
    )
    kept_sent = (
        "SELECT COUNT(*) FROM mysql.general_log WHERE "
        f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}' AND LOCATE('editor_kept SET n=n+1',argument)>0"
    )
    common = f"SUBSTRING_INDEX(user_host,'[',1)='{WRITER}' AND LOCATE('/*ds_editor_',argument)>0"
    # Run the test binary as `cargo test` would, with the native libraries it links
    # (the desktop host loads DuckDB as a shared library).
    env = {
        **os.environ,
        "DS_MYSQL_SQL_IPC": str(root),
        "DYLD_FALLBACK_LIBRARY_PATH": search,
        "LD_LIBRARY_PATH": search,
    }
    with subprocess.Popen([binary, TEST, "--ignored", "--exact", "--nocapture"], env=env) as child:
        try:
            for checkpoint in (
                "unsent",
                "sleeping",
                "interrupt",
                "commit",
                "reload",
                "reloaded",
                "kept-refused",
                "kept-ran",
                "batch-stopped",
                "batch-ran",
                "close-locked",
                "close-unlocked",
                "call-running",
                "call-closed",
                "invoker-running",
                "invoker-closed",
                "revise",
                "revision-saved",
                "long-running",
                "long-removed",
                "closed",
            ):
                wait_for(child, (root / checkpoint).exists, checkpoint)
                if checkpoint == "unsent":
                    assert fixture._admin(
                        f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}'"
                    ) == ["3"], (
                        "catalog and two editors must have distinct live connections"
                    )
                    assert fixture._admin(
                        "SELECT COUNT(*) FROM mysql.general_log WHERE " + common
                    ) == ["0"]
                elif checkpoint in ("sleeping", "interrupt", "reload", "revise"):
                    statement = {
                        "sleeping": "SELECT SLEEP(10)",
                        "interrupt": "WHERE SLEEP(10)=0",
                        "reload": "SELECT SLEEP(30)",
                        "revise": "SELECT SLEEP(3.1)",
                    }[checkpoint]
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}' "
                                f"AND INFO LIKE '%{statement}%'"
                            )
                            == ["1"]
                        ),
                        statement,
                    )
                    if checkpoint == "revise":
                        forwarding.reply_held.clear()
                        forwarding.allow_replies.clear()
                elif checkpoint == "reloaded":
                    assert fixture._admin(
                        f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}' "
                        "AND INFO LIKE '%SELECT SLEEP(30)%'"
                    ) == ["0"], "the replaced page's statement still runs"
                    assert fixture._admin(
                        f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=1"
                    ) == ["7"], "the replaced page's transaction was not rolled back"
                elif checkpoint == "kept-refused":
                    # The replaced page's Run on a tab kept for its export: refused
                    # before any statement reached the server.
                    sent = fixture._admin(kept_sent)
                    value = fixture._admin(f"SELECT n FROM {DATABASE}.editor_kept WHERE id=1")
                    print(f"kept-refused: statements received {sent}, n {value}", flush=True)
                    assert sent == ["0"], "the refused Run reached the server"
                    assert value == ["0"], "the refused Run changed the row"
                elif checkpoint == "kept-ran":
                    # The negative control: with the refusal turned off, the same Run
                    # reaches the server and commits.
                    sent = fixture._admin(kept_sent)
                    value = fixture._admin(f"SELECT n FROM {DATABASE}.editor_kept WHERE id=1")
                    print(f"kept-ran: statements received {sent}, n {value}", flush=True)
                    assert sent != ["0"], "the control Run did not reach the server"
                    assert value == ["1"], "the control Run did not commit"
                elif checkpoint in ("batch-stopped", "batch-ran"):
                    # A batch the page started before the reload, on a tab then kept for
                    # its export: its second statement is not sent; with the refusal
                    # off (the negative control) it is sent and commits.
                    sent = fixture._admin(batch_sent)
                    value = fixture._admin(f"SELECT n FROM {DATABASE}.editor_batch WHERE id=1")
                    print(f"{checkpoint}: statements received {sent}, n {value}", flush=True)
                    if checkpoint == "batch-stopped":
                        assert sent == ["0"], "the kept tab's batch sent its next statement"
                        assert value == ["0"], "the kept tab's batch wrote"
                    else:
                        assert sent != ["0"], "the control batch did not send its next statement"
                        assert value == ["1"], "the control batch did not commit"
                elif checkpoint == "close-locked":
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}' "
                                "AND INFO LIKE '%SLEEP(12)%'"
                            )
                            == ["1"]
                        ),
                        "the bounded close's statement",
                    )
                    fixture._admin(f"ALTER USER {account} ACCOUNT LOCK")
                elif checkpoint == "close-unlocked":
                    fixture._admin(f"ALTER USER {account} ACCOUNT UNLOCK")
                    still = fixture._admin(
                        f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}' "
                        "AND INFO LIKE '%SLEEP(12)%'"
                    )
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=2"
                            )
                            == ["1"]
                        ),
                        "the bounded close's write",
                    )
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}' "
                                "AND INFO LIKE '%SLEEP(12)%'"
                            )
                            == ["0"]
                        ),
                        "the bounded close's statement to end",
                    )
                    print(
                        f"bounded close: statement still running after the close: {still[0]}; "
                        "its write landed when it ended",
                        flush=True,
                    )
                elif checkpoint == "call-running":
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE 'DO SLEEP(16)%'"
                            )
                            == ["1"]
                        ),
                        "the procedure's sleep",
                    )
                elif checkpoint == "invoker-running":
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                "SELECT COUNT(*) FROM information_schema.PROCESSLIST "
                                "WHERE INFO LIKE 'UPDATE editor_invoker SET n=n+1%'"
                            )
                            == ["1"]
                        ),
                        "the invoker-rights procedure's lock wait",
                    )
                elif checkpoint == "invoker-closed":
                    # The close stopped the procedure: its UPDATE left the server and
                    # never ran, after the lock's holder rolled back.
                    waiting = fixture._admin(
                        "SELECT COUNT(*) FROM information_schema.PROCESSLIST "
                        "WHERE INFO LIKE 'UPDATE editor_invoker SET n=n+1%'"
                    )
                    value = fixture._admin(f"SELECT n FROM {DATABASE}.editor_invoker WHERE id=1")
                    print(f"invoker-closed: still running {waiting}, n {value}", flush=True)
                    assert waiting == ["0"], "the invoker-rights CALL still runs"
                    assert value == ["0"], "the invoker-rights CALL wrote"
                elif checkpoint == "long-running":
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE 'DO SLEEP(30)%'"
                            )
                            == ["1"]
                        ),
                        "the long procedure's sleep",
                    )
                elif checkpoint == "long-removed":
                    before = fixture._admin(
                        f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=3"
                    )
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE 'DO SLEEP(30)%'"
                            )
                            == ["0"]
                        ),
                        "the long procedure to end after its profile was removed",
                    )
                    after = fixture._admin(
                        f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=3"
                    )
                    print(
                        f"long CALL after its profile was removed: write {before[0]} at the removal, "
                        f"{after[0]} when it ended",
                        flush=True,
                    )
                elif checkpoint == "call-closed":
                    still = fixture._admin(
                        "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE INFO LIKE 'DO SLEEP(16)%'"
                    )
                    written = fixture._admin(
                        f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=3"
                    )
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=3"
                            )
                            == ["1"]
                        ),
                        "the procedure's write",
                    )
                    print(
                        f"close on a running CALL: procedure still running after the close: {still[0]}; "
                        f"its write before the close: {written[0]}, then 1 when it ended",
                        flush=True,
                    )
                elif checkpoint == "revision-saved":
                    wait_for(
                        child, forwarding.reply_held.is_set, "stale encrypted result"
                    )
                    forwarding.allow_replies.set()
                elif checkpoint == "commit":
                    forwarding.allow_replies.clear()
                    (root / "commit.ok").touch()
                    wait_for(
                        child,
                        forwarding.reply_held.is_set,
                        "held COMMIT acknowledgement",
                    )
                    wait_for(
                        child,
                        lambda: (
                            fixture._admin(
                                f"SELECT amount FROM {DATABASE}.editor_ledger WHERE id=1"
                            )
                            == ["7"]
                        ),
                        "committed row on a separate connection",
                    )
                    forwarding.cut(held_only=True)
                    continue
                else:
                    dispatched = [sql for _, sql in executions(fixture)]
                    assert dispatched.count("COMMIT") == 1
                    assert dispatched.count("SELECT seq, REPEAT('x',9000) AS payload FROM fixture_numbers ORDER BY seq") == 1
                    assert dispatched.count("SELECT seq FROM fixture_numbers ORDER BY seq") == 1
                    assert fixture._admin(
                        f"SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='{WRITER}'"
                    ) == ["0"], "retired editor or catalog session stayed connected"
                    skipped = fixture._admin(
                        "SELECT CONCAT(thread_id,' ',command_type) FROM mysql.general_log WHERE "
                        + common
                        + " AND command_type IN ('Query','Prepare','Execute') AND TRIM(SUBSTRING_INDEX(argument,'*/',-1))='SELECT 979979'"
                    )
                    assert not skipped, (
                        f"a stopped, queued or rejected statement was sent: {skipped}"
                    )
                (root / (checkpoint + ".ok")).touch()
            assert child.wait(timeout=15) == 0
        finally:
            forwarding.allow_replies.set()
            if child.poll() is None:
                child.terminate()
    print(
        f"{fixture.engine} {fixture.version} passed editor IPC and independent server checks.",
        flush=True,
    )


if __name__ == "__main__":
    built = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-desktop",
            "--no-run",
            "--message-format=json",
        ],
        check=True,
        stdout=subprocess.PIPE,
    )
    messages = [json.loads(line) for line in built.stdout.splitlines()]
    (binary,) = [
        r["executable"]
        for r in messages
        if r.get("executable") and r["target"]["name"] == "datastratum-desktop"
    ]
    search = os.pathsep.join(
        path.split("=", 1)[-1]
        for item in messages
        if item.get("reason") == "build-script-executed"
        for path in item.get("linked_paths", [])
    )
    for engine in ("mysql", "mariadb"):
        with tempfile.TemporaryDirectory() as tmp, start(Path(tmp), engine) as fixture:
            with relay(fixture.port) as forwarding:
                exercise(binary, search, fixture, forwarding)
