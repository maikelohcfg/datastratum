"""Run native desktop Explorer checks against disposable, digest-pinned databases."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import secrets
import subprocess
import tempfile
import time

from postgres_desktop_fixture import ROOT, tls


@contextmanager
def server(profile, service, image_name, port, *options, arguments=(), env=None):
    image = tls.pinned_image(profile, service, image_name)
    instance = subprocess.run(
        ["docker", "run", "-d", "--rm", "--label", "org.datastratum.test=server-explorer",
         "-p", f"127.0.0.1::{port}", *options, image, *arguments],
        check=True, capture_output=True, text=True, cwd=ROOT, env=env, timeout=120,
    ).stdout.strip()
    try:
        yield instance, tls.published_port(instance, port)
    finally:
        subprocess.run(["docker", "rm", "-fv", instance], check=True, timeout=30,
                       stdout=subprocess.DEVNULL)


@contextmanager
def secret_file(password):
    with tempfile.TemporaryDirectory(prefix="datastratum-explorer-") as directory:
        path = Path(directory) / "reader"
        path.write_text(password, encoding="ascii")
        path.chmod(0o600)
        yield str(path)


@contextmanager
def mongodb(authenticated=False, sets=False):
    password = secrets.token_hex(32)
    env = {**os.environ, "EXPLORER_PASSWORD": password}
    options = []
    if authenticated:
        env.update(MONGO_INITDB_ROOT_USERNAME="explorer_owner", MONGO_INITDB_ROOT_PASSWORD=secrets.token_hex(32))
        options = ["-e", "MONGO_INITDB_ROOT_USERNAME", "-e", "MONGO_INITDB_ROOT_PASSWORD"]
    mode = "--auth" if authenticated else "--noauth"
    with server("nosql", "mongo", "mongo", 27017, "-e", "EXPLORER_PASSWORD", *options, env=env,
                arguments=("mongod", "--bind_ip_all", mode)) as (instance, port):
        shell = ("mongosh", "--quiet", "--norc", "--host", "127.0.0.1")
        if authenticated:
            tls.wait_container(instance, "sh", "-ec", 'test "$(cat /proc/1/comm)" = mongod')
        tls.wait_container(instance, *shell, "--eval", "db.runCommand({ping: 1})")
        seed = ""
        if authenticated:
            seed = """
const admin = db.getSiblingDB('admin');
if (!admin.auth(process.env.MONGO_INITDB_ROOT_USERNAME, process.env.MONGO_INITDB_ROOT_PASSWORD).ok)
    throw Error('fixture setup login failed');
admin.createUser({user: 'explorer_reader', pwd: process.env.EXPLORER_PASSWORD,
    roles: ['explorer_alpha', 'explorer_beta'].map(db => ({role: 'readWrite', db}))});
"""
            if sets:
                # Authorize the same login before the server is reviewed. Only
                # the database inventory changes while the grants are live.
                seed += "admin.grantRolesToUser('explorer_reader', [{role:'read', db:'explorer_added'}]);\n"
        seed += """
const assert = require('assert');
for (const [database, marker] of [['explorer_alpha', 'alpha'], ['explorer_beta', 'beta']]) {
    const target = db.getSiblingDB(database);
    assert(target.activity.insertOne({_id: ObjectId('000000000000000000000001'),
        marker, counter: Long.fromString('9007199254740993')}).acknowledged);
    assert.strictEqual(target.createCollection(`${marker}_only`).ok, 1);
}
print(db.version());
"""
        version = subprocess.run(
            ["docker", "exec", "-i", instance, *shell, "--file", "/dev/stdin"],
            input=seed, check=True, capture_output=True, text=True, timeout=30,
        ).stdout.strip()
        print(f"MongoDB {version}, loopback, {mode}, plain transport", flush=True)

        def add_database():
            login = """
if (!db.getSiblingDB('admin').auth(process.env.MONGO_INITDB_ROOT_USERNAME, process.env.MONGO_INITDB_ROOT_PASSWORD).ok)
    throw Error('fixture setup login failed');
