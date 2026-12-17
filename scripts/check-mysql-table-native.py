#!/usr/bin/env python3
"""Run real row browsing, guarded writes, conflicts, rollback and lost-commit verification."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import platform
import runpy
import subprocess
import tempfile
import time

from fixtures.mongo_browse import REPO
from fixtures.mysql_profile import DATABASE, start
from fixtures.mysql_table import WRITER, seed
from fixtures.tls_relay import relay

MATRIX = runpy.run_path(str(REPO / "scripts/check-mysql-profile-native.py"))["MATRIX"]


def wait_for(child, predicate, name):
    deadline = time.monotonic() + 45
    while not predicate():
        if child.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("Native table checks did not reach " + name)
        time.sleep(0.025)


def run_case(binary, family, image):
    with tempfile.TemporaryDirectory(prefix="ds-table-") as temp:
        root = Path(temp)
        with start(root, family, image=image) as f, relay(f.port) as proxy:
            seed(f)
            secret = (root / "reader").read_text().strip()
            # A hidden, inaccessible trailing column must never be omitted from a writable before-image.
            f._admin(f"""
USE {DATABASE};
CREATE TABLE fixture_no_key (id INT NOT NULL UNIQUE, a DECIMAL(38,18) NOT NULL) ENGINE=InnoDB;
CREATE TABLE fixture_generated (id INT PRIMARY KEY,x INT NOT NULL,a DECIMAL(38,18) GENERATED ALWAYS AS (x+1) STORED) ENGINE=InnoDB;
CREATE TABLE fixture_composite (a INT,b INT,PRIMARY KEY(a,b)) ENGINE=InnoDB;
CREATE TABLE fixture_lock LIKE fixture_type_samples;
INSERT INTO fixture_lock SELECT * FROM fixture_type_samples;
CREATE TABLE fixture_compare LIKE fixture_type_samples;
INSERT INTO fixture_compare SELECT * FROM fixture_type_samples;
UPDATE fixture_compare SET notes='Case ' WHERE id=1;
GRANT UPDATE(exact_value) ON {DATABASE}.fixture_lock TO '{WRITER}'@'%';
GRANT UPDATE(exact_value,notes) ON {DATABASE}.fixture_compare TO '{WRITER}'@'%';
CREATE VIEW fixture_view AS SELECT id, notes FROM fixture_type_samples;
CREATE TABLE fixture_pages (id BIGINT UNSIGNED PRIMARY KEY) ENGINE=InnoDB;
INSERT INTO fixture_pages VALUES {",".join(f"({n})" for n in [*range(1, 27), 2**64 - 1])};
CREATE TABLE fixture_secret (id INT PRIMARY KEY, exact_value DECIMAL(38,18) NOT NULL, restricted INT INVISIBLE) ENGINE=InnoDB;
CREATE USER 'ds_table_partial'@'%' IDENTIFIED BY '{secret}' REQUIRE SSL;
GRANT SELECT(id,exact_value), UPDATE(exact_value) ON {DATABASE}.fixture_secret TO 'ds_table_partial'@'%';
CREATE TABLE fixture_big (id INT PRIMARY KEY,exact_value DECIMAL(38,18) NOT NULL,blob_value BLOB) ENGINE=InnoDB;
INSERT INTO fixture_big VALUES (1,0,REPEAT('x',17000));
CREATE TABLE fixture_typed_changes (id INT PRIMARY KEY,label VARCHAR(24) CHARACTER SET utf8mb4 NULL,
  units MEDIUMINT UNSIGNED NOT NULL, amount DECIMAL(8,3) NULL, due DATE NULL, stamped DATETIME(3) NULL,
  untouched BLOB NOT NULL) ENGINE=InnoDB;
INSERT INTO fixture_typed_changes VALUES (1,NULL,2,1.000,'2026-12-04','2026-12-04 08:09:10.100',REPEAT('x',17000));
CREATE TRIGGER fixture_typed_trigger BEFORE UPDATE ON fixture_typed_changes FOR EACH ROW
  SET NEW.label=IF(NEW.label='trigger','changed',NEW.label);
