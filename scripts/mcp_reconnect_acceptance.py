"""Exercise a cooperating Ed25519 client across desktop and companion restarts on macOS."""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import select
import shutil
import sqlite3
import subprocess
import sys
import tempfile

from ai_context_acceptance import seed_ai, source_hash
from mcp_codex_acceptance import pairing_code
from postgres_desktop_fixture import ROOT, database_fixture, tls


class Client:
    def __init__(self, config, root, signed):
        (server,) = config["mcpServers"].values()
        self.proc = subprocess.Popen(
            [server["command"], *server["args"]],
            cwd=root,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env={
                k: os.environ[k] for k in ("PATH", "LANG", "TMPDIR") if k in os.environ
            },
            text=True,
            bufsize=1,
        )
        self.serial = 0
        try:
            key = root / "fixture-key.pem"
            caps = {}
            if signed:
                # The raw Ed25519 key is the BIT STRING in this fixed RFC 8410 SPKI.
                der = subprocess.check_output(
                    ["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"]
                )
                assert len(der) == 44 and der[:-32].hex() == "302a300506032b6570032100"
                caps = {
                    "experimental": {
                        "io.datastratum/pairing": {"publicKey": der[-32:].hex()}
                    }
                }
            reply = self.call(
                "initialize",
                {
                    "protocolVersion": "2025-11-25",
                    "clientInfo": {"name": "Reconnect fixture", "version": "1"},
                    "capabilities": caps,
                },
            )
            self.send({"method": "notifications/initialized"})
            if signed:
                challenge = reply["capabilities"]["experimental"][
                    "io.datastratum/pairing"
                ]["challenge"]
                with tempfile.NamedTemporaryFile(dir=root) as f:
                    f.write(challenge.encode("utf-8"))
                    f.flush()
                    signature = subprocess.check_output(
                        [
                            "openssl",
                            "pkeyutl",
                            "-sign",
                            "-rawin",
                            "-inkey",
                            key,
                            "-in",
                            f.name,
                        ]
                    )
                self.call("io.datastratum/prove", {"signature": signature.hex()})
        except BaseException:
            self.close()
            raise

    def send(self, data):
        self.proc.stdin.write(json.dumps(dict(jsonrpc="2.0", **data)) + "\n")
        self.proc.stdin.flush()

    def call(self, method, params):
        self.serial += 1
        self.send({"method": method, "params": params, "id": self.serial})
        if not select.select([self.proc.stdout], [], [], 25)[0]:
            raise TimeoutError(method)
        reply = json.loads(self.proc.stdout.readline())
        if reply.get("id") != self.serial or "error" in reply:
            raise RuntimeError("Unexpected MCP response to " + method)
        return reply["result"]

    def close(self):
        self.proc.stdin.close()
        try:
            self.proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait(timeout=2)


def client_agent():
    root = Path(os.environ["DS_MCP_ACCEPTANCE_ROOT"])
    config = json.loads(sys.stdin.readline())
    client = None
    try:
        for line in sys.stdin:
            request = json.loads(line)
            op = request["op"]
            if op == "open":
                if client:
                    client.close()
                client = Client(config, root, request["signed"])
                result = True
            elif op == "code":
                result = pairing_code(client.proc.pid, root / "read-local-code")
            elif op == "describe":
                result = client.call(
                    "tools/call",
                    {
                        "name": "describe_object",
                        "arguments": {
                            "object": "public.orders",
                            "columns": request["columns"],
                        },
                    },
                )
            else:
                raise ValueError("Unknown fixture request")
            print(json.dumps(result), flush=True)
    finally:
        if client:
            client.close()


def expire_snapshot(snapshot):
    # Advance the age of the single synthetic saved grant by exactly its original
    # lifetime while this copy of the desktop is closed. Leave the real fixture's
    # clock, primary store, target identity and original grant duration intact.
    with sqlite3.connect(snapshot / "external-mcp" / "grants.sqlite") as db:
        (registration,) = db.execute("SELECT grant_json FROM registrations").fetchall()
        grant = json.loads(registration[0])
        deadline = grant["deadline"]
        for clock in ("wall", "ticks"):
            delta = deadline["end"][clock] - deadline["issued"][clock] + 1
            assert delta == 900001
            deadline["end"][clock] -= delta
            deadline["issued"][clock] -= delta
            assert deadline["issued"][clock] > 0
        grant["view"]["expiresAt"] = datetime.fromtimestamp(
            deadline["end"]["wall"] / 1000, timezone.utc
        ).isoformat(timespec="milliseconds")
        db.execute("UPDATE registrations SET grant_json=?", (json.dumps(grant),))


def exercise():
    with tempfile.TemporaryDirectory(
        prefix="ds-mcp-resume-", dir="/private/tmp"
    ) as temp:
        root = Path(temp)
        subprocess.run(
            [
                "xcrun",
                "clang",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fobjc-arc",
                "-framework",
                "Cocoa",
                "-framework",
                "ApplicationServices",
                ROOT / "scripts/macos-mcp-pairing-code.m",
                "-o",
                root / "read-local-code",
            ],
            check=True,
        )
        key = root / "fixture-key.pem"
        with key.open("xb") as output:
            os.fchmod(output.fileno(), 0o600)
            subprocess.run(
                ["openssl", "genpkey", "-algorithm", "ED25519"],
                stdout=output,
                check=True,
            )
        subprocess.run(
            [
                "cargo",
                "build",
                "--offline",
                "--locked",
                "-p",
                "datastratum-mcp-bridge",
                "--bin",
                "datastratum-mcp",
            ],
            cwd=ROOT,
            check=True,
        )
        with database_fixture(root, False) as (db, _):
            password = seed_ai(db)
            baseline = source_hash(db)
            env = dict(
                os.environ,
                DS_MCP_ACCEPTANCE_ROOT=str(root),
                DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
                DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
                DS_PROFILE_READER_PASSWORD=password,
            )
            state = root / "state"
            state.mkdir(mode=0o700)
            for phase in ("grant", "resume", "revoked", "expired"):
                # Each test invocation owns a fresh application process and listener.
                subprocess.run(
                    [
                        "cargo",
                        "test",
                        "--offline",
                        "--locked",
                        "-p",
                        "datastratum-desktop",
                        "--features",
                        "fixtures",
                        "mcp_reconnect_integration::cooperating_client",
                        "--",
                        "--ignored",
                        "--exact",
                    ],
                    cwd=ROOT,
                    env=dict(env, DS_MCP_PHASE=phase),
                    check=True,
                )
                assert (root / (phase + ".passed")).is_file(), (
                    "Missing desktop phase receipt"
                )
                if phase == "grant":
                    snapshot = root / "expired-state"
                    shutil.copytree(state, snapshot)
                    expire_snapshot(snapshot)
            assert source_hash(db) == baseline
            print(
                "MCP signed reconnect passed across desktop and companion restarts; scope, deadline, revocation and injected expiry verified."
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-agent", action="store_true", help=argparse.SUPPRESS)
    if parser.parse_args().client_agent:
        client_agent()
    else:
        exercise()
