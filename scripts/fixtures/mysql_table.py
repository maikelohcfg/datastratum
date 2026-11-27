"""Seed the native row browser and a least-privileged writer on a disposable server."""

from .mongo_browse import REPO
from .mysql_profile import DATABASE

WRITER = "ds_table_writer"


def seed(fixture):
    ddl = (REPO / "fixtures/relational/native_samples.sql").read_text()
    password = (fixture.root / "reader").read_text().removesuffix("\n")
    fixture._admin(f"""
USE {DATABASE};
{ddl}
CREATE USER '{WRITER}'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {DATABASE}.* TO '{WRITER}'@'%';
GRANT UPDATE(exact_value) ON {DATABASE}.fixture_type_samples TO '{WRITER}'@'%'""")