GRANT UPDATE(label,units,amount,due,stamped) ON {DATABASE}.fixture_typed_changes TO '{WRITER}'@'%';
GRANT UPDATE(exact_value) ON {DATABASE}.fixture_big TO '{WRITER}'@'%'""")
            env = {
                **os.environ,
                "DS_TABLE_ROOT": temp,
                "DS_TABLE_FAMILY": family,
                "DS_TABLE_PORT": str(proxy.server_address[1]),
            }
            with subprocess.Popen(
                [binary, "--ignored", "--exact", "reviewed_table_data", "--nocapture"],
                env=env,
            ) as child:
                try:
                    for phase in (
                        "locked",
                        "changed-case",
                        "missing-row",
                        "concurrent",
                        "revoke",
                        "grant",
                        "commit",
                        "shape",
                    ):
                        wait_for(child, (root / phase).exists, phase)
                        if phase == "locked":
                            # Begin an ALTER only after the connection pinned the object and validated its shape.
                            # Require the independent server observer to see it waiting on the MDL.
                            with ThreadPoolExecutor(1) as pool:
                                alter = pool.submit(
                                    f._admin,
                                    f"ALTER TABLE {DATABASE}.fixture_lock COMMENT='new definition'",
                                )
                                wait_for(
                                    child,
                                    lambda: (
                                        f._admin(
                                            "SELECT COUNT(*) FROM information_schema.PROCESSLIST WHERE STATE LIKE '%metadata lock%' AND INFO LIKE 'ALTER TABLE %fixture_lock%'"
                                        )
                                        == ["1"]
                                    ),
                                    "competing ALTER waiting on the metadata lock",
                                )
                                (root / "locked.ok").touch()
                                alter.result(timeout=6)
                            continue
                        elif phase == "changed-case":
                            f._admin(
                                f"UPDATE {DATABASE}.fixture_compare SET notes='case' WHERE id=1"
                            )
                        elif phase == "missing-row":
                            f._admin(
                                f"DELETE FROM {DATABASE}.fixture_compare WHERE id=2"
                            )
                        elif phase == "concurrent":
                            f._admin(
                                f"UPDATE {DATABASE}.fixture_type_samples SET notes='',exact_value=0 WHERE id=1"
                            )
                        elif phase == "revoke":
                            f._admin(
                                f"REVOKE UPDATE(exact_value) ON {DATABASE}.fixture_type_samples FROM '{WRITER}'@'%'"
                            )
                        elif phase == "grant":
                            f._admin(
                                f"GRANT UPDATE(exact_value) ON {DATABASE}.fixture_type_samples TO '{WRITER}'@'%'"
                            )
                        elif phase == "commit":
                            proxy.allow_replies.clear()
                        else:
                            f._admin(
                                f"ALTER TABLE {DATABASE}.fixture_type_samples ADD COLUMN changed INT NULL"
                            )
                        (root / (phase + ".ok")).touch()
                        if phase == "commit":
                            wait_for(
                                child, proxy.reply_held.is_set, "held COMMIT reply"
                            )
                            wait_for(
                                child,
                                lambda: (
                                    f._admin(
                                        f"SELECT exact_value FROM {DATABASE}.fixture_type_samples WHERE id=1"
                                    )
                                    == ["12345678901234567890.123456789012345680"]
                                ),
                                "visible independent write",
                            )
                            proxy.cut(held_only=True)
                    if child.wait(timeout=25):
                        raise RuntimeError("Native Table Data test failed")
                finally:
                    proxy.cut()
                    if child.poll() is None:
                        child.kill()
            marker = "SUBSTRING_INDEX(user_host,'[',1)='" + WRITER + "'"
            assert f._admin(
                f"SELECT COUNT(*) FROM mysql.general_log WHERE {marker} AND command_type='Query' AND argument='COMMIT'"
            ) == ["10"]
            assert f._admin(f"SELECT OCTET_LENGTH(untouched) FROM {DATABASE}.fixture_typed_changes") == ["17000"]
            print(
                f"{family} {f.version} native Table Data passed on {platform.system()} {platform.machine()}.",
                flush=True,
            )


def run_grid_case(binary, family, image):
    with tempfile.TemporaryDirectory(prefix="ds-grid-") as temp:
        root = Path(temp)
        with start(root, family, image=image) as fixture, relay(fixture.port) as proxy:
            secret = (root / "reader").read_text().strip()
            fixture._admin(f"""
