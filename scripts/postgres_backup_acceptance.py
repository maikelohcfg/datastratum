"""Run the installed Debian workbench against a disposable TLS PostgreSQL recovery target."""

import argparse
import hashlib
import json
from pathlib import Path
import runpy
import secrets
import shutil
import subprocess
import tempfile
import time

from postgres_desktop_fixture import ROOT, database_fixture
from postgres_migration_commit_recovery import synchronous_wait, wait_for
from postgres_snapshot_acceptance import sql

DESIGN = runpy.run_path(
    str(ROOT / "fixtures/probes/postgres-backup-restore/fixture_probe.py")
)
SOURCE = "orders_dev"
TARGET = "orders_recovery"
ORACLE = "archive_oracle"
TOOLS = "/opt/datastratum-fixture/pg16"


def setup(db):
    password = secrets.token_hex(32)
    for role in ("ds_backup", "ds_restore"):
        sql(db, f"CREATE ROLE {role} LOGIN PASSWORD '{password}'")
    for name in (SOURCE, TARGET, ORACLE):
        owner = "ds_restore" if name == TARGET else "postgres"
        sql(db, f"CREATE DATABASE {name} OWNER {owner} TEMPLATE template0")
        sql(
            db,
            "GRANT EXECUTE ON FUNCTION pg_catalog.pg_control_system() TO ds_backup, ds_restore",
            name,
        )
    sql(db, DESIGN["SEED"], SOURCE)
    return password


def manifest(db, database):
    return json.loads(sql(db, DESIGN["OBJECTS"], database))


def wait_request(process, shared, name):
    deadline = time.monotonic() + 150
    while not (shared / (name + ".request")).exists():
        if process.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("Installed restore stopped before " + name)
        time.sleep(0.15)


def desktop_command(package, tools, ca, shared, network, scenario):
    guest = ROOT / "infrastructure/linux-smoke"
    cmd = [
        "docker",
        "run",
        "--rm",
        "--init",
        "-i",
        "--pull=never",
        "--platform",
        "linux/amd64",
        "--network",
        network,
        "--shm-size=256m",
        "-e",
        f"DATASTRATUM_POSTGRES_BIN={TOOLS}/bin",
    ]
    for path, dest in [
        (tools, TOOLS),
        (package, "/input/app.deb"),
        (ca, "/input/ca.crt"),
    ] + [
        (guest / f, "/input/" + f)
        for f in (
            "postgres-backup-deb.sh",
            "postgres-backup-ui.py",
            "profile-ui.py",
            "postgres-snapshot-ui.py",
        )
    ]:
        cmd.extend(["--mount", f"type=bind,src={path.resolve()},dst={dest},readonly"])
    cmd.extend(
        [
            "--mount",
            f"type=bind,src={shared},dst=/shared",
            "datastratum-linux-smoke-env:1.96.1-amd64",
            "timeout",
            "500",
            "bash",
            "/input/postgres-backup-deb.sh",
            scenario,
        ]
    )
    return cmd


