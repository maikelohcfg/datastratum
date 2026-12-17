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
from postgres_snapshot_acceptance import sql


SIBLING_DATABASE = "ds_mcp_reporting"


def seed_sibling(db):
    sql(db, f"""
        CREATE DATABASE {SIBLING_DATABASE};
        REVOKE CONNECT ON DATABASE {SIBLING_DATABASE} FROM PUBLIC;
        GRANT CONNECT ON DATABASE {SIBLING_DATABASE} TO ds_shell_reader;
    """)
    sql(db, """
        CREATE TABLE public.fixture_reports (
            report_id bigint PRIMARY KEY, region_label text NOT NULL, private_note text
        );
        INSERT INTO public.fixture_reports VALUES (71, 'north', 'synthetic-row-marker');
        GRANT USAGE ON SCHEMA public TO ds_shell_reader, ds_ai_meta;
        GRANT SELECT (report_id, region_label) ON public.fixture_reports TO ds_shell_reader;
        GRANT REFERENCES (report_id, region_label) ON public.fixture_reports TO ds_ai_meta;
    """, SIBLING_DATABASE)


def sibling_hash(db):
    return sql(db, """
        SELECT md5(jsonb_agg(to_jsonb(report) ORDER BY report_id)::text)
        FROM public.fixture_reports report;
    """, SIBLING_DATABASE)


# Optional initialized-config acceptance uses these settings on its private
# fixture file. The approval policy also serves as an unrelated TOML sentinel.
INITIALIZED_CODEX_SETTINGS = (
    'approval_policy="never"\nmodel="fixture"\nmodel_provider="fixture"\n'
    '[model_providers.fixture]\nname="Local fixture"\n'
    'base_url="http://127.0.0.1:1/v1"\nwire_api="responses"\n'
    '[features]\nplugins=false\n[analytics]\nenabled=false\n'
)


class Codex:
    def __init__(self, root, config, *, use_initialized_config=False):
        (service,) = config["mcpServers"].values()
        config_home = root / "client"
        if use_initialized_config:
            import tomllib

            config_file = config_home / "config.toml"
            if (
                root.parent != Path("/private/tmp")
                or not root.name.startswith("ds-mcp-ui-")
                or config_file.resolve(strict=True) != config_file
                or not config_file.is_file()
            ):
                raise ValueError("Use an initialized configuration in the dedicated temporary macOS fixture.")
            expected = tomllib.loads(INITIALIZED_CODEX_SETTINGS)
            expected["mcp_servers"] = {"datastratum": service}
            with config_file.open("rb") as handle:
                actual = tomllib.load(handle)
            if actual != expected:
                raise ValueError("The isolated configuration must contain only the loopback fixture and the installed entry.")
            assert actual["mcp_servers"]["datastratum"] == service
        else:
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
                + recorded_env()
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
        assert {"get_session_context", "describe_object", "list_objects", "open_table",
                "get_approval_status"} <= self.tools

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


def recorded_env():
    """Codex passes this server env to each companion: its code helper records
    a marker named by its process id instead of opening a window."""
    folder = os.environ.get("DS_MCP_RECORDED_WINDOWS")
    if not folder:
        return ""
    return "env={ DATASTRATUM_MCP_TEST_WINDOW_DIR = " + json.dumps(folder) + " }\n"


def recorded_window(root_pid):
    """Wait for this Codex's own helper to record that it would show a window."""
    folder = Path(os.environ["DS_MCP_RECORDED_WINDOWS"])
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        for pid in processes(root_pid)[1]:
            if (folder / str(pid)).exists():
                return {"recorded": True, "code": None}
        time.sleep(0.12)
    raise TimeoutError("No helper below this Codex recorded a code window")


def processes(root_pid):
    """Bridge and pairing-window processes below the test's own Codex process."""
    rows = subprocess.check_output(["ps", "-axo", "pid=,ppid=,stat=,args="], text=True)
    table = []
    for line in rows.splitlines():
        pid, parent, stat, args = line.strip().split(maxsplit=3)
        table.append((int(pid), int(parent), stat, args))
    members = {root_pid}
    for _ in range(12):
        members.update(pid for pid, parent, _, _ in table if parent in members)
    bridges, helpers = [], []
    for pid, _, stat, args in table:
        if pid not in members or stat.startswith("Z") or "datastratum-mcp" not in args:
            continue
        (helpers if "--pairing-window" in args else bridges).append(pid)
    return bridges, helpers


