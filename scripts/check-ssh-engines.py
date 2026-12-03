"""Prove that saved MySQL, MariaDB, MongoDB, Redis and Valkey profiles route through a pinned bastion.

From the checkout, run python3 scripts/check-ssh-engines.py [engine ...]. It
needs Docker, OpenSSL, OpenSSH (ssh, ssh-agent, ssh-keygen) and the workspace
Rust toolchain. Pass --bastion-port to publish the bastion at a fixed loopback
port; the default picks a free one.

Each database runs with verified TLS on a private internal Docker network
without a published port. Only the bastion can reach it. The bastion uses the
tracked fixtures/network/forwarding.conf, plus one misnamed alias per engine so
the proof can show that TLS still checks the database hostname through the
tunnel. The desktop test opens the saved profile through its real connection
code and stamps each step; this script observes the database side, stops the
bastion and starts a replacement with a different host key at the same port.
"""

import argparse
from contextlib import ExitStack, contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
import time
import uuid


ROOT = Path(__file__).resolve().parents[1]
LABEL = "org.datastratum.test=ssh-engines"
TEST = "profile_network::ssh_fixture::saved_profile_routes_every_session_through_the_pinned_bastion"
READER = "ds_reader"
DATABASE = "app"
ENGINES = {
    "mysql": dict(service="mysql", port=3306, image="mysql"),
    "mariadb": dict(service="mariadb", port=3306, image="mariadb"),
    "mongodb": dict(service="mongo", port=27017, image="mongo"),
    "redis": dict(service="redis", port=6379, image="redis"),
    "valkey": dict(service="valkey", port=6379, image="valkey/valkey"),
}


def run(*args, **kwargs):
    kwargs.setdefault("check", True)
    return subprocess.run(args, **kwargs)


def output(*args, **kwargs):
    return run(*args, capture_output=True, text=True, **kwargs).stdout.strip()


def compose_image(service, repository):
    compose = (ROOT / "compose.yaml").read_text()
    image = re.search(rf"(?m)^  {re.escape(service)}:\n    image: (\S+)$", compose)[1]
    if not re.fullmatch(re.escape(repository) + r"(?::[\w.\-]+)?@sha256:[0-9a-f]{64}", image):
        raise RuntimeError(f"Expected a digest-pinned {service} fixture image")
    return image


def private_file(path, data):
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as out:
        out.write(data if isinstance(data, bytes) else data.encode())


