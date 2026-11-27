"""Disposable verified-TLS MySQL/MariaDB with independent server-side session evidence."""

from contextlib import contextmanager
from dataclasses import dataclass
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import subprocess
import time
from uuid import uuid4

from .mongo_browse import certificates, run

USER = "ds_profile_reader"
DATABASE = "datastratum_fixture"
DENIED_DB = "ds_restricted"
MISSING_DB = "ds_absent"
IMAGES = {
    "mysql": "mysql:8.4@sha256:a81d043930e51745522bd5c430961cf8286f0a23f0a9a2a6e0108f7ea71b0902",
    "mariadb": "mariadb:11.4.8@sha256:bc474f00629f0123c10f9e1bca193a45d18af15a274cf0656acda64f1086c3b6",
}


def private_file(path, text):
    with os.fdopen(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "w") as out:
        out.write(text + "\n")


@dataclass
class Fixture:
    root: Path
    engine: str
    container: str
    port: int
    version: str = ""
    comment: str = ""

    def _admin(self, statement):
        # The secret stays in the private container file and out of argv and diagnostics.
        program = 'IFS= read -r MYSQL_PWD </run/ds-tls/owner; export MYSQL_PWD; exec "$@"'
        # This observer uses the container-local Unix socket, including on the
        # explicit TLS-unavailable fixture. The product always uses TCP and TLS.
        local_only = ["--skip-ssl"] if self.engine == "mariadb" else ["--ssl-mode=DISABLED"]
        result = subprocess.run(
            ["docker", "exec", "-i", self.container, "sh", "-ec", program, "fixture-client",
             self.engine, "--no-defaults", "--protocol=socket", *local_only, "--user=root", "--batch",
             "--raw", "--skip-column-names"],
            input=statement + ";\n", text=True, capture_output=True, timeout=8
        )
        if result.returncode:
            raise RuntimeError("Disposable database administration command was rejected")
        return result.stdout.splitlines()

    def sessions(self, user=USER):
        return [int(row) for row in self._admin(
            f"SELECT ID FROM information_schema.PROCESSLIST WHERE BINARY USER=0x{user.encode().hex()} ORDER BY ID")]

    def observations(self, user=USER):
        return [int(row) for row in self._admin(
            "SELECT thread_id FROM mysql.general_log WHERE command_type='Query' "
            f"AND BINARY SUBSTRING_INDEX(user_host,'[',1)=0x{user.encode().hex()} "
            "AND argument='SELECT VERSION(), @@version_comment, DATABASE()' "
            "ORDER BY event_time,thread_id")]

    def reader_login_attempts(self):
        [count] = self._admin(
            "SELECT COUNT(*) FROM mysql.general_log WHERE command_type='Connect' "
            f"AND argument LIKE '%{USER}%'")
        return int(count)

    def kill(self, session):
        if type(session) is not int or session not in self.sessions():
            raise ValueError("Only an active disposable fixture reader session may be ended")
        self._admin(f"KILL CONNECTION {session}")


@contextmanager
def start(root: Path, engine: str, *, image=None, tls=True):
    if engine not in IMAGES:
        raise ValueError("Choose mysql or mariadb")
    image = image or IMAGES[engine]
    if not re.fullmatch(engine + r":[\w.-]+@sha256:[0-9a-f]{64}", image):
        raise ValueError("Use a digest-pinned database fixture image")
    root = root.resolve()
    certificates(root)
    proof = root / "server"
    proof.mkdir(mode=0o700)
    for name in ("ca.crt", "server.crt", "server.key"):
        shutil.copyfile(root / name, proof / name)
    password = secrets.token_hex(32)
    private_file(root / "reader", password)
    private_file(proof / "owner", secrets.token_hex(32))
    if not tls and engine != "mariadb":
        raise ValueError("The TLS-unavailable fixture uses MariaDB")
    program = """
install -d -m 0700 -o mysql -g mysql /run/ds-tls
for f in ca.crt server.crt server.key owner; do
    install -m 0600 -o mysql -g mysql "/proof/$f" "/run/ds-tls/$f"
done
exec docker-entrypoint.sh "$@" --innodb-buffer-pool-size=64M
"""
    server_options = (["--ssl-ca=/run/ds-tls/ca.crt", "--ssl-cert=/run/ds-tls/server.crt",
                       "--ssl-key=/run/ds-tls/server.key", "--require-secure-transport=ON"]
                      if tls else ["--skip-ssl"])
    instance = run(
        "docker", "run", "-d", "--rm", "--name", "datastratum-sql-profile-" + uuid4().hex,
        "--label", "org.datastratum.test=mysql-profile", "-p", "127.0.0.1::3306",
        "--mount", f"type=bind,src={proof},dst=/proof,readonly",
        "-e", ("MYSQL" if engine == "mysql" else "MARIADB") + "_ROOT_PASSWORD_FILE=/run/ds-tls/owner",
        "--entrypoint", "sh", image, "-ec", program, "fixture-start",
        "mysqld" if engine == "mysql" else "mariadbd", *server_options
    ).stdout.decode().strip()
    try:
        port = run("docker", "port", instance, "3306/tcp").stdout.decode().strip()
        if not re.fullmatch(r"127\.0\.0\.1:\d+", port):
            raise RuntimeError("Expected a single loopback-only fixture port")
        fixture = Fixture(root, engine, instance, int(port.split(":")[-1]))
        deadline = time.monotonic() + 95
        while time.monotonic() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", fixture.port), timeout=2) as sock:
                    if not sock.recv(5):
                        raise ConnectionError("No database handshake")
                [version] = fixture._admin("SELECT VERSION(), @@version_comment")
                fixture.version, fixture.comment = version.split("\t")
                break
            except (OSError, RuntimeError, subprocess.TimeoutExpired):
                time.sleep(0.5)
        else:
            raise RuntimeError("TLS database fixture did not become ready")
        # A grant on the absent name permits the server to distinguish 1049 from 1044.
        fixture._admin(f"""
CREATE DATABASE {DATABASE};
CREATE DATABASE {DENIED_DB};
CREATE USER '{USER}'@'%' IDENTIFIED BY '{password}' REQUIRE SSL;
GRANT SELECT ON {DATABASE}.* TO '{USER}'@'%';
GRANT SELECT ON {MISSING_DB}.* TO '{USER}'@'%';
SET GLOBAL log_output='TABLE';
SET GLOBAL general_log=ON""")
        yield fixture
    finally:
        subprocess.run(["docker", "rm", "-f", "-v", instance], capture_output=True, timeout=20)