def pairing_window(root_pid, helper):
    """Read the code from the bridge's own window, and whether it took focus."""
    # Scope AX to children of the test's own Codex process and the installed bridge executable.
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        for pid in processes(root_pid)[1]:
            read = subprocess.run([str(helper), str(pid)], stdout=subprocess.PIPE, text=True)
            lines = read.stdout.split()
            if read.returncode == 0 and len(lines) == 2 and len(lines[0]) == 6:
                return lines[0], lines[1] == "active"
        time.sleep(0.12)
    raise TimeoutError("The fixture bridge's native code window was unavailable")


def shown_window(root_pid, reader):
    """Wait for an on-screen code window; read its code when Accessibility allows."""
    deadline = time.monotonic() + 30
    while time.monotonic() < deadline:
        for pid in processes(root_pid)[1]:
            probe = subprocess.run([str(reader), "--window", str(pid)], stdout=subprocess.PIPE, text=True)
            if probe.stdout.split()[:1] != ["visible"]:
                continue
            active = probe.stdout.split()[1] == "active"
            read = subprocess.run([str(reader), str(pid)], stdout=subprocess.PIPE, text=True)
            lines = read.stdout.split()
            code = lines[0] if read.returncode == 0 and lines and len(lines[0]) == 6 else None
            return {"code": code, "visible": True, "active": active}
        time.sleep(0.12)
    raise TimeoutError("The fixture bridge's native code window was not shown")


def pairing_code(root_pid, helper):
    return pairing_window(root_pid, helper)[0]


def shown_code(root_pid, helper):
    """The shown code, or None when this session cannot read window text."""
    window = shown_window(root_pid, helper)
    if window["active"]:
        raise RuntimeError("The pairing window took focus")
    return window["code"]


def pairing_agent():
    """Drive three Codex conversations for the on-demand pairing acceptance.

    Each reply is one JSON line on stdout, read privately by the host test.
    """
    root = Path(os.environ["DS_MCP_ACCEPTANCE_ROOT"])
    config = json.loads(sys.stdin.readline())
    client = Codex(root, config)
    reply = lambda value: print(json.dumps(value), flush=True)
    try:
        client.start(root)
        threads = [client.thread]
        for _ in range(int(os.environ.get("DS_MCP_CONVERSATIONS", "3")) - 1):
            started = client.request("thread/start", {
                "cwd": str(root), "ephemeral": True, "approvalPolicy": "never", "sandbox": "read-only",
            })
            threads.append(started["thread"]["id"])
            client.request("mcpServerStatus/list", {"threadId": threads[-1], "serverName": "datastratum"})
        reply({"ready": True})
        for line in sys.stdin:
            message = json.loads(line)
            op = message.get("op")
            if op == "code" and os.environ.get("DS_MCP_RECORDED_WINDOWS"):
                reply(recorded_window(client.proc.pid))
            elif op == "code":
                reply(shown_window(client.proc.pid, root / "read-local-code"))
            elif op == "closed":
                # Every outcome closes the window at once; allow process teardown.
                deadline = time.monotonic() + 1.5
                while processes(client.proc.pid)[1] and time.monotonic() < deadline:
                    time.sleep(0.05)
                reply({"helpers": len(processes(client.proc.pid)[1])})
            elif op == "quit":
                pid = client.proc.pid
                client.close()
                deadline = time.monotonic() + 5
                while processes(pid)[0] and time.monotonic() < deadline:
                    time.sleep(0.05)
                reply({"bridges": len(processes(pid)[0])})
            elif message.get("thread", 0) >= len(threads):
                time.sleep(0.5)
                bridges, helpers = processes(client.proc.pid)
                reply({"bridges": len(bridges), "helpers": len(helpers)})
            else:
                start = time.monotonic()
                result = client.request("mcpServer/tool/call", {
                    "server": "datastratum", "threadId": threads[message["thread"]],
                    "tool": message["tool"], "arguments": {},
                })
                reply({"result": result, "seconds": time.monotonic() - start})
    finally:
        client.close()


def client_agent():
    root = Path(os.environ["DS_MCP_ACCEPTANCE_ROOT"])
    config = json.loads(sys.stdin.readline())
    client = Codex(root, config)
    try:
        client.start(root)
        # Starting a conversation asks nothing. Ask deliberately; the host test
        # then chooses Review request and asks for the code in the bridge window.
        access = client.tool("request_access", {})
        print(json.dumps(access), flush=True)
        for line in sys.stdin:
            args = json.loads(line)
            if args.get("op") == "code":
                result = shown_window(client.proc.pid, root / "read-local-code")
            elif "tool" in args:
                result = client.tool(args["tool"], args["arguments"])
            else:
                result = client.call(args["object"], args["columns"])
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


