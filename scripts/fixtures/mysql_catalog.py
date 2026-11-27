"""Synthetic, scoped metadata for the four disposable MySQL/MariaDB catalog fixtures."""

from .mongo_browse import REPO
from .mysql_profile import DATABASE, DENIED_DB, USER

EMPTY_DB = "ds_empty"
PARTIAL_USER = "ds_partial_reader"
QUOTED = "naïve ` %_"
NAMES = [
    "CaseTwin",
    "caseTwin",
    "fixture_composite",
    "fixture_gone",
    "fixture_large",
    "fixture_type_samples",
    "fixture_view",
    "fixture_wide",
    QUOTED,
    *(f"page_{n:02d}" for n in range(1, 19)),
]


def seed(fixture):
    sample = (
        (REPO / "fixtures/relational/native_samples.sql")
        .read_text()
        .split("-- Re-running")[0]
    )
    columns = ", ".join(f"field_{n:02d} INT" for n in range(1, 54))
    enum = "ENUM(" + ", ".join("'v%03d%s'" % (n, "z" * 44) for n in range(110)) + ")"
    pages = [f"CREATE TABLE page_{n:02d} (id INT)" for n in range(1, 19) if n != 17]
    pages.append(
        "CREATE TABLE page_17 ("
        + ", ".join(f"field_{n:02d} INT" for n in range(1, 51))
        + ", large_on_next_page "
        + enum
        + ")"
    )
    private_password = (fixture.root / "reader").read_text().removesuffix("\n")
    fixture._admin(f"""
SET NAMES utf8mb4;
USE {DATABASE};
{sample}
CREATE TABLE CaseTwin (UpperID INT PRIMARY KEY, visible_case INT);
CREATE TABLE caseTwin (lowerID INT, visible_case BIGINT PRIMARY KEY);
CREATE TABLE fixture_composite (first_part INT NOT NULL, second_part INT NOT NULL,
    public_note VARCHAR(40), PRIMARY KEY(second_part,first_part));
CREATE TABLE fixture_gone (id INT);
CREATE TABLE fixture_large (long_native_type {enum});
CREATE VIEW fixture_view AS SELECT id,notes FROM fixture_type_samples;
CREATE TABLE fixture_wide ({columns});
CREATE TABLE `naïve `` %_` (`coût ``_` ENUM('MiX','déjà','Δ') CHARACTER SET utf8mb4,
    unique_non_primary BIGINT NOT NULL UNIQUE);
{"; ".join(pages)};
CREATE TABLE {DENIED_DB}.fixture_composite (foreign_only BIGINT PRIMARY KEY);
CREATE TABLE {DENIED_DB}.other_schema_only (id INT);
GRANT SELECT ON {DENIED_DB}.* TO '{USER}'@'%';
CREATE DATABASE {EMPTY_DB};
GRANT SELECT ON {EMPTY_DB}.* TO '{USER}'@'%';
CREATE USER '{PARTIAL_USER}'@'%' IDENTIFIED BY '{private_password}' REQUIRE SSL;
GRANT SELECT(second_part,public_note) ON {DATABASE}.fixture_composite TO '{PARTIAL_USER}'@'%'""")


def reads(fixture):
    rows = fixture._admin(
        "SELECT thread_id, CASE WHEN LOCATE('/* datastratum_catalog_objects */',argument)>0 "
        "THEN 'objects' ELSE 'columns' END FROM mysql.general_log WHERE command_type='Execute' "
        f"AND SUBSTRING_INDEX(user_host,'[',1) IN ('{USER}','{PARTIAL_USER}') "
        "AND (LOCATE('/* datastratum_catalog_objects */',argument)>0 OR "
        "LOCATE('/* datastratum_catalog_columns */',argument)>0) ORDER BY event_time, thread_id"
    )
    return [
        (int(thread), action) for thread, action in (row.split("\t") for row in rows)
    ]


def remove_gone(fixture):
    fixture._admin(f"DROP TABLE {DATABASE}.fixture_gone")
