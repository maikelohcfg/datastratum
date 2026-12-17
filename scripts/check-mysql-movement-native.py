#!/usr/bin/env python3
"""Run the MySQL and MariaDB transfer driver tests in a disposable TLS container.

The tests in crates/mysql/tests/movement.rs need accounts that the fixture
login cannot create: a limited writer without TRIGGER, accounts with PROCESS
and with global privileges through active and inactive roles, and on MySQL
accounts and roles restricted by partial revokes (partial_revokes=ON).
Every account uses the container's generated reader secret.
"""

import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
import tempfile

from fixtures.mongo_browse import REPO
from fixtures.mysql_profile import DATABASE, IMAGES, start

WRITE = "SELECT, INSERT, UPDATE, DELETE"


def accounts(engine, secret):
    def user(name):
        return f"CREATE USER '{name}'@'%' IDENTIFIED BY '{secret}' REQUIRE SSL"

    statements = [
        f"GRANT ALL PRIVILEGES ON {DATABASE}.* TO 'ds_profile_reader'@'%'",
        # Writes without TRIGGER, so triggers stay hidden from this account.
        user("ds_movement_limited"),
        f"GRANT {WRITE} ON {DATABASE}.* TO 'ds_movement_limited'@'%'",
        # A trigger and a cascading key in a database the test accounts may not see.
        f"CREATE TABLE {DATABASE}.partial_parent (id INT PRIMARY KEY, code VARCHAR(20) NOT NULL UNIQUE, note VARCHAR(20)) ENGINE=InnoDB",
        f"CREATE TABLE {DATABASE}.partial_audit (id INT PRIMARY KEY) ENGINE=InnoDB",
        f"CREATE TRIGGER {DATABASE}.partial_parent_insert AFTER INSERT ON {DATABASE}.partial_parent FOR EACH ROW INSERT INTO {DATABASE}.partial_audit VALUES (NEW.id)",
        f"CREATE TABLE {DATABASE}.`partial-parent$x` (id INT PRIMARY KEY, code VARCHAR(20) NOT NULL UNIQUE) ENGINE=InnoDB",
        "CREATE DATABASE ds_hidden",
        f"CREATE TABLE ds_hidden.partial_child (id INT PRIMARY KEY, code VARCHAR(20), CONSTRAINT partial_follows FOREIGN KEY (code) REFERENCES {DATABASE}.partial_parent(code) ON UPDATE CASCADE) ENGINE=InnoDB",
        f"CREATE TABLE ds_hidden.`child-x` (id INT PRIMARY KEY, code VARCHAR(20), CONSTRAINT `odd-follows` FOREIGN KEY (code) REFERENCES {DATABASE}.`partial-parent$x`(code) ON UPDATE SET NULL) ENGINE=InnoDB",
        # A column named like a privilege list, and a trigger the account
        # cannot see. Its column grant must not read as table-wide TRIGGER.
        f"CREATE TABLE {DATABASE}.rv_t (id INT PRIMARY KEY, `q), TRIGGER, INSERT (z` INT) ENGINE=InnoDB",
        f"CREATE TRIGGER {DATABASE}.rv_t_insert AFTER INSERT ON {DATABASE}.rv_t FOR EACH ROW INSERT INTO {DATABASE}.partial_audit VALUES (NEW.id)",
        user("ds_column_name"),
        f"GRANT {WRITE} ON {DATABASE}.* TO 'ds_column_name'@'%'",
        f"GRANT REFERENCES (`q), TRIGGER, INSERT (z`), REFERENCES (id) ON {DATABASE}.rv_t TO 'ds_column_name'@'%'",
        # Database grants only, with PROCESS to read the InnoDB dictionary.
        user("ds_process"),
        f"GRANT {WRITE} ON {DATABASE}.* TO 'ds_process'@'%'",
        "GRANT PROCESS ON *.* TO 'ds_process'@'%'",
        # Global privileges through a role, active by default or not at all.
        # Write privileges stay direct: the table definition needs them.
        "CREATE ROLE ds_global_role",
        f"GRANT {WRITE}, TRIGGER ON *.* TO ds_global_role",
        user("ds_role_member"),
        f"GRANT {WRITE} ON {DATABASE}.* TO 'ds_role_member'@'%'",
        "GRANT ds_global_role TO 'ds_role_member'@'%'",
        user("ds_role_inactive"),
        f"GRANT {WRITE} ON {DATABASE}.* TO 'ds_role_inactive'@'%'",
        "GRANT ds_global_role TO 'ds_role_inactive'@'%'",
    ]
    if engine == "mariadb":
        statements.append("SET DEFAULT ROLE ds_global_role FOR 'ds_role_member'@'%'")
        return statements
    statements.append("SET DEFAULT ROLE ALL TO 'ds_role_member'@'%'")
    # Partial revokes: none, on the table's database, or on the hidden one.
    # Each case has a direct account, a role member and an account with both.
    for case, revoke in {
        "none": None,
        "trigger": f"TRIGGER ON {DATABASE}.*",
        "fk": f"{WRITE}, TRIGGER ON ds_hidden.*",
    }.items():
        name, role = f"ds_partial_{case}", f"ds_partial_{case}_role"
        member, mixed = f"ds_partial_{case}_member", f"ds_partial_{case}_mixed"
        statements += [
            user(name),
            f"GRANT {WRITE}, TRIGGER ON *.* TO '{name}'@'%'",
            f"CREATE ROLE '{role}'",
            f"GRANT {WRITE}, TRIGGER ON *.* TO '{role}'",
            user(member),
            f"GRANT {WRITE} ON {DATABASE}.* TO '{member}'@'%'",
            f"GRANT '{role}' TO '{member}'@'%'",
            f"SET DEFAULT ROLE ALL TO '{member}'@'%'",
            user(mixed),
            f"GRANT {WRITE}, TRIGGER ON *.* TO '{mixed}'@'%'",
            f"GRANT '{role}' TO '{mixed}'@'%'",
            f"SET DEFAULT ROLE ALL TO '{mixed}'@'%'",
        ]
        if revoke:
            statements += [f"REVOKE {revoke} FROM '{name}'@'%'", f"REVOKE {revoke} FROM '{role}'"]
    return statements


