"""Seed the approved comparison using private TLS database containers."""

from pathlib import Path
import runpy

from .customer_transfer import MYSQL_DB

SEED = runpy.run_path(
    str(
        Path(__file__).resolve().parents[2]
        / "fixtures/probes/postgres-mysql-data-comparison/fixture_probe.py"
    )
)["MYSQL_SEED"]


def seed_comparison(fixture):
    fixture.source("UPDATE public.customers SET id=9007199254740993 WHERE id=100000")
    fixture.target(
        f"USE {MYSQL_DB}; DELETE FROM customers WHERE id=-1; "
        + SEED
        + f"CREATE USER 'ds_compare'@'%' IDENTIFIED BY '{fixture.password}' REQUIRE SSL; "
        + f"GRANT SELECT ON {MYSQL_DB}.customers TO 'ds_compare'@'%'; "
        + f"CREATE USER 'ds_partial'@'%' IDENTIFIED BY '{fixture.password}' REQUIRE SSL; "
        + f"GRANT SELECT(id) ON {MYSQL_DB}.customers TO 'ds_partial'@'%';"
    )
    assert fixture.source("SELECT count(*) FROM public.customers") == "100000"
    assert fixture.target(f"SELECT count(*) FROM {MYSQL_DB}.customers") == "100000"
