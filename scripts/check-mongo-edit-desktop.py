"""Verify guarded desktop commands, independent sessions, and single-use write receipts."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

from fixtures.mongo_browse import AUTH_DATABASE, REPO, start
from fixtures import mongo_edit as edit


def check_case(fixture, name):
    case = "mongo_edit_ipc_tests::" + name
    result = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "-p", "datastratum-desktop", case,
         "--", "--exact", "--ignored"], cwd=REPO, env={**os.environ, **edit.writer_env(fixture)},
        stdout=subprocess.PIPE, text=True,
    )
    print(result.stdout, end="", flush=True)
    result.check_returncode()
    if not re.search(r"^test " + re.escape(case) + r" \.\.\. ok$", result.stdout, re.M):
        raise RuntimeError("The desktop test was not executed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", choices=("7.0", "8.0"), default="8.0")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="datastratum-mongo-edit-ipc-") as directory:
        with start(Path(directory).resolve(), args.server, auth_database=AUTH_DATABASE,
                   edit_faults=True) as fixture:
            edit.provision(fixture)
            original = edit.capture(fixture)
            edit.start_update_count(fixture)
            check_case(fixture, "live_review_ownership")
            edit.assert_documents(fixture, original, edit.PROPOSED, "ABC")
            edits = edit.updates(fixture)
            if sorted(edits) != [[0, 0, None], [1, 1, None], [1, 1, None]]:
                raise RuntimeError("Expected one competing update, a conflict and exactly one rebased update")
            edit.lose_write_concern(fixture)
            check_case(fixture, "live_unknown_is_read_only_to_verify")
            edit.assert_documents(fixture, original, edit.UNCERTAIN, "ABC")
            if len(edit.updates(fixture)) != len(edits) + 1:
                raise RuntimeError("Verification or a duplicate receipt request dispatched a write")
            check_case(fixture, "live_journal_refusal_and_close_recovery")
            edit.assert_documents(fixture, original, edit.UNCERTAIN + 1, "ABC")
            if len(edit.updates(fixture)) != len(edits) + 2:
                raise RuntimeError("A refused journal admission or reconnect dispatched another write")
            print(f"MongoDB {fixture.version}: two desktop sessions, conflict and rebase, "
                  "duplicate Apply, an uncertain acknowledgement, fresh verification and journal recovery passed. "
                  "Independent BSON and server operation counts matched.")


if __name__ == "__main__":
    main()