def run_host(root, db, password, test, test_binary=None):
    env = dict(
        os.environ,
        DS_MCP_ACCEPTANCE_ROOT=str(root),
        DS_TLS_FIXTURE_CA=str(root / "ca.crt"),
        DS_TLS_FIXTURE_PORT=str(tls.published_port(db, 5432)),
        DS_PROFILE_READER_PASSWORD=password,
    )
    if test_binary:
        binary = str(test_binary.resolve(strict=True))
        if f"{test}: test" not in tls.output(binary, "--list", "--ignored").splitlines():
            raise ValueError(f"The desktop test binary does not contain {test}")
        command = [binary, test]
    else:
        command = ["cargo", "test", "--offline", "--locked", "-p",
                   "datastratum-desktop", "--features", "fixtures", test, "--"]
    run = subprocess.run(
        [*command, "--ignored", "--exact"],
        cwd=ROOT,
        env=env,
        capture_output=False,
        check=True,
    )
    assert run.returncode == 0 and (root / "passed").exists()


def exercise(test_binary=None):
    with tempfile.TemporaryDirectory(prefix="ds-mcp-", dir="/private/tmp") as temp:
        root = Path(temp)
        prepare_client(root)
        with database_fixture(root, False) as (db, _):
            password = seed_ai(db)
            seed_sibling(db)
            baseline = source_hash(db), sibling_hash(db)
            run_host(root, db, password, "mcp_integration::stock_client_reviewed_grant", test_binary)
            assert (source_hash(db), sibling_hash(db)) == baseline
            print(
                "Codex verified pairing, scoped discovery, desktop decline, a selected two-database set, "
                "one-item discovery pages, sibling catalog access, revocation and legacy column access. "
                "Both PostgreSQL source hashes matched."
            )


def exercise_pairing(test_binary=None, conversations=3, recorded=False):
    """On-demand pairing with stock Codex. Needs the desktop lock and Accessibility,
    unless the code window is replaced by the recorder."""
    with tempfile.TemporaryDirectory(prefix="ds-mcp-", dir="/private/tmp") as temp:
        root = Path(temp)
        prepare_client(root)
        test = "mcp_clients::pairing_acceptance::stock_codex_pairs_on_demand"
        env = dict(os.environ, DS_MCP_ACCEPTANCE_ROOT=str(root), DS_MCP_CONVERSATIONS=str(conversations))
        if recorded:
            (root / "windows").mkdir(mode=0o700)
            env["DS_MCP_RECORDED_WINDOWS"] = str(root / "windows")
        if test_binary:
            command = [str(test_binary.resolve(strict=True)), test]
        else:
            command = ["cargo", "test", "--offline", "--locked", "-p", "datastratum-desktop",
                       "--features", "fixtures", "--bin", "datastratum-desktop", test, "--"]
        subprocess.run([*command, "--ignored", "--exact"], cwd=ROOT, env=env, check=True)
        assert (root / "passed").exists()
        if recorded:
            print(f"Codex started {conversations} conversations without any request or helper, created one "
                  "request on demand with no duplicate on retries, started the code helper only after "
                  "review, paired, grouped two requests, kept a dismissed one, rejected one and ended "
                  "every helper at once. The code window was replaced by the recorder: nothing was drawn.")
        else:
            print(f"Codex started {conversations} conversations without any request or window, created one "
                  "request on demand, showed the code only after review without taking focus, paired, "
                  "grouped two requests, kept a dismissed one, rejected one and closed every window at once.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client-agent", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--pairing-agent", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--pairing", action="store_true",
                        help="Exercise on-demand pairing with stock Codex and the real desktop registry")
    parser.add_argument("--test-binary", type=Path,
                        help="Reuse the native desktop test executable built with --features fixtures")
    parser.add_argument("--conversations", type=int, default=3,
                        help="Conversations Codex starts for --pairing (at least 3)")
    parser.add_argument("--recorded-window", action="store_true",
                        help="With --pairing, replace the code window by a recorded marker (no display)")
    args = parser.parse_args()
    if args.conversations < 3:
        parser.error("--conversations needs at least 3")
    if args.client_agent:
        client_agent()
    elif args.pairing_agent:
        pairing_agent()
    elif args.pairing:
        exercise_pairing(args.test_binary, args.conversations, args.recorded_window)
    else:
        exercise(args.test_binary)
