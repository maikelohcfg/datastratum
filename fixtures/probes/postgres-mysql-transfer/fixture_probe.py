"""Rehearse the seven fixture mappings in disposable PostgreSQL and MySQL containers."""

from contextlib import ExitStack, contextmanager
import hashlib
from itertools import islice
from pathlib import Path
import re
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[3]
SIZE = 100_000
CHUNK = 1_000
PG = "postgres:16.16-bookworm"
MYSQL = "mysql:8.4"
SCHEMA = """CREATE TABLE customers (
 id BIGINT PRIMARY KEY, name TEXT NOT NULL, email VARCHAR(254) NOT NULL UNIQUE,
 credit_limit DECIMAL(24,8) NOT NULL, joined_at DATETIME(6) NOT NULL,
 notes TEXT, phone VARCHAR(32)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"""
SOURCE = """SELECT id, encode(convert_to(name,'UTF8'),'hex'), encode(convert_to(email,'UTF8'),'hex'),
 credit_limit::text, to_char(joined_at AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US'),
 coalesce(encode(convert_to(notes,'UTF8'),'hex'),'-'),coalesce(encode(convert_to(phone,'UTF8'),'hex'),'-')
 FROM customers ORDER BY id"""
DEST = """SELECT id,LOWER(HEX(name)),LOWER(HEX(email)),CAST(credit_limit AS CHAR),
 DATE_FORMAT(joined_at,'%Y-%m-%d %H:%i:%s.%f'),IFNULL(LOWER(HEX(notes)),'-'),
 IFNULL(LOWER(HEX(phone)),'-') FROM customers"""


