"""Manage only the Compose project and generated data belonging to this checkout."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time


ROOT = Path(__file__).resolve().parents[2]
FIXTURES = ROOT / "fixtures"
STATE = FIXTURES / ".local"
PROJECT = "datastratum-fixtures-" + hashlib.sha256(str(ROOT).encode()).hexdigest()[:10]
TARGETS = {"development": ("postgres-dev", "dev"), "staging": ("postgres-staging", "staging")}
ROLES = {"owner": "ds_fixture", "reader": "ds_reader", "writer": "ds_writer"}
PROFILES = ("core", "relational", "nosql", "full", "ai", "network", "sqlserver-x64")
PORTS = {"dev": 15432, "staging": 15433, "mysql": 13306, "mariadb": 13307,
         "mssql": 11433, "mongo": 27028, "redis": 16379, "valkey": 16380,
         "ollama": 11435, "bastion": 12222, "toxiproxy": 18474, "proxypg": 15434}
SIZES = {"small": (100, 20, 1000, 250, 100),
         "medium": (10000, 1000, 100000, 25000, 1000),
         "large": (100000, 10000, 1000000, 250000, 10000)}


def init(overrides):
    if STATE.exists():
        if overrides:
            raise ValueError("Fixture state already exists. Port overrides are accepted only on first init.")
        settings()
        print("Fixture credentials and ports are already initialized.")
        return
    ports = PORTS.copy()
    for value in overrides:
        service, sep, raw = value.partition("=")
        if not sep or service not in ports or not raw.isdecimal() or not 1 <= int(raw) <= 65535:
            raise ValueError("Invalid --port. Use a service name and TCP port, e.g. dev=25432.")
        ports[service] = int(raw)
    if len(set(ports.values())) != len(ports):
        raise ValueError("Fixture services require distinct host ports.")
    temp = Path(tempfile.mkdtemp(prefix=".init-", dir=FIXTURES))
    try:
        names = [f"{prefix}-{role}" for _, prefix in TARGETS.values() for role in ROLES]
        names += ["mysql-owner", "mariadb-owner", "mongo-owner", "redis-owner", "valkey-owner", "mssql-owner"]
        for name in names:
            path = temp / name
            # Compose file-backed secrets are bind mounts. The private 0700 parent
            # protects them on the host; the mapped file must be readable by the image's own UID.
            path.write_text("Ds9!" + secrets.token_hex(24) + "\n", encoding="utf-8")
            path.chmod(0o444)
        env = [f"DS_PROJECT={PROJECT}"] + [f"DS_{service.upper()}_PORT={port}" for service, port in ports.items()]
        (temp / "compose.env").write_text("\n".join(env) + "\n", encoding="utf-8")
        temp.rename(STATE)
    finally:
        if temp.exists():
            shutil.rmtree(temp)
    print("Initialized private fixture credentials and loopback ports.")


def settings():
    config = STATE / "compose.env"
    if not config.is_file():
        raise ValueError("Initialize fixtures with 'manage.py init'.")
    values = dict(line.split("=", 1) for line in config.read_text().splitlines())
    if values.get("DS_PROJECT") != PROJECT:
        raise ValueError("Fixture state belongs to a different checkout. Start with a fresh private fixture directory.")
    return values


def compose(*args, stdin=None, capture=False):
    values = settings()
    env = os.environ.copy()
    env.update(values)
    env.pop("COMPOSE_PROFILES", None)
    return subprocess.run(
        ["docker", "compose", "--project-name", PROJECT, "--env-file", str(STATE / "compose.env"),
         "-f", str(ROOT / "compose.yaml"), *args], cwd=ROOT, env=env, input=stdin,
        text=True, stdout=subprocess.PIPE if capture else None, check=True,
    ).stdout


def pg(target, sql, *, capture=False, variables=None):
    service, _ = TARGETS[target]
    args = ["exec", "-T", service, "psql", "-X", "-qAt", "-v", "ON_ERROR_STOP=1",
            "-U", "ds_fixture", "-d", "datastratum_fixture"]
    for key, value in (variables or {}).items():
        args.extend(["-v", f"{key}={value}"])
    return compose(*args, stdin=sql, capture=capture)


def pg_seed_or_verify(action, size):
    customers, products, orders, _, _ = SIZES[size]
    variables = dict(size=size, customers=customers, products=products, orders=orders)
    for target in TARGETS:
        identity = pg(target, "SELECT target, coalesce(size,'empty') FROM ds_fixture_control.identity;", capture=True).strip()
        expected = f"{target}|{size}"
        if action == "seed" and identity == f"{target}|empty":
            pg(target, (FIXTURES / "postgres" / "seed.sql").read_text(), capture=True, variables={**variables, "target": target})
        elif identity != expected:
            raise ValueError(f"{target} fixture is {identity!r}, expected {expected!r}. Existing data was preserved.")
        pg(target, (FIXTURES / "postgres" / "verify.sql").read_text(), capture=True, variables={**variables, "target": target})
        print(f"Verified {target} {size}: {customers} customers, {products} products, {orders} orders.")


def verify_pg_roles(target):
    service, _ = TARGETS[target]
    scripts = {
        "reader": """BEGIN READ WRITE;
        SELECT 1 / (count(*) = 1)::int FROM public.orders WHERE id=1;
        DO $$ BEGIN
            UPDATE public.orders SET status=status WHERE id=-1;
            RAISE EXCEPTION 'unexpected reader update grant';
        EXCEPTION WHEN insufficient_privilege THEN NULL; END $$;
        ROLLBACK;""",
        "writer": """BEGIN;
        INSERT INTO public.ambiguous_rows VALUES ('temporary grant verification', 17);
        ROLLBACK;""",
    }
    for role, sql in scripts.items():
        shell = 'export PGPASSWORD="$(cat "/run/secrets/$1")"; shift; exec "$@"'
        compose("exec", "-T", service, "sh", "-ec", shell, "fixture-roles", role, "psql", "-X", "-qAt",
                "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-U", ROLES[role], "-d", "datastratum_fixture",
                stdin=sql, capture=True)


def nosql_seed_or_verify(action, size):
    customers, _, _, documents, keys = SIZES[size]
    params = {"action": action, "size": size, "count": documents, "customerCount": customers}
    source = "const { action, size, count, customerCount } = " + json.dumps(params) + ";\n"
    source += (FIXTURES / "nosql" / "activity.js").read_text()
    compose("exec", "-T", "mongo", "mongosh", "--quiet", "--norc", "--file", "/dev/stdin", stdin=source)
    program = (FIXTURES / "nosql" / "keys.lua").read_text()
    for service in ("redis", "valkey"):
        cli = f"{service}-cli"
        shell = 'export REDISCLI_AUTH="$(cat /run/secrets/password)"; exec "$@"'
        for first in range(1, keys + 1, 400):
            last = min(first + 399, keys)
            compose("exec", "-T", service, "sh", "-ec", shell, "fixture-cli", cli, "-e",
                    "--eval", "/dev/stdin", ",", action, size, str(first), str(last), str(keys),
                    stdin=program, capture=True)
        print(f"Verified {keys} {service} data keys with six native structures and TTL.")


def mysql_seed_or_verify(action):
    verify = """SELECT VERSION();
        SELECT COUNT(*) FROM fixture_type_samples;
        SELECT unsigned_value, exact_value, HEX(binary_value), MICROSECOND(local_time), notes IS NULL
        FROM fixture_type_samples WHERE id=1;
        SELECT CHAR_LENGTH(notes), exact_value FROM fixture_type_samples WHERE id=2;
    """
    seed = (FIXTURES / "relational" / "native_samples.sql").read_text() if action == "seed" else ""
    for service in ("mysql", "mariadb"):
        sql = "SET time_zone='+00:00';\n" + seed + "\n" + verify
        shell = 'export MYSQL_PWD="$(cat /run/secrets/password)"; exec "$@"'
        result = compose("exec", "-T", service, "sh", "-ec", shell, "fixture-db", service,
                         "--protocol=tcp", "-u", "root", "-BN", "datastratum_fixture",
                         stdin=sql, capture=True).strip().splitlines()
        expected = ["2", "18446744073709551615\t12345678901234567890.123456789012345678\t00FFAB\t123456\t1",
                    "0\t-0.000000000000000001"]
        if len(result) != 4 or result[1:] != expected or ("mariadb" in result[0].lower()) != (service == "mariadb"):
            raise ValueError(f"{service} identity or native type verification failed.")
        print(f"Verified {service} {result[0]} native types.")


def prepare_network():
    keydir = STATE / "ssh"
    if (keydir / "id_ed25519").is_file() and (keydir / "id_ed25519.pub").is_file():
        return
    temp = Path(tempfile.mkdtemp(prefix=".key-", dir=STATE))
    try:
        subprocess.run(["ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "datastratum-fixture",
                        "-f", str(temp / "id_ed25519")], check=True)
        temp.rename(keydir)
    finally:
        if temp.exists():
            shutil.rmtree(temp)


def verify_network():
    values = settings()
    port = values["DS_BASTION_PORT"]
    ssh_dir = STATE / "ssh"
    public = compose("exec", "-T", "bastion", "cat", "/config/ssh_host_keys/ssh_host_ed25519_key.pub",
                     capture=True).strip().split()
    if len(public) < 2 or public[0] != "ssh-ed25519":
        raise ValueError("Unexpected fixture bastion host-key format.")
    pinned = f"[127.0.0.1]:{port} {public[0]} {public[1]}\n"
    known_hosts = ssh_dir / "known_hosts"
    try:
        with known_hosts.open("x", encoding="utf-8") as out:
            out.write(pinned)
    except FileExistsError:
        if known_hosts.read_text(encoding="utf-8") != pinned:
            raise ValueError("Fixture bastion identity changed; the pinned host key was preserved.")
    request = struct.pack("!II", 8, 80877103)  # PostgreSQL SSLRequest, no credentials or query.
    ssh = ["ssh", "-F", os.devnull, "-o", "BatchMode=yes", "-o", "IdentitiesOnly=yes",
           "-o", "StrictHostKeyChecking=yes", "-o", "HostKeyAlgorithms=ssh-ed25519",
           "-o", f"UserKnownHostsFile={known_hosts}", "-o", f"GlobalKnownHostsFile={os.devnull}",
           "-i", str(ssh_dir / "id_ed25519"), "-p", port, "-W", "postgres-dev:5432", "dsfixture@127.0.0.1"]
    response = subprocess.run(ssh, input=request, stdout=subprocess.PIPE, timeout=15, check=True).stdout
    if response not in (b"S", b"N"):
        raise ValueError("The fixture bastion did not forward the PostgreSQL handshake.")
    with socket.create_connection(("127.0.0.1", int(values.get("DS_PROXYPG_PORT", PORTS["proxypg"]))), timeout=5) as client:
        client.sendall(request)
        if client.recv(1) not in (b"S", b"N"):
            raise ValueError("The Toxiproxy fixture did not forward the PostgreSQL handshake.")
    forwarded = verify_routed_services(ssh[:-3])
    print("Verified PostgreSQL handshakes through strict-host-key SSH and through Toxiproxy.")
    if forwarded:
        print("Verified unauthenticated protocol greetings through the same bastion for "
              + ", ".join(forwarded) + ".")


def mongo_hello():
    # OP_MSG {hello: 1, $db: "admin"}; hello needs no authentication.
    body = (b"\x10hello\x00" + struct.pack("<i", 1)
            + b"\x02$db\x00" + struct.pack("<i", 6) + b"admin\x00")
    document = struct.pack("<i", len(body) + 5) + body + b"\x00"
    message = struct.pack("<I", 0) + b"\x00" + document
    return struct.pack("<iiii", 16 + len(message), 1, 0, 2013) + message


def through_bastion(ssh, target, request, size):
    import selectors
    tunnel = subprocess.Popen([*ssh, "-W", target, "dsfixture@127.0.0.1"], stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        if request:
            tunnel.stdin.write(request)
            tunnel.stdin.flush()
        reply = b""
        with selectors.DefaultSelector() as wait:
            wait.register(tunnel.stdout, selectors.EVENT_READ)
            deadline = time.monotonic() + 15
            while len(reply) < size and time.monotonic() < deadline:
                if not wait.select(max(0.0, deadline - time.monotonic())):
                    break
                chunk = os.read(tunnel.stdout.fileno(), size - len(reply))
                if not chunk:
                    break
                reply += chunk
        return reply
    finally:
        tunnel.kill()
        tunnel.wait(timeout=5)


def verify_routed_services(ssh):
    # The fixture services speak their native protocols without TLS. Each check
    # proves only that the bastion forwards to the service; no credential is sent.
    running = set(compose("ps", "--status", "running", "--services", capture=True).split())
    checks = {
        "mysql": ("mysql:3306", b"", 5, lambda r: r[4:5] == b"\x0a"),
        "mariadb": ("mariadb:3306", b"", 5, lambda r: r[4:5] == b"\x0a"),
        "mongo": ("mongo:27017", mongo_hello(), 16,
                  lambda r: len(r) == 16 and struct.unpack("<i", r[12:16])[0] == 2013),
        "redis": ("redis:6379", b"PING\r\n", 7, lambda r: r.startswith((b"-NOAUTH", b"+PONG"))),
        "valkey": ("valkey:6379", b"PING\r\n", 7, lambda r: r.startswith((b"-NOAUTH", b"+PONG"))),
    }
    verified = []
    for service, (target, request, size, accepted) in checks.items():
        if service not in running:
            continue
        if not accepted(through_bastion(ssh, target, request, size)):
            raise ValueError(f"The fixture bastion did not forward the {service} protocol greeting.")
        verified.append(service)
    return verified


def up_profile(args):
    settings()
    if args.profile == "network":
        prepare_network()
    if args.profile == "sqlserver-x64":
        if not args.accept_sqlserver_eula:
            raise ValueError("Starting the SQL Server Developer image requires --accept-sqlserver-eula.")
        arch = subprocess.check_output(["docker", "info", "--format", "{{.Architecture}}"], text=True).strip()
        if arch not in ("x86_64", "amd64"):
            raise ValueError("Run this optional SQL Server fixture on a supported x64 Docker engine.")
        os.environ["DS_SQLSERVER_EULA"] = "Y"
    compose("--profile", args.profile, "up", "-d", "--wait", "--wait-timeout", "180")


def run_client(args):
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if not command:
        raise ValueError("Supply a local executable after --.")
    _, prefix = TARGETS[args.target]
    values = settings()
    env = os.environ.copy()
    env.pop("PGHOSTADDR", None)
    env.update(PGHOST="127.0.0.1", PGPORT=values[f"DS_{prefix.upper()}_PORT"],
               PGDATABASE="datastratum_fixture", PGUSER=ROLES[args.role],
               PGPASSWORD=(STATE / f"{prefix}-{args.role}").read_text().strip(),
               DATASTRATUM_FIXTURE_TARGET=args.target,
               DATASTRATUM_FIXTURE_STATE_DIR=str(STATE / "desktop-state"))
    return subprocess.run(command, env=env).returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    setup = commands.add_parser("init", help="generate fixture-only credentials and settings")
    setup.add_argument("--port", action="append", default=[], metavar="SERVICE=PORT")
    up = commands.add_parser("up", help="start fixtures and wait for service health")
    up.add_argument("--profile", choices=PROFILES, default="core")
    up.add_argument("--accept-sqlserver-eula", action="store_true", help="accept the terms for the optional x64 SQL Server image")
    commands.add_parser("down", help="stop this checkout's fixtures and preserve named volumes")
    for action in ("seed", "verify"):
        cmd = commands.add_parser(action)
        cmd.add_argument("--size", choices=SIZES, default="small")
        choices = ("core", "relational", "nosql", "full", "network") if action == "verify" else ("core", "relational", "nosql", "full")
        cmd.add_argument("--profile", choices=choices, default="core")
    clean = commands.add_parser("reset", help="explicitly remove this checkout's fixture containers and volumes")
    clean.add_argument("--confirm", choices=["delete-fixture-volumes"], required=True)
    client = commands.add_parser("exec", help="run a local command with PostgreSQL fixture connection variables")
    client.add_argument("--target", choices=TARGETS, default="development")
    client.add_argument("--role", choices=ROLES, default="owner")
    client.add_argument("command", nargs=argparse.REMAINDER)
    local = commands.add_parser("files", help="generate or verify deterministic local file fixtures")
    local.add_argument("--engine", choices=("sqlite", "duckdb"), default="sqlite")
    args = parser.parse_args()
    if args.action == "init":
        init(args.port)
    elif args.action == "up":
        up_profile(args)
    elif args.action == "down":
        compose("--profile", "*", "down")
    elif args.action == "reset":
        compose("--profile", "*", "down", "--volumes")
        (STATE / "ssh" / "known_hosts").unlink(missing_ok=True)
    elif args.action in ("seed", "verify"):
        if args.profile in ("core", "relational", "full"):
            pg_seed_or_verify(args.action, args.size)
            if args.action == "verify":
                for target in TARGETS:
                    verify_pg_roles(target)
        if args.profile in ("relational", "full"):
            mysql_seed_or_verify(args.action)
        if args.profile in ("nosql", "full"):
            nosql_seed_or_verify(args.action, args.size)
        if args.profile == "network":
            verify_network()
    elif args.action == "exec":
        return run_client(args)
    elif args.action == "files":
        from local_files import create_files
        settings()
        create_files(STATE, args.engine)
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print(f"Fixture command failed: {error}", file=sys.stderr)
        sys.exit(1)