def run(binary, engine, names):
    with tempfile.TemporaryDirectory(prefix="ds-movement-") as temp:
        root = Path(temp)
        with start(root, engine) as fixture:
            secret = (root / "reader").read_text().strip()
            if engine == "mysql":
                # The fixture account creates triggers while binary logging is on.
                fixture._admin("SET GLOBAL log_bin_trust_function_creators=1")
                fixture._admin("SET PERSIST partial_revokes=ON")
            fixture._admin(";\n".join(accounts(engine, secret)))
            env = {
                **os.environ,
                "DS_TABLE_ROOT": temp,
                "DS_TABLE_FAMILY": engine,
                "DS_TABLE_PORT": str(fixture.port),
                "DS_TABLE_LIMITED_USER": "ds_movement_limited",
            }
            args = [binary, "--ignored", "--test-threads=1"]
            if names:
                args += ["--exact", *names]
            if subprocess.run(args, env=env).returncode:
                raise SystemExit(f"{engine} {fixture.version} transfer driver tests failed")
            print(f"{engine} {fixture.version} transfer driver tests passed on {platform.system()} {platform.machine()}.", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=sorted(IMAGES), required=True)
    parser.add_argument("tests", nargs="*", help="exact test names; all by default")
    options = parser.parse_args()
    records = subprocess.run(
        ["cargo", "test", "--locked", "-p", "datastratum-mysql", "--test", "movement",
         "--no-run", "--message-format=json"],
        cwd=REPO,
        check=True,
        capture_output=True,
    )
    [test] = [
        r["executable"]
        for line in records.stdout.splitlines()
        if (r := json.loads(line)).get("executable") and r["target"]["name"] == "movement"
    ]
    run(test, options.engine, options.tests)