def openssl(root, *args):
    run("openssl", *args, cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def authorities(root):
    for stem in ("ca", "unrelated-ca"):
        openssl(root, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-sha256", "-days", "2",
                "-subj", f"/CN=DataStratum SSH proof {stem}",
                "-addext", "basicConstraints=critical,CA:TRUE",
                "-addext", "keyUsage=critical,keyCertSign,cRLSign",
                "-keyout", f"{stem}.key", "-out", f"{stem}.crt")


def server_certificate(root, service, directory):
    # The certificate names the logical database host only. The misnamed alias
    # reaches the same server and must be rejected.
    openssl(root, "req", "-new", "-newkey", "rsa:2048", "-nodes", "-subj", f"/CN={service}",
            "-keyout", str(directory / "server.key"), "-out", str(directory / "server.csr"))
    (directory / "extensions").write_text(
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
        f"extendedKeyUsage=serverAuth\nsubjectAltName=DNS:{service},DNS:localhost,IP:127.0.0.1\n")
    openssl(root, "x509", "-req", "-in", str(directory / "server.csr"), "-CA", "ca.crt",
            "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-sha256",
            "-extfile", str(directory / "extensions"), "-out", str(directory / "server.crt"))
    shutil.copyfile(root / "ca.crt", directory / "ca.crt")
    (directory / "server.pem").write_bytes(
        (directory / "server.crt").read_bytes() + (directory / "server.key").read_bytes())
    for name in ("server.key", "server.pem"):
        os.chmod(directory / name, 0o600)


@contextmanager
def network(name, internal):
    run("docker", "network", "create", "--label", LABEL, *(["--internal"] if internal else []), name,
        stdout=subprocess.DEVNULL)
    try:
        yield name
    finally:
        run("docker", "network", "rm", name, stdout=subprocess.DEVNULL, check=False)


@contextmanager
def container(*args):
    instance = output("docker", "run", "-d", "--rm", "--label", LABEL, *args)
    try:
        yield instance
    finally:
        run("docker", "rm", "-f", "-v", instance, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL, check=False)


def address_on(instance, net):
    return output("docker", "inspect", "-f",
                  "{{(index .NetworkSettings.Networks \"" + net + "\").IPAddress}}", instance)


class Bastion:
    def __init__(self, root, edge, private, port):
        self.root, self.edge, self.private, self.port = root, edge, private, port
        self.stack = None
        self.instance = None
        self.ip = None

    def start(self, keys=None):
        # `keys` names a Docker volume that keeps the host identity, so the
        # original bastion can return after a replacement. None means fresh keys.
        image = compose_image("bastion", "lscr.io/linuxserver/openssh-server")
        identity = ["--mount", f"type=volume,src={keys},dst=/config"] if keys else []
        self.stack = ExitStack()
        try:
            self.instance = self.stack.enter_context(container(
                "--network", self.edge, "-p", f"127.0.0.1:{self.port or ''}:2222",
                "-e", "USER_NAME=dsfixture", "-e", "PASSWORD_ACCESS=false", "-e", "SUDO_ACCESS=false",
                "-e", "PUBLIC_KEY_FILE=/run/secrets/client_pub",
                "--mount", f"type=bind,src={self.root / 'ssh_client.pub'},dst=/run/secrets/client_pub,readonly",
                "--mount", f"type=bind,src={self.root / 'forwarding.conf'},"
                           "dst=/config/sshd/sshd_config.d/10-fixture.conf,readonly", *identity, image))
            run("docker", "network", "connect", self.private, self.instance, stdout=subprocess.DEVNULL)
            address = output("docker", "port", self.instance, "2222/tcp").splitlines()[0]
            host, number = address.rsplit(":", 1)
            if host != "127.0.0.1":
                raise RuntimeError("Expected a loopback-only bastion port")
            self.port = int(number)
            self.ip = address_on(self.instance, self.private)
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                probe = run("docker", "exec", self.instance, "sh", "-ec",
                            "nc -z 127.0.0.1 2222 && cat /config/ssh_host_keys/ssh_host_ed25519_key.pub",
                            capture_output=True, text=True, check=False)
                parts = probe.stdout.split()
                if probe.returncode == 0 and len(parts) >= 2 and parts[0] == "ssh-ed25519":
                    self.key = " ".join(parts[:2])
                    return self
                time.sleep(0.3)
            raise RuntimeError("The proof bastion did not start")
        except BaseException:
            self.stop()
            raise

    def stop(self):
        if self.stack:
            self.stack.close()
            self.stack = None


@contextmanager
def isolated_agent(root):
    # A distinct socket and foreground agent keep the user's SSH agent untouched.
    address = str(root / "agent.sock")
    agent = subprocess.Popen(["ssh-agent", "-D", "-a", address], stdin=subprocess.DEVNULL,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    env = dict(os.environ, SSH_AUTH_SOCK=address)
    try:
        deadline = time.monotonic() + 5
        while not Path(address).exists():
            if agent.poll() is not None or time.monotonic() >= deadline:
                raise RuntimeError("Isolated SSH agent did not start")
            time.sleep(0.05)
        run("ssh-add", str(root / "ssh_client"), env=env, stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL)
        yield env
    finally:
        agent.terminate()
        agent.wait(timeout=5)


class Database:
    """One verified-TLS server reachable only on the private network."""

    def __init__(self, engine, instance, directory):
        self.engine, self.instance, self.directory = engine, instance, directory
        self.version = ""

    def shell(self, program, *args, stdin=""):
        return run("docker", "exec", "-i", self.instance, "sh", "-ec", program, "proof", *args,
                   input=stdin, capture_output=True, text=True, timeout=20, check=False)

    # MySQL and MariaDB: the observer uses the container-local socket as root.
    def sql(self, statement):
        client = "mariadb" if self.engine == "mariadb" else "mysql"
        disable = "--skip-ssl" if self.engine == "mariadb" else "--ssl-mode=DISABLED"
        result = self.shell('IFS= read -r MYSQL_PWD </run/ds-proof/owner; export MYSQL_PWD; exec "$@"',
                            client, "--no-defaults", "--protocol=socket", disable, "--user=root",
                            "--batch", "--raw", "--skip-column-names", stdin=statement + ";\n")
        if result.returncode:
            raise RuntimeError("The disposable database rejected an observer statement")
        return result.stdout.splitlines()

    def mongo(self, code):
        config = json.dumps(dict(owner=(self.directory / "owner").read_text().strip(),
                                 reader=(self.directory / "reader").read_text(),
                                 user=READER, database=DATABASE))
        result = self.shell("exec mongosh --quiet --norc --host 127.0.0.1 --tls "
                            "--tlsCAFile /run/ds-proof/ca.crt --file /dev/stdin",
                            stdin="const config = " + config + ";\n" + code)
        if result.returncode:
            raise RuntimeError("The disposable MongoDB server rejected an observer script")
        return result.stdout.strip()

    def key(self, *command):
        cli = "valkey-cli" if self.engine == "valkey" else "redis-cli"
        result = self.shell('REDISCLI_AUTH="$(cat /run/ds-proof/admin)"; export REDISCLI_AUTH; exec "$@"',
                            cli, "--no-auth-warning", "--tls", "--cacert", "/run/ds-proof/ca.crt",
                            "-h", "127.0.0.1", "-p", "6379", "--user", "ds_admin", *command)
        if result.returncode:
            raise RuntimeError("The disposable key server rejected an observer command")
        return result.stdout

    def clients(self):
        """Remote addresses of the sessions the profile opened."""
        if self.engine in ("mysql", "mariadb"):
            rows = self.sql("SELECT HOST FROM information_schema.PROCESSLIST "
                            f"WHERE USER='{READER}'")
            return [row.rsplit(":", 1)[0] for row in rows]
        if self.engine == "mongodb":
            # Driver monitoring sockets do not authenticate, so count every
            # socket except the observer's own loopback session.
            listed = json.loads(self.mongo("""
const admin = db.getSiblingDB("admin");
require("assert").strictEqual(admin.auth("ds_admin", config.owner).ok, 1);
const ops = admin.aggregate([{$currentOp: {allUsers: true, idleConnections: true}}]).toArray();
print(JSON.stringify(ops.filter(o => o.client).map(o => o.client)));
"""))
            hosts = [client.rsplit(":", 1)[0] for client in listed]
            return [host for host in hosts if host not in ("127.0.0.1", "[::1]", "::1")]
        listed = self.key("CLIENT", "LIST")
        return [re.search(r"\baddr=(\S+)", line)[1].rsplit(":", 1)[0]
                for line in listed.splitlines() if f" user={READER} " in f" {line} "]


def start_database(engine, root, private):
    spec = ENGINES[engine]
    service = spec["service"]
    directory = root / f"{engine}-server"
    directory.mkdir(mode=0o700)
    server_certificate(root, service, directory)
    password = secrets.token_urlsafe(24)
    # The observer reads this with `read`, which needs the final newline.
    private_file(directory / "owner", secrets.token_urlsafe(32) + "\n")
    private_file(directory / "reader", password)
    common = ["--network", private, "--network-alias", service, "--network-alias", f"{service}-misnamed",
              "--mount", f"type=bind,src={directory},dst=/proof,readonly", "--entrypoint", "sh"]
    image = compose_image(service, spec["image"])
    if engine in ("mysql", "mariadb"):
        program = """
install -d -m 0700 -o mysql -g mysql /run/ds-proof
for f in ca.crt server.crt server.key owner; do install -m 0600 -o mysql -g mysql "/proof/$f" "/run/ds-proof/$f"; done
exec docker-entrypoint.sh "$@" --innodb-buffer-pool-size=64M
"""
        prefix = "MYSQL" if engine == "mysql" else "MARIADB"
        args = [*common, "-e", f"{prefix}_ROOT_PASSWORD_FILE=/run/ds-proof/owner", image, "-ec", program,
                "proof", "mysqld" if engine == "mysql" else "mariadbd",
                "--ssl-ca=/run/ds-proof/ca.crt", "--ssl-cert=/run/ds-proof/server.crt",
                "--ssl-key=/run/ds-proof/server.key", "--require-secure-transport=ON",
                "--skip-name-resolve"]
    elif engine == "mongodb":
        program = """
install -d -o mongodb -g mongodb -m 0700 /run/ds-proof
install -o mongodb -g mongodb -m 0600 /proof/server.pem /run/ds-proof/server.pem
install -o mongodb -g mongodb -m 0644 /proof/ca.crt /run/ds-proof/ca.crt
exec docker-entrypoint.sh mongod --bind_ip_all --auth --tlsMode requireTLS \
    --tlsCertificateKeyFile /run/ds-proof/server.pem --tlsCAFile /run/ds-proof/ca.crt \
    --tlsAllowConnectionsWithoutCertificates
"""
        args = [*common, image, "-ec", program]
    else:
        admin = secrets.token_urlsafe(32)
        private_file(directory / "admin", admin)
        acl = "\n".join([
            "user default off",
            f"user ds_admin on #{hashlib.sha256(admin.encode()).hexdigest()} ~* &* +@all",
            f"user {READER} on #{hashlib.sha256(password.encode()).hexdigest()} "
            "~* -@all +select +info +scan +type +pttl +ping",
        ]) + "\n"
        (directory / "users.acl").write_text(acl)
        program = f"""
install -d -o {engine} -g {engine} -m 0700 /run/ds-proof
for f in server.crt server.key ca.crt users.acl admin; do install -o {engine} -g {engine} -m 0600 /proof/$f /run/ds-proof/$f; done
exec docker-entrypoint.sh {engine}-server --bind 0.0.0.0 --port 0 --tls-port 6379 \\
  --tls-cert-file /run/ds-proof/server.crt --tls-key-file /run/ds-proof/server.key \\
  --tls-ca-cert-file /run/ds-proof/ca.crt --tls-auth-clients no --aclfile /run/ds-proof/users.acl \\
  --save '' --appendonly no
"""
        args = [*common, image, "-ec", program]
    return container(*args), directory, password, image


def prepare(database):
    deadline = time.monotonic() + 120
    engine = database.engine
    while True:
        try:
            if engine in ("mysql", "mariadb"):
                state = database.sql("SELECT @@skip_networking, @@require_secure_transport, VERSION()")
                skip, secure, version = state[0].split("\t")
                if skip == "0":
                    if secure != "1":
                        raise RuntimeError("The proof database does not require TLS")
                    database.version = version
                    break
            elif engine == "mongodb":
                if database.mongo("print(db.runCommand({ping: 1}).ok)") == "1":
                    break
            elif "PONG" in database.key("PING"):
                break
        except RuntimeError as error:
            if "does not require" in str(error):
                raise
        if time.monotonic() > deadline:
            raise RuntimeError(f"The {engine} proof server did not become ready")
        time.sleep(0.5)
    if engine in ("mysql", "mariadb"):
        reader = (database.directory / "reader").read_text()
        database.sql(f"CREATE DATABASE {DATABASE}; "
                     f"CREATE USER '{READER}'@'%' IDENTIFIED BY '{reader}' REQUIRE SSL; "
                     f"GRANT SELECT ON {DATABASE}.* TO '{READER}'@'%'")
    elif engine == "mongodb":
        database.version = database.mongo("""
const admin = db.getSiblingDB("admin");
admin.createUser({user: "ds_admin", pwd: config.owner, roles: ["root"]});
require("assert").strictEqual(admin.auth("ds_admin", config.owner).ok, 1);
admin.createUser({user: config.user, pwd: config.reader, roles: [{role: "read", db: config.database}]});
db.getSiblingDB(config.database).marker.insertOne({_id: 1});
print(db.version());
""")
    else:
        database.version = re.search(rf"(?m)^{engine}_version:([\d.]+)\r?$",
                                     database.key("INFO", "server"))[1]


def test_command():
    # Build before any container starts. Cargo supplies the native library
    # path the desktop test binary needs at run time.
    command = ["cargo", "test", "--locked", "-p", "datastratum-desktop", "--bin", "datastratum-desktop"]
    run(*command, "--no-run", cwd=ROOT, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    return [*command, TEST, "--", "--ignored", "--exact", "--nocapture"]


def wait_for(condition, seconds, message):
    deadline = time.monotonic() + seconds
    while True:
        value = condition()
        if value:
            return value
        if time.monotonic() > deadline:
            raise AssertionError(message)
        time.sleep(0.25)


def prove(engine, root, command, env, edge, private, port):
    spec = ENGINES[engine]
    proof = root / f"{engine}-proof"
    proof.mkdir(mode=0o700)
    starter, directory, password, image = start_database(engine, root, private)
    bastion = Bastion(root, edge, private, port)
    evidence = dict(engine=engine, image=image)
    with starter as instance:
        database = Database(engine, instance, directory)
        prepare(database)
        evidence["version"] = database.version
        original = f"datastratum-ssh-{uuid.uuid4().hex[:12]}-keys"
        run("docker", "volume", "create", "--label", LABEL, original, stdout=subprocess.DEVNULL)
        try:
            bastion.start(original)
            values = dict(engine=engine, host=spec["service"], misnamed=f"{spec['service']}-misnamed",
                          port=spec["port"], database="0" if engine in ("redis", "valkey") else DATABASE,
                          user=READER, password=password, bastion_port=bastion.port,
                          trusted_key=bastion.key)
            for name, value in values.items():
                private_file(proof / name, f"{value}\n")
            shutil.copyfile(root / "ca.crt", proof / "ca.crt")
            shutil.copyfile(root / "unrelated-ca.crt", proof / "unrelated-ca.crt")
            test = subprocess.Popen(command, cwd=ROOT,
                                    env=dict(env, DATASTRATUM_SSH_PROOF=str(proof)))
            pending = ["connected", "closed", "drop", "failed", "replace", "restore"]
            while pending:
                step = pending[0]
                if not (proof / step).exists():
                    if test.poll() is not None:
                        raise RuntimeError(f"The {engine} desktop proof stopped before '{step}'")
                    time.sleep(0.05)
                    continue
                try:
                    observe(step, database, bastion, evidence, proof, original)
                except Exception as error:
                    (proof / f"{step}.fail").write_text(str(error))
                    raise
                (proof / f"{step}.ok").write_text("")
                pending.pop(0)
            # The test now opens a session and exits the process without
            # closing anything, as when the app quits.
            wait_for(lambda: (proof / "quit").exists() or test.poll() is not None, 60,
                     "The quit step did not start")
            if test.wait(timeout=60) or not (proof / "quit").exists():
                raise RuntimeError(f"The {engine} desktop proof failed")
            target = f"-W {spec['service']}:{spec['port']} "
            wait_for(lambda: not database.clients(), 20, "Sessions survived the quit process")
            wait_for(lambda: not orphans(target, bastion.port), 20, "SSH channels survived the quit process")
            evidence["quit"] = "no server session and no SSH process"
        finally:
            bastion.stop()
            run("docker", "volume", "rm", original, stdout=subprocess.DEVNULL, check=False)
    return evidence


def orphans(target, port):
    listed = run("pgrep", "-fl", "HostKeyAlias=datastratum-verified-bastion", capture_output=True,
                 text=True, check=False).stdout
    return [line for line in listed.splitlines() if target in f"{line} " and f"-p {port} " in line]


def observe(step, database, bastion, evidence, proof, original):
    if step == "connected":
        clients = wait_for(database.clients, 10, "The server saw no profile session")
        if database.engine in ("mysql", "mariadb") and len(clients) != 2:
            raise AssertionError(f"Expected the query and editor sessions, saw {len(clients)}")
        if set(clients) != {bastion.ip}:
            raise AssertionError(f"Sessions arrived from {sorted(set(clients))}, not the bastion")
        evidence["connected"] = dict(sessions=len(clients), source=bastion.ip)
    elif step == "closed":
        wait_for(lambda: not database.clients(), 15, "Profile sessions remained after disconnect")
        evidence["closed"] = "no server session"
    elif step == "drop":
        if set(wait_for(database.clients, 10, "The second connection was not seen")) != {bastion.ip}:
            raise AssertionError("The second connection did not arrive from the bastion")
        bastion.stop()
        wait_for(lambda: not database.clients(), 20, "Sessions survived the stopped bastion")
    elif step == "failed":
        time.sleep(2)
        if database.clients():
            raise AssertionError("A session reappeared after the bastion stopped")
        evidence["dropped"] = (proof / "failure").read_text()[:160]
    elif step == "replace":
        trusted = bastion.key
        bastion.start()
        if bastion.key == trusted:
            raise AssertionError("The replacement bastion reused the trusted host key")
        evidence["replaced"] = "ChangedHostKey"
        bastion.trusted = trusted
    elif step == "restore":
        bastion.stop()
        bastion.start(original)
        if bastion.key != bastion.trusted:
            raise AssertionError("The original bastion did not keep its host key")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("engines", nargs="*", help="any of " + ", ".join(ENGINES))
    parser.add_argument("--bastion-port", type=int, default=0)
    args = parser.parse_args()
    engines = args.engines or list(ENGINES)
    if unknown := set(engines) - set(ENGINES):
        parser.error("unknown engine: " + ", ".join(sorted(unknown)))
    tracked = (ROOT / "fixtures/network/forwarding.conf").read_text()
    permit = re.search(r"(?m)^PermitOpen (.+)$", tracked)
    for engine in engines:
        spec = ENGINES[engine]
        if f"{spec['service']}:{spec['port']}" not in permit[1].split():
            raise RuntimeError(f"The tracked bastion does not permit {spec['service']}")
    command = test_command()
    tag = uuid.uuid4().hex[:12]
    results = []
    with tempfile.TemporaryDirectory(prefix="ds-ssh-") as temporary, ExitStack() as stack:
        root = Path(temporary)
        authorities(root)
        extra = " ".join(f"{ENGINES[e]['service']}-misnamed:{ENGINES[e]['port']}" for e in engines)
        (root / "forwarding.conf").write_text(
            tracked.replace(permit[0], f"{permit[0]} {extra}"))
        run("ssh-keygen", "-q", "-t", "ed25519", "-N", "", "-C", "datastratum-ssh-proof",
            "-f", str(root / "ssh_client"))
        edge = stack.enter_context(network(f"datastratum-ssh-{tag}-edge", False))
        private = stack.enter_context(network(f"datastratum-ssh-{tag}-db", True))
        env = stack.enter_context(isolated_agent(root))
        for engine in engines:
            results.append(prove(engine, root, command, env, edge, private, args.bastion_port))
            evidence = results[-1]
            print(f"{engine} {evidence['version']}: {evidence['connected']['sessions']} session(s) "
                  f"from bastion {evidence['connected']['source']}; disconnect left none; "
                  f"dropped tunnel failed the next call; replacement host key blocked; "
                  f"quitting left no session or SSH process.", flush=True)
    print(json.dumps(dict(os=platform.system(), arch=platform.machine(), results=results), indent=2))


if __name__ == "__main__":
    sys.exit(main())
