"""Qualify an unread MySQL COMMIT through a locally installed DataStratum Debian package."""

import argparse
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from customer_transfer_acceptance import desktop_command
from fixtures.customer_transfer import start


def wait_for(proc, description, test, timeout=180):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = test()
        if value:
            return value
        if proc.poll() is not None:
            raise RuntimeError("The installed workbench exited before " + description)
        time.sleep(0.2)
    raise RuntimeError("Timed out waiting for " + description)


def interrupt_commit(fixture, shared, proc):
    target = fixture.target

    def requested(stage):
        wait_for(proc, stage, (shared / (stage + ".request")).exists)

    def confirm(stage):
        (shared / (stage + ".ok")).touch()

    requested("arm")
    target(
        "INSTALL PLUGIN rpl_semi_sync_source SONAME 'semisync_source.so'; "
        "SET GLOBAL rpl_semi_sync_source_timeout=300000; "
        "SET GLOBAL rpl_semi_sync_source_wait_no_replica=ON; "
        "SET GLOBAL rpl_semi_sync_source_enabled=ON"
    )
    try:
        confirm("arm")
        requested("commit-waiting")
        writer = wait_for(
            proc,
            "MySQL application writer at its COMMIT barrier",
            lambda: target(
                "SELECT ID FROM information_schema.PROCESSLIST WHERE USER='ds_transfer' "
                "AND STATE='Waiting for semi-sync ACK from replica' AND INFO='COMMIT'"
            ),
        )
        assert writer.isdecimal()
        assert (
            target(
                "SHOW GLOBAL STATUS LIKE 'Rpl_semi_sync_source_wait_sessions'"
            ).split()[-1]
            == "1"
        )
        print(
            "Observed ds_transfer dispatch COMMIT to MySQL; its server thread is waiting for a replica ACK.",
            flush=True,
        )
        confirm("commit-waiting")
        requested("desktop-exited")
        # The same server thread must still be withholding the ACK after the process died.
        assert (
            target(
                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='ds_transfer' "
                f"AND ID={int(writer)} AND STATE='Waiting for semi-sync ACK from replica' AND INFO='COMMIT'"
            )
            == "1"
        )
    finally:
        target("SET GLOBAL rpl_semi_sync_source_enabled=OFF")
    wait_for(
        proc,
        "the old MySQL writer to close",
        lambda: (
            target(
                "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER='ds_transfer' "
                f"AND ID={int(writer)}"
            )
            == "0"
        ),
    )
    assert (
        target(
            "SELECT COUNT(*) FROM datastratum_fixture.customers WHERE id BETWEEN 1 AND 1000"
        )
        == "1000"
    )
    assert target("SELECT COUNT(*) FROM datastratum_fixture.customers") == "1001"
    print(
        "Closed the desktop before the server released its ACK. "
        "Fresh owner read found exactly one committed chunk and the original sentinel.",
        flush=True,
    )
    confirm("desktop-exited")
    requested("resume-review")
    assert target("SELECT COUNT(*) FROM datastratum_fixture.customers") == "1001"
    print(
        "Fresh-session verification left the remaining 1,007 rows untouched while resume awaited approval.",
        flush=True,
    )
    confirm("resume-review")


def run(package, screenshot):
    if not package.is_file() or package.suffix != ".deb":
        raise ValueError("Supply the path to the DataStratum Debian package")
    with tempfile.TemporaryDirectory(prefix="ds-transfer-interruption-") as directory:
        temp = Path(directory)
        shared = temp / "shared"
        shared.mkdir()
        shared.chmod(0o777)
        with start(temp, linux=True, size=2007) as fixture:
            command = desktop_command(package, fixture, temp, shared, recovery=True)
            with subprocess.Popen(command, stdin=subprocess.PIPE) as proc:
                proc.stdin.write((fixture.password + "\n").encode())
                proc.stdin.close()
                try:
                    interrupt_commit(fixture, shared, proc)
                    if proc.wait(timeout=240):
                        raise RuntimeError(
                            "The installed desktop did not reconcile after restart"
                        )
                finally:
                    (shared / "abort").touch()
            fixture.reconcile(temp, 2007)
            if screenshot:
                shutil.copyfile(shared / "recovered.png", screenshot)
    with package.open("rb") as artifact:
        print(
            "Installed package SHA-256 "
            + hashlib.file_digest(artifact, "sha256").hexdigest()
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package, args.screenshot)
