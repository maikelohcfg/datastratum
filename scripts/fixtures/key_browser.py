"""Loopback-only TLS Redis/Valkey with per-command ACLs and exact binary fixture data."""

from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import ssl
import subprocess
import time
from uuid import uuid4

from .mongo_browse import REPO

BINARY_KEY = b"ds:fixture:bin:\0\xff"
BINARY_VALUE = bytes.fromhex("00ff410d0a80007f")
COMMANDS = {"scan", "type", "pttl", "getrange", "info"}
ROLES = {
    "reader": None,
    "noinfo": "info",
    "denyscan": "scan",
    "denytype": "type",
    "denyttl": "pttl",
    "denyvalue": "getrange",
}


class ReplyError(Exception):
    pass


def native_test(target="fixture"):
    result = subprocess.run(
        ["cargo", "test", "--locked", "--offline", "-p", "datastratum-keyvalue",
         "--test", target, "--no-run", "--message-format=json"],
        cwd=REPO,
        check=True,
        stdout=subprocess.PIPE,
    )
    binaries = [
        artifact["executable"]
        for line in result.stdout.splitlines()
        if (artifact := json.loads(line)).get("executable")
        and artifact["target"]["name"] == target
    ]
    if len(binaries) != 1:
        raise RuntimeError("The native key fixture test binary could not be identified")
    return binaries[0]


def command(sock, reader, *args):
    args = [v if isinstance(v, bytes) else str(v).encode() for v in args]
    sock.sendall(
        b"*%d\r\n" % len(args)
        + b"".join(b"$%d\r\n" % len(arg) + arg + b"\r\n" for arg in args)
    )

    def read_reply():
        line = reader.readline(8192)
        if not line.endswith(b"\r\n"):
            raise ValueError("Incomplete fixture RESP header")
        kind, data = line[:1], line[1:-2]
        if kind == b"+":
            return data
        if kind == b"-":
            raise ReplyError(
                data.partition(b" ")[0].decode("ascii", errors="replace")[:32]
            )
        if kind == b":":
            return int(data)
        n = int(data)
        if n == -1 and kind in (b"$", b"*"):
            return None
        if n < 0 or n > 4_194_304:
            raise ValueError("Unexpected fixture RESP length")
        if kind == b"*":
            return [read_reply() for _ in range(n)]
        if kind == b"$":
            body = reader.read(n)
            if len(body) != n or reader.read(2) != b"\r\n":
                raise ValueError("Incomplete fixture bulk")
            return body
        raise ValueError("Unknown fixture RESP header")

    return read_reply()


class Fixture:
    def __init__(self, root, engine, container, port, admin):
        self.root, self.engine, self.container, self.port = (
            root,
            engine,
            container,
            port,
        )
        self._admin = admin
        self.version = None
        self.context = ssl.create_default_context(cafile=str(root / "ca.crt"))

    def env(self, user="reader"):
        if user not in ROLES:
            raise ValueError("Unknown fixture role")
        return dict(
            DS_KEY_HOST="127.0.0.1",
            DS_KEY_PORT=str(self.port),
            DS_KEY_USERNAME="ds_" + user,
            DS_KEY_PASSWORD_FILE=str(self.root / user),
            DS_KEY_CA_FILE=str(self.root / "ca.crt"),
        )

    @contextmanager
    def admin_session(self):
        with socket.create_connection(("127.0.0.1", self.port), timeout=5) as tcp:
            with (
                self.context.wrap_socket(tcp, server_hostname="127.0.0.1") as sock,
                sock.makefile("rb") as reader,
            ):

                def call(*args):
                    return command(sock, reader, *args)

                if call("AUTH", "ds_admin", self._admin) != b"OK":
                    raise RuntimeError("Fixture admin auth failed")
                yield call

    def admin(self, *args):
        with self.admin_session() as call:
            return call(*args)