def run(*args, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


@contextmanager
def engine(image, env, cmd, datadir, ping):
    cid = subprocess.check_output(
        [
            "docker",
            "run",
            "--pull=never",
            "--rm",
            "--detach",
            "--network",
            "none",
            "--label",
            "org.datastratum.test=transfer-design",
            "--tmpfs",
            datadir,
            "-e",
            env,
            image,
            *cmd,
        ],
        text=True,
    ).strip()
    try:
        for _ in range(140):
            result = subprocess.run(["docker", "exec", cid, *ping], capture_output=True)
            if result.returncode == 0:
                # MySQL initializes with a temporary socket. The final server is PID 1.
                if (
                    image != MYSQL
                    or subprocess.check_output(
                        ["docker", "exec", cid, "cat", "/proc/1/comm"], text=True
                    ).strip()
                    == "mysqld"
                ):
                    break
            time.sleep(0.5)
        else:
            raise RuntimeError("Fixture did not start: " + image)
        yield cid
    finally:
        run("docker", "rm", "--force", cid, stdout=subprocess.DEVNULL)


def pg(cid, query, user="postgres", out=None):
    data = run(
        "docker",
        "exec",
        "-i",
        cid,
        "psql",
        "-XqAt",
        "-F",
        "\t",
        "-v",
        "ON_ERROR_STOP=1",
        "-U",
        user,
        "-d",
        "postgres",
        input=query.encode(),
        stdout=out or subprocess.PIPE,
    )
    return None if out else data.stdout.decode().strip()


def my(cid, query, user="root", out=None):
    data = run(
        "docker",
        "exec",
        "-i",
        cid,
        "mysql",
        "--protocol=socket",
        "--default-character-set=utf8mb4",
        "--batch",
        "--raw",
        "--skip-column-names",
        "-u" + user,
        input=query.encode(),
        stdout=out or subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    return None if out else data.stdout.decode().strip()


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def canonical_keys(path):
    with path.open("rb") as f:
        sha = hashlib.sha256()
        for count, row in enumerate(f, 1):
            key = row.split(b"\t", 1)[0]
            assert int(key) == count
            sha.update(key + b"\n")
        assert count == SIZE
    return sha.hexdigest()


def customer(line):
    key, name, email, decimal, instant, notes, phone = line.rstrip("\n").split("\t")
    assert key.isdigit() and re.fullmatch(r"-?\d+\.\d{8}", decimal)
    assert re.fullmatch(r"\d{4}-\d\d-\d\d \d\d:\d\d:\d\d\.\d{6}", instant)

    def native(v):
        if v == "-":
            return "NULL"
        assert re.fullmatch(r"(?:[a-f0-9]{2})*", v)
        return "CONVERT(X'" + v + "' USING utf8mb4)"

    return (
        "("
        + ",".join(
            [
                key,
                native(name),
                native(email),
                decimal,
                "'" + instant + "'",
                native(notes),
                native(phone),
            ]
        )
        + ")"
    )


def block(rows, terminal="COMMIT"):
    # Only generated customer values from this private fixture enter this batch.
    return (
        "START TRANSACTION; INSERT INTO customers VALUES "
        + ",".join(map(customer, rows))
        + "; "
        + terminal
        + ";\n"
    )


def main():
    with ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory()))
        p = stack.enter_context(
            engine(
                PG,
                "POSTGRES_HOST_AUTH_METHOD=trust",
                [],
                "/var/lib/postgresql/data",
                ["pg_isready", "-U", "postgres"],
            )
        )
        m = stack.enter_context(
            engine(
                MYSQL,
                "MYSQL_ALLOW_EMPTY_PASSWORD=yes",
                ["--skip-networking"],
                "/var/lib/mysql",
                ["mysqladmin", "--protocol=socket", "-uroot", "ping"],
            )
        )
        seed = (ROOT / "fixtures/postgres/seed.sql").read_text()

        def between(start, end):
            return seed[seed.index(start) : seed.index(end, seed.index(start))]

        pg(
            p,
            between("CREATE TABLE customers", "CREATE TABLE products")
            + between("INSERT INTO customers", "INSERT INTO products").replace(
                ":customers", str(SIZE)
            )
            + between(
                "ALTER TABLE customers ADD COLUMN phone",
                "ALTER TABLE orders ADD CONSTRAINT",
            )
            + "CREATE ROLE ds_reader LOGIN; GRANT SELECT ON customers TO ds_reader;",
        )
        my(
            m,
            "CREATE DATABASE datastratum_fixture; USE datastratum_fixture; "
            + SCHEMA
            + "; INSERT INTO customers VALUES (-1,'Existing','existing@example.invalid',0,'2020-01-01',NULL,NULL); "
            + "CREATE USER ds_transfer@localhost; GRANT SELECT,INSERT ON datastratum_fixture.customers TO ds_transfer@localhost;",
        )
        session = "USE datastratum_fixture; SET SESSION time_zone='+00:00'; SET SESSION sql_mode='STRICT_ALL_TABLES'; "

        def write(query, user="ds_transfer", out=None):
            return my(m, session + query, user, out)

        existing_row = write(DEST + " WHERE id=-1")
        assert existing_row
        source, dest = root / "source.tsv", root / "dest.tsv"
        with source.open("wb") as f:
            pg(
                p,
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; "
                + SOURCE
                + "; COMMIT;",
                "ds_reader",
                f,
            )
        with source.open() as f:
            for n in range(1, 101):
                rows = list(islice(f, CHUNK))
                assert len(rows) == CHUNK
                if n == 41:
                    scope = " WHERE id BETWEEN 40001 AND 41000 ORDER BY id"
                    write(block(rows, "ROLLBACK"))
                    assert write(DEST + scope) == ""
                    write(
                        "INSERT INTO customers VALUES (40500,'Conflict','collision@example.invalid',0,'2020-01-01',NULL,NULL);",
                        "root",
                    )
                    try:
                        write(block(rows))
                    except subprocess.CalledProcessError as e:
                        assert b"ERROR 1062 (23000)" in e.stderr
                    else:
                        raise AssertionError("Expected duplicate key rejection")
                    assert (
                        write(
                            "SELECT COUNT(*) FROM customers WHERE id BETWEEN 40001 AND 41000"
                        )
                        == "1"
                    )
                    write("DELETE FROM customers WHERE id=40500", "root")
                write(block(rows))
                if n == 41:
                    assert write(DEST + scope) + "\n" == "".join(rows)
            assert not f.readline()
        with dest.open("wb") as f:
            write(
                "START TRANSACTION WITH CONSISTENT SNAPSHOT; "
                + DEST
                + " WHERE id>0 ORDER BY id; COMMIT;",
                out=f,
            )
        fresh_source = root / "fresh-source.tsv"
        with fresh_source.open("wb") as f:
            pg(
                p,
                "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; "
                + SOURCE
                + "; COMMIT;",
                "ds_reader",
                f,
            )
        assert digest(source) == digest(fresh_source) == digest(dest)
        assert (
            canonical_keys(source)
            == canonical_keys(fresh_source)
            == canonical_keys(dest)
        )
        stats = write(
            "SELECT COUNT(*),SUM(id>0),SUM(id>0 AND notes IS NULL),SUM(id>0 AND notes=''),SUM(id>0 AND phone IS NULL) FROM customers"
        )
        assert (
            stats == "100001\t100000\t33333\t33333\t50000"
            and write(DEST + " WHERE id=-1") == existing_row
        )
        print(
            "PostgreSQL",
            pg(p, "SHOW server_version"),
            "· MySQL",
            my(m, "SELECT VERSION()"),
        )
        print(
            "100,000 source keys and canonical rows agreed; one existing target-only row preserved."
        )
        print(
            "Chunk 41 readbacks reproduced all-absent after rollback, duplicate SQLSTATE 23000, mixed and all-matching."
        )
        print("Ordered keys SHA-256", canonical_keys(dest))
        print("Ordered values SHA-256", digest(dest))


if __name__ == "__main__":
    main()