USE {DATABASE};
CREATE TABLE fixture_grid (
  a INT NOT NULL,b INT NOT NULL,label VARCHAR(50) CHARACTER SET utf8mb4 COLLATE utf8mb4_unicode_ci,
  planned DATETIME(6),weight DOUBLE,large_value LONGTEXT,
  status ENUM('draft','done') NOT NULL DEFAULT 'draft',active BIT(1) NOT NULL DEFAULT 0,
  PRIMARY KEY(a,b)
) ENGINE=InnoDB;
INSERT INTO fixture_grid VALUES
  (1,1,'zulu','2025-10-01 00:00:01.123456',1.1,REPEAT('x',17000),'draft',0),
  (1,2,'Zulu','2025-10-01 00:00:02.123456',1.2,'','done',1),
  (2,1,'beta %_ literal',NULL,1.3,'','draft',0),
  (2,2,NULL,NULL,1.4,'','draft',0);
CREATE TABLE fixture_grid_simple (id INT PRIMARY KEY,label VARCHAR(50) NULL) ENGINE=InnoDB;
INSERT INTO fixture_grid_simple VALUES (1,''),(2,'delete');
CREATE TABLE fixture_grid_keyless (rank_value INT, label VARCHAR(50) CHARACTER SET utf8mb4) ENGINE=InnoDB;
INSERT INTO fixture_grid_keyless VALUES (2,'%_'),(2,'%_'),(3,'%_'),(NULL,'%_'),(100,'excluded');
CREATE USER 'ds_grid_writer'@'%' IDENTIFIED BY '{secret}' REQUIRE SSL;
GRANT SELECT,UPDATE,INSERT,DELETE ON {DATABASE}.* TO 'ds_grid_writer'@'%'
""")
            for width in (69, 150, 300):
                fields = [f"c{i} INT" for i in range(1, width - 2)]
                fields += ["large_value LONGTEXT", "weight DOUBLE", "id BIGINT PRIMARY KEY"]
                fixture._admin(f"""USE {DATABASE};
CREATE TABLE fixture_wide_{width} ({', '.join(fields)}) ENGINE=InnoDB;
INSERT INTO fixture_wide_{width} (c{width-3},large_value,weight,id)
VALUES (7, REPEAT('x', 16000),1.5,9007199254740993),(8,'',1.0,9007199254740994);""")
            fixture._admin(f"""USE {DATABASE};
CREATE TABLE fixture_grid_pages(id INT PRIMARY KEY, label VARCHAR(20)) ENGINE=InnoDB;
INSERT INTO fixture_grid_pages VALUES {', '.join(f"({index},'small')" for index in range(1, 1106))};
CREATE TABLE fixture_grid_byte_pages(id INT PRIMARY KEY, payload BLOB) ENGINE=InnoDB;
INSERT INTO fixture_grid_byte_pages VALUES {', '.join(f"({index},REPEAT(0xFF,16000))" for index in range(1, 173))};
CREATE TABLE fixture_grid_large_row ({', '.join(f'body{index} BLOB' for index in range(48))}, id INT PRIMARY KEY) ENGINE=InnoDB;
INSERT INTO fixture_grid_large_row VALUES ({', '.join("REPEAT(0xFF,16000)" for _ in range(48))},1);
INSERT INTO fixture_grid_large_row (id) VALUES (2);""")
            sparse_columns = ["id INT PRIMARY KEY"]
            for prefix, count, sql_type in (("units", 35, "INT"), ("label", 17, "VARCHAR(255)"),
                                            ("scheduled", 9, "DATETIME(6)"), ("body", 5, "LONGTEXT"),
                                            ("attributes", 2, "JSON")):
                sparse_columns.extend(f"{prefix}{index} {sql_type}" for index in range(1, count + 1))
            fixture._admin(f"""USE {DATABASE};
CREATE TABLE fixture_grid_sparse ({', '.join(sparse_columns)}) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;""")
            for start_id in range(1, 2308, 400):
                rows = []
                for index in range(start_id, min(start_id + 400, 2308)):
                    units = str(index % 17) if index % 2 == 0 else "NULL"
                    label = f"'fixture {index:04d}'"
                    code = f"'group {index % 10}'" if index % 3 == 0 else "NULL"
                    scheduled = "'2025-11-18 09:35:00.123456'" if index % 3 == 0 else "NULL"
                    body = "REPEAT('booking note ',80)" if index % 4 == 0 else "NULL"
                    attributes = f"JSON_OBJECT('sequence',{index})" if index % 5 == 0 else "NULL"
                    rows.append(f"({index},{units},{label},{code},{scheduled},{body},{attributes})")
                values = ", ".join(rows)
                fixture._admin(f"""USE {DATABASE};
