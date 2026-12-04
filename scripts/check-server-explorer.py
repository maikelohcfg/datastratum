"""Run native desktop Explorer checks against disposable, digest-pinned databases."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import secrets
import subprocess
import tempfile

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
def mongodb(authenticated=False):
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
        variables = {"DS_EXPLORER_MONGO_PORT": str(port)}
        if authenticated:
            with secret_file(password) as path:
                yield {**variables, "DS_EXPLORER_MONGO_PASSWORD_FILE": path}
        else:
            yield variables


@contextmanager
def postgresql():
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
        for marker in ("alpha", "beta"):
            psql(f"explorer_{marker}", f"""
CREATE SCHEMA {marker}_only;
CREATE SCHEMA explorer_hidden_schema;
GRANT USAGE ON SCHEMA {marker}_only TO explorer_reader;
CREATE TABLE public.activity (marker text NOT NULL);
INSERT INTO public.activity VALUES ('{marker}');
GRANT SELECT ON public.activity TO explorer_reader;
""")
        version = psql("postgres", "SHOW server_version;")
        print(f"PostgreSQL {version}, loopback, restricted login, plain transport", flush=True)
        with secret_file(password) as path:
            yield {"DS_EXPLORER_PG_PORT": str(port), "DS_EXPLORER_PG_PASSWORD_FILE": path}


@contextmanager
def key_family(engine):
    password = secrets.token_hex(32)
    env = {**os.environ, "REDISCLI_AUTH": password, "VALKEYCLI_AUTH": password}
    image = engine if engine == "redis" else "valkey/valkey"
    start = ('umask 077; echo "requirepass $REDISCLI_AUTH" > /tmp/explorer.conf; '
             f'exec {engine}-server /tmp/explorer.conf')
    with server("nosql", engine, image, 6379, "-e", "REDISCLI_AUTH", "-e", "VALKEYCLI_AUTH",
                arguments=("sh", "-ec", start), env=env) as (instance, port):
        client = f"{engine}-cli"
        if tls.wait_container(instance, client, "PING") != "PONG":
            raise RuntimeError("Fixture login failed")
        for index, marker in [("0", "zero"), ("3", "three")]:
            if tls.output("docker", "exec", instance, client, "-n", index, "SET", marker, "here") != "OK":
                raise RuntimeError("Could not seed the key fixture")
        with secret_file(password) as path:
            yield {"DS_EXPLORER_KEY_PORT": str(port), "DS_EXPLORER_KEY_PASSWORD_FILE": path}


@contextmanager
def mysql_family(engine):
    password_var = "MYSQL_ROOT_PASSWORD" if engine == "mysql" else "MARIADB_ROOT_PASSWORD"
    env = {**os.environ, password_var: secrets.token_hex(32)}
    with server("relational", engine, engine, 3306, "-e", password_var, env=env) as (instance, port):
        client = f'MYSQL_PWD="${password_var}" exec {engine} -uroot --protocol=tcp -h127.0.0.1 -N -B'
        version = tls.wait_container(instance, "sh", "-ec", client + " -e 'SELECT VERSION()'")
        password = secrets.token_hex(32)
        seed = f"""
CREATE USER 'explorer_reader'@'%' IDENTIFIED BY '';
CREATE USER 'explorer_password'@'%' IDENTIFIED BY '{password}';
CREATE DATABASE explorer_alpha;
CREATE DATABASE explorer_beta;
CREATE DATABASE explorer_hidden;
CREATE TABLE explorer_alpha.activity (id INT PRIMARY KEY, marker VARCHAR(10) NOT NULL, alpha_only INT);
CREATE TABLE explorer_beta.activity (id INT PRIMARY KEY, marker VARCHAR(10) NOT NULL, beta_only INT);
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
        with secret_file(password) as path:
            yield {"DS_EXPLORER_MYSQL_PORT": str(port), "DS_EXPLORER_MYSQL_PASSWORD_FILE": path}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--engine", choices=("mongodb", "postgresql", "mysql", "mariadb", "redis", "valkey", "all"), default="all")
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
    fixtures = {"mongodb": mongodb, "postgresql": postgresql,
                "mysql": lambda: mysql_family("mysql"), "mariadb": lambda: mysql_family("mariadb"),
                "redis": lambda: key_family("redis"), "valkey": lambda: key_family("valkey")}
    for engine, fixture in fixtures.items():
        if args.engine not in (engine, "all"):
            continue
        test = f"server_explorer_ipc_tests::live_{engine}_sibling_database"
        if args.test_binary and f"{test}: test" not in tls.output(
            *command, "--list", "--ignored"
        ).splitlines():
            parser.error(f"the supplied executable has no ignored test named {test}")
        scenarios = [fixture, lambda: mongodb(authenticated=True)] if engine == "mongodb" else [fixture]
        for scenario in scenarios:
            with scenario() as variables:
                subprocess.run([*command, test, *options, "--ignored", "--exact"], check=True,
                               cwd=ROOT, env={**os.environ, **variables})


if __name__ == "__main__":
    main()
