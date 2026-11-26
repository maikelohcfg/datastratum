"""Check guarded Redis and Valkey edits through Tauri commands using saved DB 1 profiles."""

import argparse
from contextlib import nullcontext
import os
from pathlib import Path
import subprocess
import tempfile
import threading
import time

from fixtures import key_edit as edit
from fixtures.key_browser import REPO, start


def case(fixture, mode, bridge, gate):
    role = "reader" if fixture.engine == "redis" else "noinfo"
    expires = edit.provision(fixture, role)
    baseline = edit.counts(fixture)
    cases = {
        "guarded": "live_guarded_write_and_ownership",
        "unknown": "live_unknown_and_fresh_verification",
        "journal": "live_private_journal_admission_and_settlement",
        "empty": "live_empty_capture_distinguishes_missing",
        "revision": "live_saved_revision_changes_before_exec",
    }
    name = "key_edit_ipc_tests::" + cases[mode]
    env = {
        **os.environ,
        **fixture.env(role),
        "DS_KEY_TEST_ENGINE": fixture.engine,
        "DS_KEY_EDIT_CONTROL": str(bridge),
    }
    if gate:
        env["DS_KEY_PORT"] = str(gate.port)
    command = [
        "cargo",
        "test",
        "--locked",
        "--offline",
        "-p",
        "datastratum-desktop",
        name,
        "--",
        "--exact",
        "--ignored",
    ]
    with (
        tempfile.TemporaryFile() as output,
        subprocess.Popen(command, cwd=REPO, env=env, stdout=output, stderr=subprocess.STDOUT) as child,
    ):
        phases = {
            "guarded": [
                ("original-reviewed", edit.ORIGINAL, (0, 0)),
                ("rebased-reviewed", edit.RIVAL, (1, 1)),
                ("applied", edit.PROPOSED, (2, 2)),
                ("deny-watch", edit.PROPOSED, (2, 2)),
                ("denied", edit.PROPOSED, (2, 2)),
            ],
            "unknown": [
                ("drop-exec-reply", edit.ORIGINAL, (0, 0)),
                ("unknown", edit.UNCERTAIN, (1, 1)),
                ("verified", edit.UNCERTAIN, (2, 1)),
            ],
            "journal": [
                ("journal-refused", edit.ORIGINAL, (0, 0)),
                ("terminal-deferred", edit.PROPOSED, (1, 1)),
                ("terminal-recovered", edit.PROPOSED, (1, 1)),
            ],
            "empty": [
                ("recreate-empty", None, None),
                ("deny-empty-enrichment", b"", None),
                ("empty-finished", b"", None),
            ],
            "revision": [("revision-refused", edit.ORIGINAL, (0, 0))],
        }[mode]
        try:
            for index, (phase, value, writes) in enumerate(phases):
                edit.checkpoint(bridge, child, phase, timeout=300 if index == 0 else 45)
                if value is not None:
                    edit.observed(fixture, expires, value)
                measured = tuple(a - b for a, b in zip(edit.counts(fixture), baseline))
                if writes is not None:
                    assert measured == writes, f"Unexpected EXEC/SET count at {phase}: {measured}"
                else:
                    assert measured[1] == int(phase != "recreate-empty"), (
                        "The empty read dispatched an unexpected SET"
                    )
                if phase == "original-reviewed":
                    edit.compete(fixture)
                elif phase == "deny-watch":
                    assert fixture.admin("ACL", "SETUSER", "ds_" + role, "-watch") == b"OK"
                elif phase == "unknown":
                    assert gate.dropped.is_set(), "The relay did not witness and withhold the successful EXEC reply"
                elif phase == "recreate-empty":
                    with fixture.admin_session() as admin:
                        assert admin("SELECT", 1) == b"OK" and admin("EXISTS", edit.KEY) == 0
                        assert admin("SET", edit.KEY, b"", "PXAT", expires) == b"OK"
                elif phase == "deny-empty-enrichment":
                    assert fixture.admin("ACL", "SETUSER", "ds_" + role, "-multi") == b"OK"
                elif phase == "revision-refused":
                    expected = ["WATCH", "TYPE", "GETRANGE", "MULTI", "SET", "DISCARD"]
                    assert any(expected == row[-len(expected) :] for row in gate.commands), (
                        "No native DISCARD after the queued SET"
                    )
                    assert all("EXEC" not in row for row in gate.commands), "A stale saved revision sent EXEC"
                edit.confirm(bridge, phase)
            if child.wait(timeout=45) != 0:
                raise RuntimeError("Guarded Tauri test failed")
            output.seek(0)
            if f"test {name} ... ok".encode() not in output.read():
                raise RuntimeError("The requested ignored Tauri test did not run")
        except BaseException:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=8)
            output.seek(0)
            print(output.read().decode(errors="replace")[-5000:], flush=True)
            raise
    print(
        f"{fixture.engine} {fixture.version} {mode}: saved-profile IPC, exact bytes, unchanged absolute expiry "
        "and expected independent EXEC/SET counts passed.",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engine", choices=("redis", "valkey"))
    parser.add_argument("--image", help="Use a digest-pinned fixture image for this family")
    parser.add_argument(
        "--case", choices=("guarded", "unknown", "journal", "empty", "revision", "all"), default="all"
    )
    args = parser.parse_args()
    for mode in ("guarded", "unknown", "journal", "empty", "revision") if args.case == "all" else (args.case,):
        with tempfile.TemporaryDirectory(prefix="datastratum-guarded-key-") as private:
            root = Path(private)
            with start(root, args.engine, image=args.image) as fixture:
                bridge = root / "control"
                bridge.mkdir(mode=0o700)
                if mode == "empty":
                    gone = threading.Event()

                    def vanish():
                        if not gone.is_set():
                            gone.set()
                            with fixture.admin_session() as admin:
                                assert admin("SELECT", "1") == b"OK" and admin("DEL", edit.KEY) == 1

                    gate = edit.live_relay(fixture, "observe-empty", before_getrange=vanish)
                elif mode == "revision":

                    def after_queued():
                        (bridge / "set-queued").touch()
                        deadline = time.monotonic() + 7
                        while not (bridge / "changed-revision").is_file():
                            if time.monotonic() > deadline:
                                raise RuntimeError("The independent saved profile did not commit its next revision")
                            time.sleep(0.01)

                    gate = edit.live_relay(fixture, "profile-race", after_queued_set=after_queued)
                else:
                    gate = edit.lost_reply_relay(fixture) if mode == "unknown" else nullcontext(None)
                with gate as connection:
                    case(fixture, mode, bridge, connection)
