"""Check the mounted macOS archive entry using a disposable authenticated PostgreSQL connection."""

import argparse
from pathlib import Path
import secrets

from postgres_snapshot_acceptance import drive_steps, exercise_package, sql


def seed(db):
    password = secrets.token_hex(28)
    sql(db, f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'")
    return password


def walk(root, db, command, env):
    steps = [
        ["connect", "postgres", "ds_shell_reader"],
        ["press", "postgres"],
        ["press", "Back up database…"],
        ["contains", "Operation unavailable"],
        ["contains", "Reopen the database through its saved PostgreSQL profile."],
        ["screenshot"],
        ["checkpoint", "catalog"],
    ]

    def check(stage):
        assert stage == "catalog"
        assert (
            sql(
                db,
                "SELECT count(*) FROM pg_class WHERE relnamespace='public'::regnamespace",
            )
            == "0"
        )

    drive_steps(root, steps, command, env, None, check)
    print(
        "Mounted workbench opened the database backup and identified the temporary source.",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    if args.package.suffix != ".dmg":
        parser.error("Supply a macOS disk image")
    exercise_package(
        args.package, args.screenshot, seed, walk, lambda _path, _result: None
    )
