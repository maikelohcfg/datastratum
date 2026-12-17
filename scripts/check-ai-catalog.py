"""Exercise the engine entry points on newly created loopback databases."""

import argparse
import json
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import uuid

from postgres_desktop_fixture import ROOT, tls
from fixtures.mysql_profile import start as mysql_fixture

BINARIES = {}
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--engine", choices=("mysql", "mariadb", "postgresql", "all"), default="all"
)
parser.add_argument(
    "--test-binaries", nargs=2, type=Path, metavar=("MYSQL", "POSTGRES")
)
args = parser.parse_args()
if args.test_binaries:
    BINARIES = dict(
        zip(("mysql", "postgres"), (p.resolve(strict=True) for p in args.test_binaries))
    )
else:
    result = subprocess.run(
        [
            "cargo",
            "test",
            "--offline",
            "--locked",
            "-p",
            "datastratum-postgres",
            "-p",
            "datastratum-mysql",
            "--features",
            "datastratum-postgres/fixtures",
            "--test",
            "ai_catalog",
            "--no-run",
            "--message-format=json",
        ],
        cwd=ROOT,
        stdout=subprocess.PIPE,
        check=True,
    )
    for line in result.stdout.splitlines():
        item = json.loads(line)
        if item.get("executable") and item["target"]["name"] == "ai_catalog":
            family = (
                "mysql" if "datastratum-mysql" in item["package_id"] else "postgres"
            )
            BINARIES[family] = item["executable"]

maria = "mariadb:11.6.2@sha256:bfb1298c06cd15f446f1c59600b3a856dae861705d1a2bd2a00edbd6c74ba748"
for engine, image in (("mysql", None), ("mariadb", maria)):
    if args.engine not in (engine, "all"):
        continue
    with (
        tempfile.TemporaryDirectory(prefix="ds-ai-catalog-") as tmp,
        mysql_fixture(Path(tmp), engine, image=image) as db,
    ):
        db._admin("""
USE datastratum_fixture;
CREATE TABLE CatalogParent (id INT PRIMARY KEY);
CREATE TABLE CatalogChild (id INT PRIMARY KEY,parent_id INT,notes VARCHAR(32) DEFAULT 'private-default',
    FOREIGN KEY(parent_id) REFERENCES CatalogParent(id));
INSERT INTO CatalogParent VALUES(1);
INSERT INTO CatalogChild(id,parent_id) VALUES(2,1);
""")
        subprocess.run(
            [BINARIES["mysql"], "--ignored", "--nocapture"],
            env={
                **os.environ,
                "DS_TABLE_ROOT": tmp,
                "DS_TABLE_PORT": str(db.port),
                "DS_TABLE_FAMILY": engine,
            },
            check=True,
        )
        print(engine, db.version, flush=True)

if args.engine not in ("all", "postgresql"):
    raise SystemExit(0)

name = f"datastratum-ai-pg-{uuid.uuid4().hex}"
image = tls.pinned_image("core", "postgres-dev", "postgres")
with tempfile.TemporaryDirectory(prefix="ds-ai-catalog-pg-") as tmp:
    secret = secrets.token_hex(32)
    reader = Path(tmp) / "reader"
    reader.touch(mode=0o600)
    reader.write_text(secret)
    subprocess.run(
        [
            "docker",
            "run",
            "--rm",
            "-d",
            "--name",
            name,
            "--label",
            "org.datastratum.test=ai-catalog",
            "-p",
            "127.0.0.1::5432",
            "-e",
            "POSTGRES_PASSWORD",
            "-e",
            "POSTGRES_DB=catalog_fixture",
            image,
        ],
        stdout=subprocess.DEVNULL,
        check=True,
        env={**os.environ, "POSTGRES_PASSWORD": secrets.token_hex(32)},
    )
    try:
        tls.wait_container(
            name,
            "pg_isready",
            "-h",
            "127.0.0.1",
            "-U",
            "postgres",
            "-d",
            "catalog_fixture",
        )
        admin = [
            "docker",
            "exec",
            "-i",
            name,
            "psql",
            "-q",
            "-U",
            "postgres",
            "-d",
            "catalog_fixture",
            "-v",
            "ON_ERROR_STOP=1",
        ]
        subprocess.run(
            admin,
            input=f"""
CREATE ROLE ds_ai_meta NOLOGIN;
CREATE ROLE catalog_login NOINHERIT LOGIN PASSWORD '{secret}';
GRANT ds_ai_meta TO catalog_login;
CREATE TABLE "CatalogParent" (id integer PRIMARY KEY);
CREATE TABLE "CatalogChild" (id integer PRIMARY KEY, parent_id integer REFERENCES "CatalogParent",
    private_column text DEFAULT 'private-default');
CREATE INDEX child_parent_idx ON "CatalogChild" (parent_id);
CREATE INDEX private_idx ON "CatalogChild" (private_column);
CREATE INDEX mixed_private_idx ON "CatalogChild" (parent_id, private_column);
CREATE INDEX expression_private_idx ON "CatalogChild" (lower(private_column));
CREATE INDEX partial_private_idx ON "CatalogChild" (parent_id) WHERE private_column IS NOT NULL;
CREATE INDEX include_private_idx ON "CatalogChild" (parent_id) INCLUDE (private_column);
CREATE INDEX parent_expression_idx ON "CatalogParent" ((id + 31841));
CREATE INDEX parent_partial_idx ON "CatalogParent" (id) WHERE id > 31842;
GRANT SELECT(id,parent_id) ON "CatalogChild" TO catalog_login;
GRANT SELECT ON "CatalogParent" TO catalog_login;
GRANT REFERENCES ON "CatalogParent","CatalogChild" TO ds_ai_meta;
ANALYZE;
""",
            text=True,
            capture_output=True,
            check=True,
        )
        port = tls.published_port(name, 5432)
        postgres_env = {
            **os.environ,
            "DS_AI_READER_FILE": str(reader),
            "DS_AI_PG_PORT": str(port),
        }
        subprocess.run(
            [
                BINARIES["postgres"], "--ignored", "--nocapture", "--exact",
                "metadata_role_and_saved_login_must_both_authorize_each_column",
            ],
            env=postgres_env,
            check=True,
        )
        subprocess.run(
            admin,
            input="GRANT pg_read_all_stats TO ds_ai_meta;",
            text=True,
            capture_output=True,
            check=True,
        )
        subprocess.run(
            [
                BINARIES["postgres"], "--ignored", "--nocapture", "--exact",
                "authorized_activity_reports_lock_counters_without_session_details",
            ],
            env=postgres_env,
            check=True,
        )
        print(
            subprocess.check_output(
                ["docker", "exec", name, "postgres", "--version"], text=True
            ).strip(),
            flush=True,
        )
    finally:
        subprocess.run(
            ["docker", "rm", "-f", "-v", name], stdout=subprocess.DEVNULL, check=True
        )