""" if authenticated else ""
            subprocess.run(
                ["docker", "exec", "-i", instance, *shell, "--file", "/dev/stdin"],
                input=login + "db.getSiblingDB('explorer_added').activity.insertOne({marker:'added'});",
                check=True, capture_output=True, text=True, timeout=30,
            )

        variables = {"DS_EXPLORER_MONGO_PORT": str(port)}
        if authenticated:
            with secret_file(password) as path:
                yield {**variables, "DS_EXPLORER_MONGO_PASSWORD_FILE": path}, add_database
        else:
            yield variables, add_database


@contextmanager
def postgresql(ai=False, sets=False):
    env = {**os.environ, "POSTGRES_PASSWORD": secrets.token_hex(32)}
    with server("core", "postgres-dev", "postgres", 5432, "-e", "POSTGRES_PASSWORD",
                "-e", "POSTGRES_HOST_AUTH_METHOD=scram-sha-256", env=env) as (instance, port):
        tls.wait_container(instance, "pg_isready", "-h", "127.0.0.1", "-U", "postgres")

        def psql(database, sql):
            return subprocess.run(
                ["docker", "exec", "-i", instance, "psql", "-XAt", "-v", "ON_ERROR_STOP=1",
                 "-U", "postgres", "-d", database],
                input=sql, check=True, capture_output=True, text=True, timeout=30,
            ).stdout.strip()

        password = secrets.token_hex(32)
        psql("postgres", f"""
CREATE ROLE explorer_reader LOGIN PASSWORD '{password}';
CREATE DATABASE explorer_alpha;
CREATE DATABASE explorer_beta;
CREATE DATABASE explorer_no_connect;
CREATE DATABASE explorer_disabled WITH ALLOW_CONNECTIONS false;
REVOKE CONNECT ON DATABASE explorer_no_connect FROM PUBLIC;
""")
        if sets:
            psql("postgres", """
CREATE DATABASE explorer_custom_template WITH IS_TEMPLATE true;
CREATE DATABASE explorer_replaced;
""")
        if ai:
            psql("postgres", """
CREATE ROLE ds_ai_meta NOLOGIN NOINHERIT;
GRANT ds_ai_meta TO explorer_reader WITH INHERIT FALSE, SET TRUE;
""")
        for marker in ("alpha", "beta"):
            psql(f"explorer_{marker}", f"""
CREATE SCHEMA {marker}_only;
CREATE SCHEMA explorer_hidden_schema;
GRANT USAGE ON SCHEMA {marker}_only TO explorer_reader;
CREATE TABLE public.activity (marker text NOT NULL);
INSERT INTO public.activity VALUES ('{marker}');
GRANT SELECT ON public.activity TO explorer_reader;
""")
            if ai:
                psql(f"explorer_{marker}", """
GRANT USAGE ON SCHEMA public TO ds_ai_meta;
GRANT REFERENCES(marker) ON public.activity TO ds_ai_meta;
""")
        version = psql("postgres", "SHOW server_version;")
        print(f"PostgreSQL {version}, loopback, restricted login, plain transport", flush=True)

        def add_database():
            # A new database under a previously authorized name has a new
            # PostgreSQL OID. Future access must not follow that replacement.
            psql("postgres", """
ALTER DATABASE explorer_replaced RENAME TO explorer_retired;
REVOKE CONNECT ON DATABASE explorer_retired FROM PUBLIC;
CREATE DATABASE explorer_replaced;
CREATE DATABASE explorer_added;
CREATE DATABASE explorer_new_template WITH IS_TEMPLATE true;
""")
            psql("explorer_added", """