@contextmanager
def start(root: Path, engine: str, *, image=None):
    if engine not in ("redis", "valkey"):
        raise ValueError("Choose redis or valkey")
    root = root.resolve()

    def openssl(*args):
        subprocess.run(
            ["openssl", *args], cwd=root, check=True, capture_output=True, timeout=20
        )

    for authority in ("ca", "unrelated"):
        openssl(
            "req",
            "-x509",
            "-newkey",
            "rsa:2048",
            "-nodes",
            "-days",
            "2",
            "-sha256",
            "-subj",
            f"/CN=DataStratum key fixture {authority}",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-addext",
            "subjectKeyIdentifier=hash",
            "-keyout",
            authority + ".key",
            "-out",
            authority + ".crt",
        )
    openssl(
        "req",
        "-new",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=DataStratum key fixture",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
    )
    (root / "extensions").write_text(
        "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\n"
        "extendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n"
        "subjectKeyIdentifier=hash\nauthorityKeyIdentifier=keyid:always\n"
    )
    openssl(
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.crt",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-days",
        "2",
        "-sha256",
        "-extfile",
        "extensions",
        "-out",
        "server.crt",
    )
    openssl("verify", "-x509_strict", "-CAfile", "ca.crt", "server.crt")
    server = root / "server"
    server.mkdir(mode=0o700)
    for name in ["server.crt", "server.key", "ca.crt"]:
        shutil.copyfile(root / name, server / name)
    os.chmod(server / "server.key", 0o600)
    admin = secrets.token_bytes(32)
    lines = [
        "user default off",
        "user ds_admin on #" + hashlib.sha256(admin).hexdigest() + " ~* &* +@all",
    ]
    for user, removed in ROLES.items():
        # Leading/trailing spaces are valid password bytes. The final single LF is the file separator.
        password = (" " + secrets.token_urlsafe(28) + " ").encode()
        with os.fdopen(
            os.open(root / user, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb"
        ) as out:
            out.write(password + b"\n")
        grants = sorted(COMMANDS - ({removed} if removed else set()))
        lines.append(
            "user ds_"
            + user
            + " on #"
            + hashlib.sha256(password).hexdigest()
            + " ~* -@all "
            + " ".join("+" + g for g in grants)
        )
    (server / "users.acl").write_text("\n".join(lines) + "\n")
    image = (
        image
        or re.search(
            rf"(?m)^  {engine}:\n    image: (\S+)$", (REPO / "compose.yaml").read_text()
        )[1]
    )
    repository = "redis" if engine == "redis" else "valkey/valkey"
    if not re.fullmatch(
        re.escape(repository) + r":[\w.\-]+@sha256:[0-9a-f]{64}", image
    ):
        raise ValueError("Expected a pinned fixture image")
    name = "datastratum-keys-" + uuid4().hex
    setup = f"""
set -eu
install -d -o {engine} -g {engine} -m 0700 /run/ds-keys
for file in server.crt server.key ca.crt users.acl; do
    install -o {engine} -g {engine} -m 0600 /proof/$file /run/ds-keys/$file
done
exec docker-entrypoint.sh {engine}-server --bind 0.0.0.0 --port 0 --tls-port 6379 \\
  --tls-cert-file /run/ds-keys/server.crt --tls-key-file /run/ds-keys/server.key \\
  --tls-ca-cert-file /run/ds-keys/ca.crt --tls-auth-clients no --aclfile /run/ds-keys/users.acl \\
  --save '' --appendonly no
"""
    subprocess.run(
        [
            "docker",
            "run",
            "-d",
            "--rm",
            "--name",
            name,
            "--label",
            "org.datastratum.test=key-browser",
            "-p",
            "127.0.0.1::6379",
            "--mount",
            f"type=bind,src={server},dst=/proof,readonly",
            "--entrypoint",
            "sh",
            image,
            "-ec",
            setup,
        ],
        check=True,
        stdout=subprocess.DEVNULL,
        timeout=60,
    )
    try:
        address = (
            subprocess.check_output(["docker", "port", name, "6379/tcp"], timeout=5)
            .decode()
            .strip()
        )
        if not re.fullmatch(r"127\.0\.0\.1:\d+", address):
            raise RuntimeError("Expected a loopback-only fixture")
        fixture = Fixture(root, engine, name, int(address.split(":")[1]), admin)
        fixture.image = image
        deadline = time.monotonic() + 12
        while time.monotonic() < deadline:
            try:
                if fixture.admin("PING") == b"PONG":
                    break
            except ssl.SSLCertVerificationError as error:
                raise RuntimeError(
                    "The fixture certificate failed strict TLS verification"
                ) from error
            except (ConnectionError, ssl.SSLError, TimeoutError):
                pass
            time.sleep(0.1)
        else:
            raise RuntimeError("The TLS key fixture did not become ready")
        with fixture.admin_session() as call:
            info = call("INFO", "server")
            fixture.version = re.search(
                rf"(?m)^{engine}_version:([\d.]+)\r?$".encode(), info
            )[1].decode()
            call("SET", BINARY_KEY, BINARY_VALUE)
            call("SET", b"", b"empty-key")
            call("SET", "ds:fixture:empty", b"")
            call("SET", "ds:fixture:preview", b"p" * 4100)
            call("SET", "ds:fixture:data:000001", "order:1", "PX", 600_000)
            call("HSET", "ds:fixture:data:000002", "id", "2")
            call("RPUSH", "ds:fixture:data:000003", "placed", "paid")
            call("SADD", "ds:fixture:data:000004", "returning")
            call("ZADD", "ds:fixture:data:000005", 5, "score")
            call("XADD", "ds:fixture:data:000006", "1-0", "event", "placed")
            call("SELECT", 1)
            call("SET", "db-one-only", "hidden")
        yield fixture
    finally:
        subprocess.run(
            ["docker", "rm", "-f", name],
            check=True,
            stdout=subprocess.DEVNULL,
            timeout=15,
        )
