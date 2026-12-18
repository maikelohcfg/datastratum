#!/usr/bin/env python3
"""Sign in the installed Codex CLI once and reconnect it on trust to the real desktop host.

Runs on macOS and Linux without a display, an account or a model call. The desktop test
starts this script again with --agent. It acts as the browser by reading the sign-in page.
"""

import argparse
import json
import os
from pathlib import Path
import queue
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request

ROOT = Path(__file__).resolve().parents[1]
CODEX = shutil.which("codex")
CONFIG = (
    'model="fixture"\nmodel_provider="fixture"\nmcp_oauth_credentials_store="file"\n'
    '[model_providers.fixture]\nname="Local fixture"\nbase_url="http://127.0.0.1:1/v1"\n'
    'wire_api="responses"\n[features]\nplugins=false\n[analytics]\nenabled=false\n'
    "[mcp_servers.datastratum]\n"
)


def environment(home):
    env = {k: os.environ[k] for k in ("PATH", "LANG", "TMPDIR") if k in os.environ}
    return dict(env, HOME=str(home), CODEX_HOME=str(home / "client"), BROWSER="/usr/bin/false")


def prepare_home(home, entry):
    (home / "client").mkdir(mode=0o700, parents=True, exist_ok=True)
    (home / "client/config.toml").write_text(CONFIG + entry)


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def fetch(url):
    try:
        with urllib.request.build_opener(NoRedirect).open(url, timeout=10) as reply:
            return reply.status, reply.read().decode(), None
    except urllib.error.HTTPError as error:
        return error.code, "", error.headers.get("Location")


class Login:
    """`codex mcp login`, from its sign-in page to the stored tokens."""

    def __init__(self, home, port):
        self.port, self.lines = port, []
        self.proc = subprocess.Popen(
            [CODEX, "mcp", "login", "datastratum", "--no-browser"], cwd=home, env=environment(home),
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
        threading.Thread(target=lambda: self.lines.extend(self.proc.stdout), daemon=True).start()
        deadline, url = time.monotonic() + 20, None
        while not url and time.monotonic() < deadline:
            url = re.search(r"http://127\.0\.0\.1:\d+/authorize\?\S+", "".join(self.lines))
            time.sleep(0.05)
        _, page, _ = fetch(url.group(0))
        self.id = re.search(r"login=([0-9a-f]+)", page).group(1)
        self.code = "".join(re.search(r"letter-spacing[^>]*>([^<]+)<", page).group(1).split())

    def finish(self):
        status, _, location = fetch(f"http://127.0.0.1:{self.port}/authorize/status?login={self.id}")
        if status != 302:
            return False
        self.proc.stdin.write(location + "\n")
        self.proc.stdin.flush()
        return self.proc.wait(timeout=20) == 0


class Codex:
    def __init__(self, home):
        self.home, self.serial, self.replies = home, 0, queue.Queue()
        self.proc = subprocess.Popen(
            [CODEX, "app-server", "--stdio"], cwd=home, env=environment(home), stdin=subprocess.PIPE,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, start_new_session=True, text=True, bufsize=1)
        threading.Thread(target=self.pump, daemon=True).start()
        self.request("initialize", {"clientInfo": {"name": "acceptance", "version": "1"},
                                    "capabilities": {"experimentalApi": True}})
        self.send({"method": "initialized"})

    def pump(self):
        for line in self.proc.stdout:
            self.replies.put(json.loads(line))

    def send(self, message):
        self.proc.stdin.write(json.dumps(message) + "\n")
        self.proc.stdin.flush()

    def request(self, method, params):
        self.serial += 1
        self.send({"id": self.serial, "method": method, "params": params})
        while True:
            message = self.replies.get(timeout=75)
            if message.get("id") == self.serial and "method" not in message:
                return message.get("result") or {"failed": message.get("error")}

    def conversation(self):
        started = self.request("thread/start", {"cwd": str(self.home), "ephemeral": True,
                                                "approvalPolicy": "never", "sandbox": "read-only"})
        return started["thread"]["id"]

    def call(self, thread, tool, arguments):
        result = self.request("mcpServer/tool/call", {
            "server": "datastratum", "threadId": thread, "tool": tool, "arguments": arguments})
        text = (result.get("content") or [{}])[0].get("text")
        if text is None:
            return {"refused": True}
        try:
            return json.loads(text)
        except ValueError:
            return {"message": text}

    def close(self):
        try:
            self.proc.stdin.close()
            self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            os.killpg(self.proc.pid, signal.SIGTERM)
            self.proc.wait(timeout=5)


def agent():
    """One JSON request a line on stdin, one JSON reply a line, read only by the desktop test."""
    root = Path(os.environ["DS_MCP_ACCEPTANCE_ROOT"])
    login, codex, threads = None, {}, {}
    try:
        for line in sys.stdin:
            ask = json.loads(line)
            op, reply = ask["op"], {}
            if op == "login":
                prepare_home(root / "trusted", f'url="http://127.0.0.1:{ask["port"]}/mcp"\n')
                login = Login(root / "trusted", ask["port"])
                reply = {"login": login.id, "code": login.code}
            elif op == "finish":
                reply = {"signedIn": login.finish()}
            elif op == "companion":
                prepare_home(root / "paired", f'command={json.dumps(ask["command"])}\n'
                                              f'args={json.dumps(ask["args"])}\n')
            elif op == "start":
                codex[ask["name"]] = Codex(root / ask["home"])
            elif op == "thread":
                threads[ask["thread"]] = (codex[ask["name"]], codex[ask["name"]].conversation())
            elif op == "call":
                client, thread = threads[ask["thread"]]
                reply = client.call(thread, ask["tool"], ask["arguments"])
            elif op == "stop":
                codex.pop(ask["name"]).close()
            print(json.dumps(reply), flush=True)
    finally:
        if login and login.proc.poll() is None:
            login.proc.kill()
        for client in codex.values():
            client.close()


def exercise():
    if not CODEX:
        sys.exit("Install the Codex CLI first.")
    build = ["--offline", "--locked", "-p"]
    subprocess.run(["cargo", "build", *build, "datastratum-mcp-bridge"], cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory(prefix="ds-mcp-", dir="/tmp") as temp:
        root = Path(temp).resolve()
        test = "assistant_trust::host_tests::stock_codex_reconnects_on_trust"
        subprocess.run(
            ["cargo", "test", *build, "datastratum-desktop", "--bin", "datastratum-desktop", test,
             "--", "--ignored", "--exact", "--nocapture"],
            cwd=ROOT, env=dict(os.environ, DS_MCP_ACCEPTANCE_ROOT=str(root)), check=True)
        assert (root / "passed").exists()
    version = subprocess.run([CODEX, "--version"], capture_output=True, text=True).stdout.strip()
    print(f"{version} signed in once and reconnected on trust; the real companion still had to pair.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--agent", action="store_true", help=argparse.SUPPRESS)
    agent() if parser.parse_args().agent else exercise()
