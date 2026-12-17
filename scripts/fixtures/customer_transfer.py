"""Isolated TLS engines and independent PostgreSQL/MySQL customer value comparisons."""

from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import runpy
import secrets
import subprocess

from postgres_desktop_fixture import ROOT, database_fixture, tls
from .mysql_profile import IMAGES

design = runpy.run_path(
    str(ROOT / "fixtures/probes/postgres-mysql-transfer/fixture_probe.py")
)
MYSQL_HOST = "mysql.datastratum.test"
MYSQL_DB = "datastratum_fixture"
EXISTING = "-1\t4578697374696e67\t6578697374696e67406578616d706c652e696e76616c6964\t0.00000000\t2020-01-01 00:00:00.000000\t-\t-"


def query(command, statement, output=None):
    result = subprocess.run(
        command,
        input=statement.encode("utf-8"),
        stdout=output or subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=180,
    )
    if result.returncode:
        # Driver errors can include customer data. Fixture owners inspect only the error code.
        raise RuntimeError(f"{command[4]} fixture command exited {result.returncode}")
    return result.stdout.decode("utf-8").strip() if output is None else None


@dataclass
class Customers:
    pg: str
    mysql: str
    network: str
    password: str

    def source(self, statement, output=None):
        return query(
            [
                "docker",
                "exec",
                "-i",
                self.pg,
                "psql",
                "-XqAt",
                "-F",
                "\t",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                "postgres",
                "postgres",
            ],
            statement,
            output,
        )

    def target(self, statement, output=None):
        # The file contains a randomly generated password for this disposable server.
        return query(
            [
                "docker",
                "exec",
                "-i",
                self.mysql,
                "sh",
                "-ec",
                'export MYSQL_PWD="$(cat /run/ds/owner)"; exec mysql --protocol=socket '
                "--batch --raw --skip-column-names --default-character-set=utf8mb4 -uroot",
            ],
            statement,
            output,
        )

    def seed(self, size):
        seed = (ROOT / "fixtures/postgres/seed.sql").read_text()

        def portion(start, end):
            return seed[seed.index(start) : seed.index(end, seed.index(start))]

        self.source(
            "SET TIME ZONE 'UTC'; "
            + portion("CREATE TABLE customers", "CREATE TABLE products")
            + portion("INSERT INTO customers", "INSERT INTO products").replace(
                ":customers", str(size)
            )
            + portion(
                "ALTER TABLE customers ADD COLUMN phone",
                "ALTER TABLE orders ADD CONSTRAINT",
            )
            + f"CREATE ROLE ds_reader LOGIN PASSWORD '{self.password}'; GRANT SELECT ON customers TO ds_reader;"
        )
        self.target(
            f"CREATE DATABASE {MYSQL_DB}; USE {MYSQL_DB}; "
            + design["SCHEMA"]
            + "; INSERT INTO customers VALUES (-1,'Existing','existing@example.invalid',0,'2020-01-01',NULL,NULL); "
            + f"CREATE USER 'ds_transfer'@'%' IDENTIFIED BY '{self.password}' REQUIRE SSL; "
            + f"GRANT SELECT, INSERT ON {MYSQL_DB}.customers TO 'ds_transfer'@'%';"
        )
        assert self.source("SELECT count(*) FROM public.customers") == str(size)

    def reconcile(self, temp, size):
        source = temp / "verified-source.tsv"
        target = temp / "verified-destination.tsv"
        with source.open("wb") as f:
            self.source(
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; "
                + design["SOURCE"]
                + "; COMMIT;",
                f,
            )
        prefix = f"USE {MYSQL_DB}; SET SESSION time_zone='+00:00'; "
        with target.open("wb") as f:
            self.target(prefix + design["DEST"] + " WHERE id>0 ORDER BY id;", f)
        with source.open("rb") as a, target.open("rb") as b:
            for _ in range(size):
                line = a.readline()
                assert line and line == b.readline()
            assert not a.read(1) and not b.read(1)
        assert self.target(prefix + "SELECT count(*) FROM customers") == str(size + 1)
        assert self.target(prefix + design["DEST"] + " WHERE id=-1") == EXISTING
        with target.open("rb") as f:
            print(
                f"Independent PostgreSQL and MySQL reads matched all seven values for {size:,} keys. "
                f"The original destination-only row was preserved. SHA-256 {hashlib.file_digest(f, 'sha256').hexdigest()}",
                flush=True,
            )


@contextmanager
def start(temp, *, linux, size=100_000):
    with database_fixture(temp, linux) as (pg, network):
        assets = temp / "mysql-server"
        assets.mkdir(mode=0o700)
        (assets / "owner").write_text(secrets.token_hex(32))
        (assets / "owner").chmod(0o600)
        (assets / "san").write_text(
            f"subjectAltName=DNS:{MYSQL_HOST},DNS:localhost,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n"
        )

        def cert(*args):
            subprocess.run(
                ["openssl", *map(str, args)], cwd=temp, check=True, capture_output=True
            )

        cert(
            "req",
            "-new",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-subj",
            f"/CN={MYSQL_HOST}",
            "-keyout",
            assets / "server.key",
            "-out",
            assets / "server.csr",
        )
        cert(
            "x509",
            "-req",
            "-days",
            "2",
            "-sha256",
            "-in",
            assets / "server.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-extfile",
            assets / "san",
            "-out",
            assets / "server.crt",
        )
        (assets / "ca.crt").write_bytes((temp / "ca.crt").read_bytes())
        pg_secret = secrets.token_hex(28)
        startup = """set -eu
install -d -m 0700 -o mysql -g mysql /run/ds
for f in owner ca.crt server.crt server.key; do install -m 0600 -o mysql -g mysql "/fixture/$f" "/run/ds/$f"; done
exec docker-entrypoint.sh mysqld --ssl-ca=/run/ds/ca.crt --ssl-cert=/run/ds/server.crt --ssl-key=/run/ds/server.key --require-secure-transport=ON --innodb-buffer-pool-size=128M"""
        options = (
            ["--network", network, "--network-alias", MYSQL_HOST]
            if linux
            else ["-p", "127.0.0.1::3306"]
        )
        with tls.container(
            *options,
            "--mount",
            f"type=bind,src={assets},dst=/fixture,readonly",
            "-e",
            "MYSQL_ROOT_PASSWORD_FILE=/run/ds/owner",
            "--entrypoint",
            "sh",
            IMAGES["mysql"],
            "-ec",
            startup,
        ) as mysql:
            tls.wait_container(
                mysql,
                "sh",
                "-ec",
                'test "$(cat /proc/1/comm)" = mysqld && '
                'MYSQL_PWD="$(cat /run/ds/owner)" mysql --protocol=socket -uroot -Nse "SELECT 1"',
            )
            result = Customers(pg, mysql, network, pg_secret)
            result.seed(size)
            print(
                "PostgreSQL "
                + result.source("SHOW server_version")
                + " → MySQL "
                + result.target("SELECT VERSION()"),
                flush=True,
            )
            yield result