def drive(db, proc, shared, scenario):
    baseline = manifest(db, SOURCE)
    assert len(baseline["customers"]) == 3 and len(baseline["invoices"]) == 4

    def reached(stage, action):
        wait_request(proc, shared, stage)
        action()
        (shared / (stage + ".ok")).touch()

    def archive_created():
        path = shared / "orders.dump"
        with path.open("rb", buffering=0) as archive:
            assert archive.read(5) == b"PGDMP"
            archive.seek(0)
            subprocess.run(
                [
                    "docker",
                    "exec",
                    "-i",
                    db,
                    "pg_restore",
                    "--single-transaction",
                    "--exit-on-error",
                    "--no-owner",
                    "--no-privileges",
                    "-U",
                    "postgres",
                    "-d",
                    ORACLE,
                ],
                stdin=archive,
                check=True,
            )
        assert manifest(db, ORACLE) == baseline
        sql(
            db,
            "UPDATE dispatch.customers SET note = 'after the backup' WHERE id=1",
            SOURCE,
        )
        assert manifest(db, SOURCE) != baseline
        print(
            "Standard pg_restore independently restored the published archive. The source then changed.",
            flush=True,
        )

    reached("archive", archive_created)

    def unchanged():
        assert sql(db, "SELECT to_regnamespace('dispatch') IS NULL", TARGET) == "t"

    reached("review", unchanged)
    if scenario == "interrupted":
        reached("arm", lambda: synchronous_wait(db, True))
        try:
            writer = (
                "SELECT count(*) FROM pg_catalog.pg_stat_activity WHERE usename='ds_restore' "
                "AND datname='orders_recovery' AND wait_event='SyncRep' AND upper(rtrim(query,'; '))='COMMIT'"
            )
            reached("waiting", lambda: wait_for(db, writer, "1"))
            wait_request(proc, shared, "exited")
        finally:
            synchronous_wait(db, False)
        wait_for(
            db,
            "SELECT count(*) FROM pg_stat_activity WHERE usename='ds_restore' AND datname='orders_recovery'",
            "0",
        )
        assert manifest(db, TARGET) == baseline
        sql(db, "ALTER DATABASE orders_dev ALLOW_CONNECTIONS false")
        (shared / "exited.ok").touch()
        print(
            "Desktop exited while PostgreSQL held COMMIT. The writer ended before fresh verification.",
            flush=True,
        )

    def restored():
        assert manifest(db, TARGET) == baseline
        assert (
            sql(
                db,
                "SELECT count(*) FROM pg_class WHERE relnamespace='dispatch'::regnamespace "
                "AND relkind='r' AND relowner='ds_restore'::regrole",
                TARGET,
            )
            == "2"
        )
        print(
            "Independent reads matched both definitions, all seven columns, three constraints, "
            "three indexes and all seven rows; both tables belong to the reviewed role.",
            flush=True,
        )

    reached("restored", restored)
    if scenario == "drift":

        def change():
            sql(db, "UPDATE dispatch.invoices SET total=0 WHERE id=102", TARGET)
            altered = manifest(db, TARGET)
            assert altered != baseline and len(altered["invoices"]) == len(
                baseline["invoices"]
            )

        reached("drift", change)


def run(package, tools, screenshot, scenario):
    if (
        not package.is_file()
        or package.suffix != ".deb"
        or not (tools / "bin/pg_restore").is_file()
    ):
        raise ValueError(
            "Supply a DataStratum Debian package and an installed amd64 PostgreSQL utility prefix"
        )
    with tempfile.TemporaryDirectory(prefix="ds-pg-restore-") as directory:
        temp = Path(directory)
        shared = temp / "shared"
        shared.mkdir(mode=0o777)
        shared.chmod(0o777)
        with database_fixture(temp, linux=True) as (db, network):
            password = setup(db)
            print("Database " + sql(db, "SHOW server_version"), flush=True)
            cmd = desktop_command(
                package, tools, temp / "ca.crt", shared, network, scenario
            )
            with subprocess.Popen(cmd, stdin=subprocess.PIPE) as proc:
                proc.stdin.write((password + "\n").encode())
                proc.stdin.close()
                try:
                    drive(db, proc, shared, scenario)
                    if proc.wait(timeout=95):
                        raise RuntimeError(
                            "Installed backup and restore walkthrough failed"
                        )
                finally:
                    (shared / "abort").touch()
            if screenshot:
                shutil.copyfile(shared / "result.png", screenshot)
    with package.open("rb") as f:
        print(
            "Installed package SHA-256 " + hashlib.file_digest(f, "sha256").hexdigest()
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument(
        "utilities",
        type=Path,
        help="Prefix containing matching Linux amd64 bin/pg_dump and bin/pg_restore",
    )
    parser.add_argument(
        "--scenario", choices=("success", "interrupted", "drift"), default="success"
    )
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    run(args.package, args.utilities, args.screenshot, args.scenario)