CREATE TABLE public.activity (marker text NOT NULL);
INSERT INTO public.activity VALUES ('added');
GRANT SELECT ON public.activity TO explorer_reader;
GRANT USAGE ON SCHEMA public TO ds_ai_meta;
GRANT REFERENCES(marker) ON public.activity TO ds_ai_meta;
""")

        with secret_file(password) as path:
            yield {"DS_EXPLORER_PG_PORT": str(port), "DS_EXPLORER_PG_PASSWORD_FILE": path}, add_database


@contextmanager
def key_family(engine, sets=False):
    password = secrets.token_hex(32)
    env = {**os.environ, "REDISCLI_AUTH": password, "VALKEYCLI_AUTH": password}
    image = engine if engine == "redis" else "valkey/valkey"
    count = 256 if sets and engine == "redis" else 16
    start = ('umask 077; echo "requirepass $REDISCLI_AUTH" > /tmp/explorer.conf; '
             f'echo "databases {count}" >> /tmp/explorer.conf; '
             f'exec {engine}-server /tmp/explorer.conf')
    with server("nosql", engine, image, 6379, "-e", "REDISCLI_AUTH", "-e", "VALKEYCLI_AUTH",
                arguments=("sh", "-ec", start), env=env) as (instance, port):
        client = f"{engine}-cli"
        if tls.wait_container(instance, client, "PING") != "PONG":
            raise RuntimeError("Fixture login failed")
        print(tls.output("docker", "exec", instance, f"{engine}-server", "--version"), flush=True)
        for index, marker in [("0", "zero"), ("3", "three")]:
            if tls.output("docker", "exec", instance, client, "-n", index, "SET", marker, "here") != "OK":
                raise RuntimeError("Could not seed the key fixture")
        with secret_file(password) as path:
            yield {"DS_EXPLORER_KEY_PORT": str(port), "DS_EXPLORER_KEY_PASSWORD_FILE": path}, None


@contextmanager
def mysql_family(engine, *, secondary=False):
    password_var = "MYSQL_ROOT_PASSWORD" if engine == "mysql" else "MARIADB_ROOT_PASSWORD"
    env = {**os.environ, password_var: secrets.token_hex(32)}
    with server("relational", engine, engine, 3306, "-e", password_var, env=env) as (instance, port):
        client = f'MYSQL_PWD="${password_var}" exec {engine} -uroot --protocol=tcp -h127.0.0.1 -N -B'
        version = tls.wait_container(instance, "sh", "-ec", client + " -e 'SELECT VERSION()'")
        password = secrets.token_hex(32)
        # Distinguish same-name catalogs on the two local MCP test servers.
        extra_column = ", secondary_only INT" if secondary else ""
        seed = f"""
CREATE USER 'explorer_reader'@'%' IDENTIFIED BY '';
CREATE USER 'explorer_password'@'%' IDENTIFIED BY '{password}';
CREATE DATABASE explorer_alpha;
CREATE DATABASE explorer_beta;
CREATE DATABASE explorer_hidden;
CREATE TABLE explorer_alpha.activity (id INT PRIMARY KEY, marker VARCHAR(10) NOT NULL, alpha_only INT{extra_column});
CREATE TABLE explorer_beta.activity (id INT PRIMARY KEY, marker VARCHAR(10) NOT NULL, beta_only INT{extra_column});
CREATE TABLE explorer_hidden.activity LIKE explorer_alpha.activity;
INSERT INTO explorer_alpha.activity (id, marker) VALUES (1, 'alpha');
INSERT INTO explorer_beta.activity (id, marker) VALUES (1, 'beta');
GRANT SELECT ON explorer_alpha.activity TO 'explorer_reader'@'%';
GRANT SELECT ON explorer_beta.activity TO 'explorer_reader'@'%';
GRANT SELECT ON explorer_alpha.activity TO 'explorer_password'@'%';
GRANT SELECT ON explorer_beta.activity TO 'explorer_password'@'%';
"""
        subprocess.run(["docker", "exec", "-i", instance, "sh", "-ec", client], input=seed,
                       check=True, capture_output=True, text=True, timeout=30)
        print(f"{engine} {version}, loopback, restricted logins with and without passwords, plain transport", flush=True)

        def add_database():
            subprocess.run(["docker", "exec", "-i", instance, "sh", "-ec", client], input="""
