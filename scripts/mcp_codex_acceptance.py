"""Call the installed Codex MCP client using an ephemeral chat and a disposable PostgreSQL fixture."""

import argparse
import json
import os
from pathlib import Path
import queue
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time

from ai_context_acceptance import seed_ai, source_hash
from postgres_desktop_fixture import ROOT, database_fixture, tls


class Codex:
    def __init__(self, root, config):
        (service,) = config["mcpServers"].values()
        config_home = root / "client"
        config_home.mkdir(mode=0o700)
        # A dedicated configuration contains just this server and a loopback model URL.
        # No account, model prompt, external endpoint or personal MCP installation is needed.
        (config_home / "config.toml").write_text(
            'model="fixture"\nmodel_provider="fixture"\n[model_providers.fixture]\n'
            'name="Local fixture"\nbase_url="http://127.0.0.1:1/v1"\nwire_api="responses"\n'
            "[features]\nplugins=false\n[analytics]\nenabled=false\n[mcp_servers.datastratum]\ncommand="
            + json.dumps(service["command"])
            + "\nargs="
            + json.dumps(service["args"])
            + "\n"
        )
        env = {k: os.environ[k] for k in ("PATH", "LANG", "TMPDIR") if k in os.environ}
        env.update(
            HOME=str(root), CODEX_HOME=str(config_home), GIT_ALLOW_PROTOCOL="file"
        )
        self.proc = subprocess.Popen(
            [shutil.which("codex"), "app-server", "--stdio"],
            cwd=root,
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            start_new_session=True,
            text=True,
            bufsize=1,
        )
        self.replies = queue.Queue()

        def pump():
            for line in self.proc.stdout:
                self.replies.put(json.loads(line))
            self.replies.put(None)

        threading.Thread(target=pump, daemon=True).start()
        self.serial = 0

    def send(self, data):
        self.proc.stdin.write(json.dumps(data) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.serial += 1
        self.send({"id": self.serial, "method": method, "params": params})
        deadline = time.monotonic() + 75
        while time.monotonic() < deadline:
            m = self.replies.get(timeout=max(0.1, deadline - time.monotonic()))
            if m is None:
                raise RuntimeError("Codex exited during " + method)
            if m.get("id") == self.serial and "method" not in m:
                if "error" in m:
                    raise RuntimeError(
                        method + " failed: " + str(m["error"].get("message", ""))[:300]
                    )
                return m["result"]
        raise TimeoutError(method)

    def start(self, root):
        self.request(
            "initialize",
            {
                "clientInfo": {"name": "datastratum_acceptance", "version": "1"},
                "capabilities": {"experimentalApi": True},
            },
        )
        self.send({"method": "initialized"})
        thread = self.request(
            "thread/start",
            {
                "cwd": str(root),
                "ephemeral": True,
                "approvalPolicy": "never",
                "sandbox": "read-only",
            },
        )
        self.thread = thread["thread"]["id"]
        view = self.request(
            "mcpServerStatus/list",
            {"threadId": self.thread, "serverName": "datastratum"},
        )
        self.tools = {name for server in view["data"] for name in server["tools"]}
        assert "describe_object" in self.tools

    def call(self, object_name, columns):
        return self.tool("describe_object", {"object": object_name, "columns": columns})

    def tool(self, name, arguments):
        if name in ("list_comparison_grants", "compare_schemas", "propose_migration"):
            assert {
                "list_comparison_grants",
                "compare_schemas",
                "propose_migration",
            } <= self.tools
        return self.request(
            "mcpServer/tool/call",
            {
                "server": "datastratum",
                "threadId": self.thread,
                "tool": name,
                "arguments": arguments,
            },
        )

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(timeout=4)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, signal.SIGTERM)
            self.proc.wait(timeout=6)


def pairing_code(root_pid, helper):
    # Scope AX to children of the test's own Codex process and the installed bridge executable.
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,comm="], text=True)
        parents = []
        for line in rows.splitlines():
            pid, parent, command = line.strip().split(maxsplit=2)
            parents.append((int(pid), int(parent), Path(command).name))
        members = {root_pid}
        for _ in range(12):
            members.update(pid for pid, parent, _ in parents if parent in members)
        for pid, _, name in parents:
            if pid in members and name == "datastratum-mcp":
                code = subprocess.run(
                    [str(helper), str(pid)], stdout=subprocess.PIPE, text=True
                )
                if code.returncode == 0 and len(code.stdout.strip()) == 6:
                    return code.stdout.strip()
        time.sleep(0.12)
    raise TimeoutError("The fixture bridge's native code window was unavailable")


def client_agent():
    root = Path(os.environ["DS_MCP_ACCEPTANCE_ROOT"])
    config = json.loads(sys.stdin.readline())
    client = Codex(root, config)
    try:
        client.start(root)
        code = pairing_code(client.proc.pid, root / "read-local-code")
        print(json.dumps({"code": code}), flush=True)
        for line in sys.stdin:
            args = json.loads(line)
            result = (
                client.tool(args["tool"], args["arguments"])
                if "tool" in args
                else client.call(args["object"], args["columns"])
            )
            print(json.dumps(result), flush=True)
    finally:
        client.close()


def prepare_client(root):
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
            str(ROOT / "scripts/macos-mcp-pairing-code.m"),
            "-o",
            str(root / "read-local-code"),
        ],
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


def run_host(root, db, password, test):
    env = dict(
        os.environ,
        DS_MCP_ACCEPTANCE_ROOT=str(root),
        DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
        DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
        DS_PROFILE_READER_PASSWORD=password,
    )
    run = subprocess.run(
        [
            "cargo",
            "test",
            "--offline",
            "--locked",
            "-p",
            "datastratum-desktop",
            "--features",
            "fixtures",
            test,
            "--",
            "--ignored",
            "--exact",
        ],
        cwd=ROOT,
        env=env,
        capture_output=False,
        check=True,
    )
    assert run.returncode == 0 and (root / "passed").exists()


def exercise():
    with tempfile.TemporaryDirectory(prefix="ds-mcp-", dir="/private/tmp") as temp:
        root = Path(temp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = seed_ai(db)
            baseline = source_hash(db)
            run_host(root, db, password, "mcp_integration::stock_client_reviewed_grant")
            assert source_hash(db) == baseline
            print(
                "Codex discovered describe_object and exercised its grant. PostgreSQL source hashes matched."
            )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-agent", action="store_true", help=argparse.SUPPRESS)
    if parser.parse_args().client_agent:
        client_agent()
    else:
        exercise()
