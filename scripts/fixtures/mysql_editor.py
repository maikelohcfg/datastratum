"""Seed exact native values and a writer confined to a disposable transaction ledger."""

import re
from .mongo_browse import REPO
from .mysql_profile import DATABASE, USER

WRITER = "ds_editor_writer"
MARKER = re.compile(r"^/\*ds_editor_[0-9a-f]{32}\*/ ")


def seed(fixture):
    sql = (REPO / "fixtures/relational/native_samples.sql").read_text()
    password = (fixture.root / "reader").read_text().removesuffix("\n")
    fixture._admin(
        f"""
USE {DATABASE};
{sql}
CREATE TABLE editor_ledger (id INT PRIMARY KEY, amount INT NOT NULL) ENGINE=InnoDB;
INSERT INTO editor_ledger VALUES (1,0);
CREATE TABLE editor_ddl_probe (id INT) ENGINE=InnoDB;
DELIMITER //
CREATE PROCEDURE editor_result_sets() BEGIN SELECT 17 AS first_result; SELECT 'two' AS second_result; END//
DELIMITER ;
CREATE USER '{WRITER}'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {DATABASE}.* TO '{WRITER}'@'%';
GRANT INSERT,UPDATE ON {DATABASE}.editor_ledger TO '{WRITER}'@'%';
GRANT DROP ON {DATABASE}.editor_ddl_probe TO '{WRITER}'@'%';
GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_result_sets TO '{WRITER}'@'%';
GRANT EXECUTE ON PROCEDURE {DATABASE}.editor_result_sets TO '{USER}'@'%'"""
    )


def executions(fixture):
    rows = fixture._admin(
        "SELECT thread_id,HEX(argument) FROM mysql.general_log WHERE command_type IN ('Execute','Query') "
        f"AND SUBSTRING_INDEX(user_host,'[',1) IN ('{USER}','{WRITER}') "
        "AND LEFT(argument,12)='/*ds_editor_' ORDER BY event_time,thread_id"
    )
    result = []
    for row in rows:
        thread, encoded = row.split("\t")
        sql = bytes.fromhex(encoded).decode()
        prefix = MARKER.match(sql)
        if prefix:
            result.append((int(thread), sql[prefix.end() :]))
    return result