INSERT INTO fixture_grid_sparse (id,units1,label1,label2,scheduled1,body1,attributes1) VALUES {values};""")
            fixture._admin(f"""USE {DATABASE};
CREATE TABLE fixture_sort LIKE fixture_grid_sparse;
ALTER TABLE fixture_sort MODIFY id BIGINT UNSIGNED NOT NULL, CHANGE scheduled1 created DATETIME(6);
SET SESSION sql_mode='';
INSERT INTO fixture_sort (id,label1,created,body1,attributes1)
SELECT 18446744073709549308 + id,label1,
  CASE MOD(id,5) WHEN 0 THEN NULL WHEN 1 THEN '0000-00-00 00:00:00.000000'
    ELSE TIMESTAMPADD(SECOND,id DIV 7,'2024-03-01 00:00:00.123456') END,
  body1,attributes1 FROM fixture_grid_sparse;
""")
            fields = ", ".join(f"c{i} INT" for i in range(1, 67))
            fixture._admin(f"""USE {DATABASE};
CREATE TABLE fixture_wide_keyless ({fields}) ENGINE=InnoDB;
INSERT INTO fixture_wide_keyless (c66) VALUES (1),(2);""")
            env = {**os.environ, "DS_TABLE_ROOT": temp, "DS_TABLE_FAMILY": family,
                   "DS_TABLE_PORT": str(proxy.server_address[1])}
            subprocess.run([binary, "--ignored", "--exact", "keyless_grid_browses_filters_and_sorts_duplicate_rows"], env=env, check=True)
            subprocess.run([binary, "--ignored", "--exact", "wide_datetime_sort", "--nocapture"], env=env, check=True)
            assert fixture._admin("""SELECT COUNT(*) FROM mysql.general_log
WHERE command_type='Execute' AND SUBSTRING_INDEX(user_host,'[',1)='ds_profile_reader'
AND argument LIKE 'SELECT /* datastratum_table_sort_keys */ %'""") == ["6"]
            with subprocess.Popen([binary, "--ignored", "--exact", "grid_batch_data", "--nocapture"], env=env) as child:
                try:
                    wait_for(child, (root / "grid_conflict").exists, "grid conflict")
                    fixture._admin(f"UPDATE {DATABASE}.fixture_grid SET planned=NULL WHERE a=1 AND b=2")
                    (root / "grid_conflict.ok").touch()
                    wait_for(child, (root / "grid_commit").exists, "grid COMMIT")
                    proxy.allow_replies.clear()
                    (root / "grid_commit.ok").touch()
                    wait_for(child, lambda: fixture._admin(
                        f"SELECT COUNT(*) FROM {DATABASE}.fixture_grid_simple WHERE id=3 AND label IS NULL") == ["1"], "grid commit visible")
                    proxy.cut(held_only=True)
                    if child.wait(timeout=25):
                        raise RuntimeError("Native grid batch failed")
                finally:
                    proxy.cut()
                    if child.poll() is None:
                        child.kill()
            assert fixture._admin(f"SELECT id,label FROM {DATABASE}.fixture_grid_simple ORDER BY id") == ["1\tkept update", "3\tNULL"]
            print(f"{family} {fixture.version} grid batch passed on {platform.system()} {platform.machine()}.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("releases", nargs="*")
    cases = parser.parse_args().releases or list(MATRIX)
    if any(case not in MATRIX for case in cases):
        parser.error("choose from " + ", ".join(MATRIX))
    records = subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--offline",
            "-p",
            "datastratum-mysql",
            "--test",
            "table",
            "--no-run",
            "--message-format=json",
        ],
        cwd=REPO,
        check=True,
        capture_output=True,
    )
    [test] = [
        r["executable"]
        for line in records.stdout.splitlines()
        if (r := json.loads(line)).get("executable") and r["target"]["name"] == "table"
    ]
    for key in cases:
        run_case(test, *MATRIX[key])
        run_grid_case(test, *MATRIX[key])
