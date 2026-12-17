"""Run the MySQL 8.4 and MariaDB 11.4 restricted-read refusals against disposable TLS servers.

Ports 23020 (MySQL) and 23021 (MariaDB) are loopback-only and belong to this workstream's block.
Set DS_RR_PORT_OFFSET to move both, for example when several checkouts run at once.
"""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))
import fixtures.mysql_profile as profile  # noqa: E402

OFFSET = int(os.environ.get("DS_RR_PORT_OFFSET", "0"))
PORTS = {"mysql": 23020 + OFFSET, "mariadb": 23021 + OFFSET}
_run = profile.run


def run_with_port(port):
    def patched(*args, **kwargs):
        args = tuple(f"127.0.0.1:{port}:3306" if a == "127.0.0.1::3306" else a for a in args)
        return _run(*args, **kwargs)
    return patched


def main(engines):
    for engine in engines:
        profile.run = run_with_port(PORTS[engine])
        with tempfile.TemporaryDirectory(prefix="ds-rr-", dir=ROOT / "target") as tmp:
            root = Path(tmp)
            with profile.start(root, engine) as fixture:
                password = (root / "reader").read_text().removesuffix("\n")
                db = profile.DATABASE
                fixture._admin(f"""
CREATE TABLE {db}.rr_probe(id BIGINT UNSIGNED PRIMARY KEY, note TEXT, amount DECIMAL(30,10));
INSERT INTO {db}.rr_probe VALUES (18446744073709551615, 'shared', 12345678901234567890.0123456789), (2, NULL, 0);
CREATE TABLE {db}.rr_private(id INT, secret TEXT);
INSERT INTO {db}.rr_private VALUES (1, 'hidden');
CREATE USER 'ds_rr_reader'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_reader'@'%';
GRANT EXECUTE ON {db}.* TO 'ds_rr_reader'@'%';
CREATE USER 'ds_rr_writer'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT, INSERT, UPDATE, DELETE, CREATE, DROP, ALTER, INDEX, EXECUTE, LOCK TABLES,
  CREATE TEMPORARY TABLES ON {db}.* TO 'ds_rr_writer'@'%';
CREATE USER 'ds_rr_super'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SUPER ON *.* TO 'ds_rr_super'@'%';
GRANT SELECT ON {db}.* TO 'ds_rr_super'@'%';
CREATE USER 'ds_rr_process'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT PROCESS ON *.* TO 'ds_rr_process'@'%';
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_process'@'%';
CREATE USER 'ds_rr_replica'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT REPLICATION SLAVE ON *.* TO 'ds_rr_replica'@'%';
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_replica'@'%';
CREATE USER 'ds_rr_binlog'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT REPLICATION CLIENT ON *.* TO 'ds_rr_binlog'@'%';
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_binlog'@'%';
CREATE USER 'ds_rr_global'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON *.* TO 'ds_rr_global'@'%';
CREATE USER 'ds_rr_sys'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON sys.* TO 'ds_rr_sys'@'%';
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_sys'@'%';
CREATE USER 'ds_rr_accounts'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON mysql.user TO 'ds_rr_accounts'@'%';
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_accounts'@'%';
CREATE TABLE {db}.rr_approved_generated (id INT, v INT AS (id+1) VIRTUAL);
CREATE TABLE {db}.rr_approved_memory (id INT) ENGINE=MEMORY;
CREATE VIEW {db}.rr_approved_view AS SELECT * FROM {db}.rr_private;
CREATE USER 'ds_rr_approved'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SUPER, PROCESS, FILE ON *.* TO 'ds_rr_approved'@'%';
GRANT SELECT, EXECUTE ON {db}.* TO 'ds_rr_approved'@'%';
CREATE USER 'ds_rr_approved_plain'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {db}.rr_probe TO 'ds_rr_approved_plain'@'%';
CREATE USER 'ds_rr_gbk'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT FILE ON *.* TO 'ds_rr_gbk'@'%';
GRANT SELECT ON {db}.* TO 'ds_rr_gbk'@'%'""")
                fixture._admin("SET GLOBAL log_bin_trust_function_creators = 1" if engine == "mysql" else "SELECT 1")
                fixture._admin(f"""DELIMITER //
CREATE FUNCTION {db}.rr_stamp() RETURNS INT NOT DETERMINISTIC MODIFIES SQL DATA SQL SECURITY DEFINER
  BEGIN INSERT INTO {db}.rr_probe VALUES (99, 'written', 1); RETURN 1; END//
CREATE PROCEDURE {db}.rr_write() MODIFIES SQL DATA SQL SECURITY DEFINER
  INSERT INTO {db}.rr_probe VALUES (98, 'written', 1)//
CREATE PROCEDURE {db}.rr_commit() MODIFIES SQL DATA SQL SECURITY DEFINER
  BEGIN START TRANSACTION READ WRITE; INSERT INTO {db}.rr_probe VALUES (97, 'committed', 1); COMMIT; END//
CREATE PROCEDURE {db}.rr_rows() READS SQL DATA SQL SECURITY DEFINER
  BEGIN START TRANSACTION READ WRITE; SELECT a.COLUMN_NAME FROM information_schema.COLUMNS a LIMIT 300; END//
DELIMITER """)
                print(engine, fixture.version, flush=True)
                command = ["cargo", "test", "--locked", "-p", "datastratum-mysql", "--features", "fixtures",
                           "--test", "restricted_read", "--", "--ignored", "--nocapture"]
                env = dict(os.environ, DS_RR_ROOT=tmp, DS_RR_FAMILY=engine, DS_RR_PORT=str(fixture.port))
                charset = ["a_forced_client_character_set_cannot_reinterpret_submitted_text",
                           "a_forced_client_character_set_cannot_reinterpret_generated_identifiers"]
                subprocess.run([*command, *(a for name in charset for a in ("--skip", name))],
                               cwd=ROOT, check=True, env=env)
                # A server may force a multibyte client character set on every
                # login without SUPER or CONNECTION_ADMIN.
                fixture._admin("SET GLOBAL init_connect = 'SET NAMES gbk'")
                subprocess.run([*command, "--exact", *charset], cwd=ROOT, check=True, env=env)
                fixture._admin("SET GLOBAL init_connect = ''")
                [after] = fixture._admin(f"SELECT CONCAT(COUNT(*), ':', COALESCE(SUM(id IN (97, 98, 99)), 0)) FROM {db}.rr_probe")
                if after != "2:0":
                    raise RuntimeError(f"A refused statement changed the fixture ({after})")
                [tables] = fixture._admin(f"SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA='{db}' AND TABLE_NAME LIKE 'rr_made%'")
                if tables != "0":
                    raise RuntimeError("A refused DDL statement created a table")
                print(f"{engine}: independent check found the fixture unchanged", flush=True)


if __name__ == "__main__":
    main(sys.argv[1:] or ["mysql", "mariadb"])
