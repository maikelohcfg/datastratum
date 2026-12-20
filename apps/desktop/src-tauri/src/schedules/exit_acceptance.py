"""Quit with no window open while a real scheduled backup waits on a table lock, against disposable PostgreSQL."""

from pathlib import Path
import secrets
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from acceptance import run_case  # noqa: E402


def main():
    password = secrets.token_hex(32)
    run_case(
        "schedules::exit_fixture::quitting_with_no_window_stops_a_real_scheduled_backup",
        setup=[
            # The test's own session holds the lock and reads every session's activity.
            f"CREATE ROLE ds_exit_holder LOGIN PASSWORD '{password}'",
            "GRANT pg_read_all_stats TO ds_exit_holder",
            # A table the backup reads in its dump step, outside the reviewed schema's
            # snapshot, so holding it does not fail the run's first step.
            """CREATE SCHEMA ds_hold;
               CREATE TABLE ds_hold.waiting(id integer PRIMARY KEY);
               INSERT INTO ds_hold.waiting VALUES (1);
               GRANT USAGE ON SCHEMA ds_hold TO ds_shell_reader, ds_exit_holder;
               GRANT SELECT ON ds_hold.waiting TO ds_shell_reader;
               GRANT SELECT, UPDATE ON ds_hold.waiting TO ds_exit_holder;""",
        ],
        extra_env={"DS_EXIT_HOLDER_PASSWORD": password},
    )


if __name__ == "__main__":
    main()
