"""Client-submitted SQL through the real MCP companion, desktop commands and TLS MySQL/MariaDB.

For each engine a disposable, digest-pinned server (the images the project fixtures use) is
published on one loopback port inside the workstream's block: 23031 for MySQL 8.4 and 23032
for MariaDB 11.4. `--port-offset` moves both, so parallel checkouts do not collide. The
desktop test pairs the real `datastratum-mcp` companion, reviews and grants SQL access
through the desktop's commands, and checks native refusals, screened statements, caps,
review, the failure budget, revocation, profile changes and production exclusion.
Afterwards this script checks independently that no data changed and that local state holds
no fixture value, SQL text or password.
"""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

import fixtures.mysql_profile as profile

ROOT = Path(__file__).resolve().parents[1]
PORTS = {"mysql": 23031, "mariadb": 23032}
SHARED = "sql-shared-sentinel"
PRIVATE = "sql-private-sentinel"
TEST = "mcp_sql_integration::mysql_family_client_sql_is_reviewed_and_natively_restricted"
_run = profile.run


def pinned(port):
    def patched(*args, **kwargs):
        args = tuple(f"127.0.0.1:{port}:3306" if a == "127.0.0.1::3306" else a for a in args)
        return _run(*args, **kwargs)
    return patched


def seed(fixture, password):
    db = profile.DATABASE
    fixture._admin(f"""
CREATE TABLE {db}.acc_orders(id BIGINT UNSIGNED PRIMARY KEY, label TEXT, amount DECIMAL(30,10));
INSERT INTO {db}.acc_orders VALUES (18446744073709551615, '{SHARED}', 12345678901234567890.0123456789), (2, 'two', 1);
CREATE TABLE {db}.acc_private(id INT, secret TEXT);
INSERT INTO {db}.acc_private VALUES (1, '{PRIVATE}');
CREATE TABLE {db}.acc_audit(at DATETIME);
CREATE USER 'ds_acc_reader'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {db}.acc_orders TO 'ds_acc_reader'@'%';
CREATE USER 'ds_acc_writer'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT, INSERT, UPDATE, DELETE, CREATE, EXECUTE ON {db}.* TO 'ds_acc_writer'@'%';
CREATE USER 'ds_acc_super'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SUPER ON *.* TO 'ds_acc_super'@'%';
GRANT SELECT ON {db}.* TO 'ds_acc_super'@'%';
CREATE USER 'ds_acc_monitor'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT PROCESS ON *.* TO 'ds_acc_monitor'@'%';
GRANT SELECT ON {db}.acc_orders TO 'ds_acc_monitor'@'%';
CREATE USER 'ds_acc_global'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON *.* TO 'ds_acc_global'@'%'""")
    if fixture.engine == "mysql":
        fixture._admin("SET GLOBAL log_bin_trust_function_creators = 1")
    fixture._admin(f"""DELIMITER //
CREATE FUNCTION {db}.acc_stamp() RETURNS INT NOT DETERMINISTIC MODIFIES SQL DATA SQL SECURITY DEFINER
  BEGIN INSERT INTO {db}.acc_audit VALUES (NOW()); RETURN 1; END//
CREATE PROCEDURE {db}.acc_commit() MODIFIES SQL DATA SQL SECURITY DEFINER
  BEGIN START TRANSACTION READ WRITE; INSERT INTO {db}.acc_audit VALUES (NOW()); COMMIT; END//
DELIMITER """)


def checksum(fixture):
    db = profile.DATABASE
    [value] = fixture._admin(f"""SELECT MD5(CONCAT_WS('|',
        (SELECT GROUP_CONCAT(CONCAT_WS(':', id, label, amount) ORDER BY id) FROM {db}.acc_orders),
        (SELECT GROUP_CONCAT(CONCAT_WS(':', id, secret)) FROM {db}.acc_private),
        (SELECT COUNT(*) FROM {db}.acc_audit),
        (SELECT GROUP_CONCAT(TABLE_NAME ORDER BY TABLE_NAME) FROM information_schema.TABLES
           WHERE TABLE_SCHEMA = '{db}')))""")
    return value


def run(engines, offset=0):
    subprocess.run(
        ["cargo", "build", "--offline", "--locked", "-p", "datastratum-mcp-bridge", "--bin", "datastratum-mcp"],
        cwd=ROOT, check=True,
    )
    for engine in engines:
        profile.run = pinned(PORTS[engine] + offset)
        with tempfile.TemporaryDirectory(prefix="ds-mcp-sql-", dir=ROOT / "target") as temp:
            root = Path(temp)
            with profile.start(root, engine) as fixture:
                password = (root / "reader").read_text().removesuffix("\n")
                owner = (root / "server" / "owner").read_text().removesuffix("\n")
                seed(fixture, password)
                before = checksum(fixture)
                (root / "port").write_text(str(fixture.port))
                (root / "family").write_text(engine)
                subprocess.run(
                    ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures",
                     TEST, "--", "--ignored", "--exact", "--nocapture"],
                    cwd=ROOT, env=dict(os.environ, DS_MCP_ACCEPTANCE_ROOT=str(root)), check=True,
                )
                assert (root / "passed").exists()
                after = checksum(fixture)
                assert after == before, "the fixture data changed"
                [sessions] = fixture._admin(
                    "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE USER LIKE 'ds\\_acc\\_%'")
                for file in (root / "state").rglob("*"):
                    if file.is_file():
                        contents = file.read_bytes()
                        for marker in (SHARED, PRIVATE, password, owner, "18446744073709551615", "acc_orders",
                                       "acc_private", "information_schema", "SLEEP("):
                            assert marker.encode() not in contents, f"{marker!r} persisted in {file.name}"
                print(f"{engine} {fixture.version} on 127.0.0.1:{fixture.port}: checksum {before} unchanged; "
                      f"{sessions} fixture session(s) left; no fixture value, SQL text or password in local state.")
                print((root / "refusals.txt").read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("engines", nargs="*", help="mysql, mariadb or both (the default)")
    parser.add_argument("--port-offset", type=int, default=0, help="added to both loopback ports")
    args = parser.parse_args()
    engines = args.engines or list(PORTS)
    if not set(engines) <= set(PORTS):
        parser.error("choose mysql and/or mariadb")
    if not all(1024 <= PORTS[e] + args.port_offset <= 65535 for e in engines):
        parser.error("the offset moves a port outside 1024-65535")
    run(engines, args.port_offset)
