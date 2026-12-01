"""Check the packaged macOS transfer entry on a temporary PostgreSQL connection."""

import argparse
from pathlib import Path
import secrets

from postgres_snapshot_acceptance import drive_steps, exercise_package, sql


def seed(db):
    password = secrets.token_hex(28)
    sql(
        db,
        f"CREATE ROLE ds_shell_reader LOGIN PASSWORD '{password}'; "
        "CREATE TABLE public.customers (id bigint PRIMARY KEY); "
        "INSERT INTO public.customers VALUES (1); GRANT SELECT ON public.customers TO ds_shell_reader",
    )
    return password


def walkthrough(root, db, command, env):
    actions = [
        ["connect", "postgres", "ds_shell_reader"],
        ["press", "customers"],
        ["press", "Transfer to MySQL…"],
        ["contains", "Transfer unavailable"],
        [
            "contains",
            "Open the PostgreSQL table from its saved connection profile to use a recoverable transfer.",
        ],
        ["screenshot"],
        ["checkpoint", "unchanged"],
    ]

    def check(stage):
        assert stage == "unchanged"
        assert sql(db, "SELECT array_agg(id) FROM public.customers") == "{1}"

    drive_steps(root, actions, command, env, None, check)
    print(
        "Mounted macOS workbench opened the transfer entry and identified the temporary source profile.",
        flush=True,
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    args = parser.parse_args()
    if args.package.suffix != ".dmg":
        parser.error("Supply the macOS disk image.")
    exercise_package(
        args.package, args.screenshot, seed, walkthrough, lambda _path, _result: None
    )
