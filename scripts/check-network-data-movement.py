#!/usr/bin/env python3
"""Exercise reviewed copy and migration against disposable PostgreSQL and MySQL-family fixtures."""

import argparse
import os
from pathlib import Path
import subprocess
import tempfile

from fixtures.mysql_profile import DATABASE, start


TEST = "workbench::movement_postgres::tests::reviewed_cross_engine_copy_and_migration"
ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=["mariadb", "mysql"], default="mariadb")
    parser.add_argument("--image", help="Override the MySQL-family fixture with another pinned image")
    parser.add_argument("--test-binary", type=Path)
    args = parser.parse_args()
    if any(not os.environ.get(key) for key in ("PGHOST", "PGPORT", "PGUSER", "PGDATABASE", "PGPASSWORD")):
        parser.error("Set PGHOST, PGPORT, PGUSER, PGDATABASE and PGPASSWORD for a disposable PostgreSQL fixture.")
    if os.environ["PGHOST"] not in ("127.0.0.1", "localhost", "::1"):
        parser.error("The PostgreSQL fixture must use loopback.")
    with tempfile.TemporaryDirectory(prefix="ds-movement-family-") as directory:
        root = Path(directory)
        with start(root, args.engine, image=args.image) as fixture:
            secret = (root / "reader").read_text().strip()
            binary = "utf8mb4_0900_bin" if args.engine == "mysql" else "utf8mb4_nopad_bin"
            fixture._admin(f"""
CREATE USER 'ds_movement'@'%' IDENTIFIED BY '{secret}' REQUIRE SSL;
GRANT SELECT, INSERT, CREATE, CREATE TEMPORARY TABLES, ALTER, INDEX, REFERENCES, TRIGGER ON {DATABASE}.* TO 'ds_movement'@'%';
CREATE TABLE {DATABASE}.movement_fixture_target (
    id BIGINT PRIMARY KEY,
    amount DECIMAL(18,4) NOT NULL,
    label VARCHAR(80) CHARACTER SET utf8mb4,
    payload LONGBLOB,
    stamp DATETIME(6)
) ENGINE=InnoDB;
CREATE TABLE {DATABASE}.movement_whole_seconds (
    id BIGINT PRIMARY KEY,
    stamp DATETIME
) ENGINE=InnoDB;
CREATE TABLE {DATABASE}.movement_large_target (
    id BIGINT PRIMARY KEY,
    label LONGTEXT CHARACTER SET utf8mb4 NOT NULL,
    payload LONGBLOB NOT NULL
) ENGINE=InnoDB;
GRANT UPDATE ON {DATABASE}.movement_large_target TO 'ds_movement'@'%';
CREATE TABLE {DATABASE}.movement_mysql_parent (
    id BIGINT PRIMARY KEY,
    label VARCHAR(40) CHARACTER SET utf8mb4 NOT NULL DEFAULT 'source'
) ENGINE=InnoDB;
CREATE TABLE {DATABASE}.movement_mysql_child (
    id BIGINT PRIMARY KEY,
    parent_id BIGINT NOT NULL,
    label VARCHAR(40) CHARACTER SET utf8mb4 NOT NULL DEFAULT 'child',
    note VARCHAR(30) CHARACTER SET utf8mb4,
    INDEX movement_mysql_by_parent (parent_id),
    CONSTRAINT movement_mysql_fk FOREIGN KEY (parent_id) REFERENCES {DATABASE}.movement_mysql_parent (id) ON DELETE RESTRICT ON UPDATE RESTRICT
) ENGINE=InnoDB;
INSERT INTO {DATABASE}.movement_mysql_parent (id) VALUES (1);
INSERT INTO {DATABASE}.movement_mysql_child (id,parent_id) VALUES (2,1);
CREATE TABLE {DATABASE}.movement_text_binary (
    tenant INTEGER NOT NULL,
    code VARCHAR(32) CHARACTER SET utf8mb4 COLLATE {binary} NOT NULL,
    label VARCHAR(32) CHARACTER SET utf8mb4 NOT NULL,
    PRIMARY KEY (tenant,code)
) ENGINE=InnoDB;
CREATE TABLE {DATABASE}.movement_text_folded LIKE {DATABASE}.movement_text_binary;
ALTER TABLE {DATABASE}.movement_text_folded MODIFY code VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci NOT NULL;
INSERT INTO {DATABASE}.movement_text_binary VALUES (7,'Case','local case'),(7,'Pad','local pad'),(9,'keep','local keep');
INSERT INTO {DATABASE}.movement_text_folded SELECT * FROM {DATABASE}.movement_text_binary;
""")
            if args.engine == "mariadb":
                fixture._admin(f"""
CREATE TABLE {DATABASE}.movement_uuid_text (
    token UUID NOT NULL,
    code VARCHAR(32) CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci NOT NULL,
    label VARCHAR(32) CHARACTER SET utf8mb4 NOT NULL,
    PRIMARY KEY (token,code)
) ENGINE=InnoDB;
INSERT INTO {DATABASE}.movement_uuid_text VALUES ('aa000000-0000-4000-8000-000000000001','Case','local uuid');
""")
            (root / "port").write_text(str(fixture.port))
            settings = dict(os.environ, DS_MOVEMENT_MYSQL_FIXTURE=directory, DS_MOVEMENT_MYSQL_FAMILY=args.engine)
            command = [str(args.test_binary)] if args.test_binary else ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop", "--features", "fixtures"]
            if not args.test_binary:
                command.extend([TEST, "--"])
            else:
                command.append(TEST)
            command.extend(["--ignored", "--exact", "--nocapture"])
            subprocess.run(command, cwd=ROOT, env=settings, check=True)
            copy = fixture._admin(f"""SELECT id, amount, IFNULL(HEX(label),'NULL'), IFNULL(HEX(payload),'NULL'),
                IFNULL(DATE_FORMAT(stamp,'%Y-%m-%d %H:%i:%s.%f'),'NULL')
                FROM {DATABASE}.movement_fixture_target ORDER BY id""")
            assert copy == [
                "1\t1234567890.1234\tNULL\t00FF\tNULL",
                "2\t0.0000\t\t\t2026-12-07 09:23:45.123456",
                "9007199254740993\t-0.0001\tCEBBF09F93A6\tNULL\t2026-12-07 12:00:00.000000",
            ]
            whole = fixture._admin(f"""SELECT id, IFNULL(DATE_FORMAT(stamp,'%Y-%m-%d %H:%i:%s.%f'),'NULL')
                FROM {DATABASE}.movement_whole_seconds ORDER BY id""")
            assert whole == ["1\t2026-12-07 09:23:45.000000", "2\tNULL"]
            large = fixture._admin(f"""
SELECT id, OCTET_LENGTH(label), OCTET_LENGTH(payload),
       BINARY label = CONCAT(REPEAT(0xCEBBF09F93A65A, 149796), 0x656E6420),
       payload = REPEAT(0x00FF80A5, 262144),
       BINARY label = 'family-local edit' AND payload = 0x00FE
FROM {DATABASE}.movement_large_target ORDER BY id""")
            assert large == ["1\t17\t2\t0\t0\t1", "2\t1048576\t1048576\t1\t1\t0"]
            migrated = fixture._admin(f"""SELECT parent.label, child.label FROM {DATABASE}.movement_fixture_child child
                JOIN {DATABASE}.movement_fixture_parent parent ON parent.id=child.parent_id""")
            assert migrated == ["seed\ttest"]
            for table, expected in {
                "movement_text_binary": ["different tenant", "local case", "local keep", "local pad", "source case", "source pad"],
                "movement_text_folded": ["different tenant", "local case", "local keep", "local pad"],
            }.items():
                assert fixture._admin(f"SELECT label FROM {DATABASE}.{table} ORDER BY label") == expected
            if args.engine == "mariadb":
                assert fixture._admin(f"SELECT label FROM {DATABASE}.movement_uuid_text ORDER BY label") == ["local uuid", "source pad", "source uuid"]
            print(
                f"{args.engine} {fixture.version}: exact copy, whole-second timestamps, 1 MiB text and binary round-trip, "
                "insert-missing edit preservation, native key equality, and migrated foreign key fixture"
            )


if __name__ == "__main__":
    main()