CREATE DATABASE explorer_added;
CREATE TABLE explorer_added.activity LIKE explorer_alpha.activity;
INSERT INTO explorer_added.activity (id, marker) VALUES (1, 'added');
GRANT SELECT ON explorer_added.activity TO 'explorer_password'@'%';
""", check=True, capture_output=True, text=True, timeout=30)

        with secret_file(password) as path:
            yield {"DS_EXPLORER_MYSQL_PORT": str(port), "DS_EXPLORER_MYSQL_PASSWORD_FILE": path}, add_database


def run_with_new_database(command, variables, add_database):
    """Wait for both clients to finish consent before changing membership."""
    with tempfile.TemporaryDirectory(prefix="datastratum-membership-") as directory:
        signal = Path(directory)
        env = {**os.environ, **variables, "DS_EXPLORER_AI_SIGNAL": directory}
        with subprocess.Popen(command, cwd=ROOT, env=env) as process:
            try:
                deadline = time.monotonic() + 300
                while not (signal / "request").exists():
                    if process.poll() is not None:
                        raise RuntimeError("The fixture ended before checking new database membership")
                    if time.monotonic() > deadline:
                        raise TimeoutError("Timed out waiting for database consent")
                    time.sleep(0.1)
                add_database()
                (signal / "complete").touch()
                if process.wait(timeout=120):
                    raise subprocess.CalledProcessError(process.returncode, command)
            finally:
                if process.poll() is None:
                    process.kill()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=("mongodb", "postgresql", "mysql", "mariadb", "redis", "valkey", "all"), default="all")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--ai", action="store_true",
                      help="Exercise paired MCP access to a non-default database via desktop IPC")
    mode.add_argument("--ai-sets", action="store_true",
                      help="Exercise selected, fixed, and future MCP database permissions")
    parser.add_argument("--test-binary", type=Path,
                        help="Reuse a compiled datastratum-desktop Rust test executable")
    args = parser.parse_args()
    if args.test_binary:
        command = [str(args.test_binary.resolve(strict=True))]
        options = []
    else:
        command = ["cargo", "test", "--locked", "-p", "datastratum-desktop", "--bin",
                   "datastratum-desktop"]
        options = ["--"]
    fixtures = {"mongodb": mongodb, "postgresql": lambda: postgresql(args.ai or args.ai_sets, args.ai_sets),
                "mysql": lambda: mysql_family("mysql"), "mariadb": lambda: mysql_family("mariadb"),
                "redis": lambda: key_family("redis", args.ai_sets), "valkey": lambda: key_family("valkey", args.ai_sets)}
    for engine, fixture in fixtures.items():
        if args.engine not in (engine, "all"):
            continue
        test = ("server_explorer_ipc_tests::ai::paired_database_access" if args.ai
                else f"server_explorer_ipc_tests::live_{engine}_sibling_database")
        if args.ai_sets:
            test = "server_explorer_ipc_tests::ai::sets::paired_database_sets"
        if args.test_binary and f"{test}: test" not in tls.output(
            *command, "--list", "--ignored"
        ).splitlines():
            parser.error(f"the supplied executable has no ignored test named {test}")
        scenarios = [fixture, lambda: mongodb(authenticated=True, sets=args.ai_sets)] if engine == "mongodb" else [fixture]
        for scenario in scenarios:
            with scenario() as (variables, add_database):
                if args.ai or args.ai_sets:
                    variables["DS_EXPLORER_AI"] = engine
                invocation = [*command, test, *options, "--ignored", "--exact"]
                if args.ai_sets and add_database is not None:
                    run_with_new_database(invocation, variables, add_database)
                else:
                    subprocess.run(invocation, check=True, cwd=ROOT, env={**os.environ, **variables})


if __name__ == "__main__":
    main()
