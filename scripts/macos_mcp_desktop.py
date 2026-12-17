"""Exercise stock Codex through the workbench in a packaged macOS application."""

import argparse
from contextlib import ExitStack, closing, contextmanager
from datetime import datetime, timedelta, timezone
import importlib.util
import json
import os
from pathlib import Path
import select
import secrets
import sqlite3
import subprocess
import tempfile
from mac_mongo_acceptance import package_executable
from mcp_codex_acceptance import Codex, INITIALIZED_CODEX_SETTINGS, pairing_code, ROOT


def server_explorer_fixtures():
    spec = importlib.util.spec_from_file_location("server_explorer_fixture", ROOT / "scripts/check-server-explorer.py")
    fixture = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(fixture)
    return fixture


def mariadb_fixture(*, secondary):
    return server_explorer_fixtures().mysql_family("mariadb", secondary=secondary)


@contextmanager
def administrator_fixture(root):
    fixture = server_explorer_fixtures()
    password = secrets.token_hex(32)
    password_file = root / "administrator-password"
    with os.fdopen(os.open(password_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w", encoding="ascii") as handle:
        handle.write(password + "\n")
    env = dict(os.environ, MARIADB_ROOT_PASSWORD=password, MARIADB_ROOT_HOST="%")
    with fixture.server("relational", "mariadb", "mariadb", 3306, "-e", "MARIADB_ROOT_PASSWORD",
                        "-e", "MARIADB_ROOT_HOST", env=env) as (instance, port):
        command = 'MYSQL_PWD="$MARIADB_ROOT_PASSWORD" exec mariadb -uroot --protocol=tcp -h127.0.0.1 -N -B'
        fixture.tls.wait_container(instance, "sh", "-ec", command + " -e 'SELECT 1'")
        subprocess.run(["docker", "exec", "-i", instance, "sh", "-ec", command], input="""
CREATE DATABASE explorer_alpha;
CREATE TABLE explorer_alpha.activity (id INT PRIMARY KEY, marker VARCHAR(32) NOT NULL);
INSERT INTO explorer_alpha.activity VALUES (1, 'administrator-fixture-row');
""", check=True, capture_output=True, text=True, timeout=30)
        if not 1024 < port <= 65535:
            raise RuntimeError("The disposable administrator fixture must publish a loopback port.")
        yield port, password_file


def sqlite_fixture(root):
    path = root / "assistant-scope.sqlite3"
    with closing(sqlite3.connect(path)) as database:
        database.executescript("""
            CREATE TABLE shared_fixture (id INTEGER PRIMARY KEY, label TEXT);
            INSERT INTO shared_fixture VALUES (1, 'shared-row-marker');
            CREATE TABLE withheld_fixture (internal_marker TEXT);
            INSERT INTO withheld_fixture VALUES ('withheld-row-marker');
        """)
    path.chmod(0o400)
    return path


def sqlite_scope(client, expect, send):
    def result(tool, arguments):
        response = client.tool(tool, arguments)
        assert not response.get("isError"), f"Codex returned a tool error for {tool}"
        data = json.loads(response["content"][0]["text"])
        if response.get("structuredContent") is not None:
            assert response["structuredContent"] == data
        return data

    def context():
        return result("get_session_context", {})

    def refuse(arguments, code):
        response = client.tool("describe_object", arguments)
        assert response["isError"] is True
        assert response["content"] == [{"type": "text", "text": code}]
        if response.get("structuredContent") is not None:
            assert response["structuredContent"]["code"] == code

    def pending(tool, arguments):
        held = result(tool, arguments)
        assert held["status"] == "pending_approval" and held["requestId"]
        assert "items" not in held
        assert result("get_approval_status", {"approval": held["requestId"]})["status"] == "pending_approval"
        return held["requestId"]

    def decide(tool, expected, button, status="accepted"):
        send(button)
        expect("preflight-decided")
        receipt = result("get_approval_status", {"approval": expected})
        assert receipt["requestId"] == expected and receipt["status"] == status, f"{tool} returned an unexpected approval receipt"

    empty = context()
    assert empty["status"] == "paired" and empty["connections"] == [] and empty["sqlGrants"] == []
    send("share")
    expect("sqlite-granted")

    active = context()
    assert active["status"] == "ready" and active["sqlGrants"] == []
    (share,) = active["connections"]
    assert (share["engine"], share["database"], share["role"]) == ("sqlite", "main", "read-only main file")
    assert share["sqlGrant"] is None and share["queryScope"] is None
    assert share["catalogScope"]["policy"] == "selectedObjects"
    assert share["catalogScope"]["selectedObjectCount"] == 1
    assert share["catalogScope"]["namespaces"] == ["main"]
    assert {"list_objects", "describe_object"} <= set(share["operations"])
    handle = share["connection"]
    assert isinstance(handle, str) and handle
    shared = {"namespace": "main", "name": "shared_fixture", "kind": "table"}
    withheld = {"namespace": "main", "name": "withheld_fixture", "kind": "table"}
    listing = {"connection": handle, "namespace": "main", "limit": 2}
    first = pending("list_objects", listing)
    decide("list_objects", first, "list-once")
    objects = result("list_objects", listing)
    assert objects == {"items": [shared], "nextAfter": None, "truncated": False}
    assert result("get_approval_status", {"approval": first})["status"] == "used"
    alternate = {**listing, "limit": 1}
    second = pending("list_objects", alternate)
    assert second != first
    decide("list_objects", second, "list-session")
    assert result("list_objects", alternate) == objects
    assert result("list_objects", {**listing, "limit": 3}) == objects
    selected = {"connection": handle, "object": shared}
    described = pending("describe_object", selected)
    decide("describe_object", described, "describe-session")
    detail = result("describe_object", selected)
    assert [column["name"] for column in detail["items"]] == ["id", "label"]
    assert "shared-row-marker" not in json.dumps(detail)
    refuse({"connection": handle, "object": withheld}, "operation_not_shared")

    send("pause")
    expect("paused")
    paused = client.tool("list_objects", listing)
    assert paused["isError"] is True and "items" not in (paused.get("structuredContent") or {})
    send("resume")
    expect("resumed")
    resumed = pending("list_objects", listing)
    assert resumed not in (first, second)
    decide("list_objects", resumed, "list-deny", "declined")
    assert result("list_objects", listing)["status"] == "declined"

    send("revoke-grant")
    expect("sqlite-grant-revoked")
    refuse(selected, "scope_changed")
    revoked = context()
    assert revoked["status"] == "paired" and revoked["connections"] == [] and revoked["sqlGrants"] == []


def server_scope(client, expect, send):
    def result(tool, arguments):
        response = client.tool(tool, arguments)
        assert not response.get("isError"), f"Codex returned a tool error for {tool}"
        data = json.loads(response["content"][0]["text"])
        if response.get("structuredContent") is not None:
            assert response["structuredContent"] == data
        return data

    names = {"explorer_alpha", "explorer_beta"}

    def discover(count):
        handles = {}
        arguments = {"limit": 1}
        for index in range(max(1, count)):
            page = result("get_session_context", arguments)
            assert page["status"] == ("ready" if count else "paired") and page["sqlGrants"] == []
            if count:
                (member,) = page["connections"]
                assert member["engine"] == "mariadb" and member["sqlGrant"] is None
                assert member["catalogScope"]["policy"] == "allEligibleObjects"
                assert member["connection"] and member["connection"] not in handles
                handles[member["connection"]] = member["database"]
            else:
                assert page["connections"] == []
            if index + 1 < count:
                assert page["truncated"] and page["nextAfter"] == member["connection"]
                arguments["after"] = page["nextAfter"]
            else:
                assert not page.get("nextAfter")
        databases = result("list_databases", {})["databases"]
        assert len(databases) == count and {entry["connection"]: entry["database"] for entry in databases} == handles
        return handles

    def check_catalog(handles, *, secondary=False):
        assert len(handles) == 2 and set(handles.values()) == names
        for handle, database in handles.items():
            table = {"name": "activity", "namespace": database, "kind": "table"}
            assert result("list_objects", {"connection": handle, "namespace": database, "limit": 2})["items"] == [table]
            columns = result("describe_object", {"connection": handle, "object": table})["items"]
            expected = ["id", "marker", database.removeprefix("explorer_") + "_only"]
            if secondary:
                expected.append("secondary_only")
            assert [column["name"] for column in columns] == expected

    def check_revoked(handles):
        for handle in handles:
            refusal = client.tool("list_objects", {"connection": handle, "limit": 1})
            assert refusal["isError"] is True and refusal["content"][0]["text"] == "scope_changed"

    discover(0)
    send("share")
    expect("server-granted")
    first = discover(2)
    check_catalog(first)

    send("share-second")
    expect("second-server-granted")
    combined = discover(4)
    assert all(combined.get(handle) == name for handle, name in first.items())
    second = {handle: name for handle, name in combined.items() if handle not in first}
    check_catalog(first)
    check_catalog(second, secondary=True)

    send("revoke-set")
    expect("server-set-revoked")
    assert discover(2) == second
    check_revoked(first)
    check_catalog(second, secondary=True)

    send("revoke-second")
    expect("second-set-revoked")
    discover(0)
    check_revoked(second)


def administrator_scope(client, expect, send):
    def result(tool, arguments):
        response = client.tool(tool, arguments)
        assert not response.get("isError"), f"Codex returned a tool error for {tool}"
        data = json.loads(response["content"][0]["text"])
        if response.get("structuredContent") is not None:
            assert response["structuredContent"] == data
        return data

    initial = result("get_session_context", {})
    assert initial["status"] == "paired" and initial["connections"] == [] and initial["sqlGrants"] == []
    send("share")
    expect("administrator-granted")
    active = result("get_session_context", {})
    assert active["status"] == "ready"
    (share,) = active["connections"]
    (grant,) = active["sqlGrants"]
    assert share["engine"] == grant["engine"] == "mariadb"
    assert share["database"] == grant["database"] == "explorer_alpha"
    assert share["sqlGrant"] == grant["grant"] and grant["role"] == "root@%"
    assert grant["duration"] == share["duration"] == "session"
    assert grant["expiresAt"] is None and share["expiresAt"] is None
    assert share["permissions"]["sql"] == "allow"
    assert grant["automaticRelease"] is True and grant["queryMode"] == "restrictedSelect"
    assert grant["limits"] == {"maxRows": 50, "maxBytes": 16 * 1024, "timeoutSeconds": 10}
    arguments = {"grant": grant["grant"], "sql": "SELECT marker FROM activity WHERE id = 1"}
    seen_results = set()

    def read_row():
        reply = result("execute_read_query", arguments)
        assert reply["status"] == "released" and reply["rowCount"] == 1 and reply["role"] == "root@%"
        assert reply["rows"] == [[{"kind": "text", "value": "administrator-fixture-row"}]]
        assert reply["limits"] == grant["limits"]
        assert reply["result"] and reply["result"] not in seen_results
        seen_results.add(reply["result"])

    def check_duration(duration):
        current = result("get_session_context", {})
        assert current["status"] == "ready"
        (current_grant,) = current["sqlGrants"]
        expiry = current_grant["expiresAt"]
        assert current["connections"] == [{**share, "duration": duration, "expiresAt": expiry}]
        assert current_grant == {**grant, "duration": duration, "expiresAt": expiry}
        return expiry

    read_row()
    before = datetime.now(timezone.utc)
    send("duration-eight-hours")
    expect("administrator-eight-hours")
    expiry = check_duration(480)
    assert isinstance(expiry, str)
    issued = datetime.fromisoformat(expiry.replace("Z", "+00:00")) - timedelta(hours=8)
    assert before <= issued <= datetime.now(timezone.utc)
    read_row()

    send("duration-session")
    expect("administrator-session-duration")
    assert check_duration("session") is None
    read_row()

    send("revoke-grant")
    expect("administrator-grant-revoked")
    expired = result("get_session_context", {})
    assert expired["status"] == "paired" and expired["connections"] == [] and expired["sqlGrants"] == []
    assert client.tool("execute_read_query", arguments)["isError"] is True


def run(package, screenshot, *, guided_codex=False, sqlite_codex=False, server_codex=False, administrator_codex=False):
    with (
        tempfile.TemporaryDirectory(dir="/private/tmp", prefix="ds-mcp-ui-") as temp,
        package_executable(package) as binary,
        ExitStack() as additional_fixtures,
    ):
        root = Path(temp).resolve(strict=True)
        db = sqlite_fixture(root) if sqlite_codex else None
        original = db.read_bytes() if db else None
        config_file = None
        if guided_codex or sqlite_codex or server_codex or administrator_codex:
            config_home = root / "client"
            config_home.mkdir(mode=0o700)
            config_file = config_home / "config.toml"
            config_file.write_text(INITIALIZED_CODEX_SETTINGS, encoding="utf-8")
            config_file.chmod(0o600)
        for name, source in [
            ("workbench", "macos-mcp-clients-ui.m"),
            ("read-local-code", "macos-mcp-pairing-code.m"),
        ]:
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
                    str(ROOT / "scripts" / source),
                    "-o",
                    str(root / name),
                ],
                check=True,
            )
        command = [root / "workbench", binary, screenshot or root / "paired.png"]
        if config_file:
            command.append(config_file)
        if db:
            command.append(db)
        desktop_env = dict(os.environ, DATASTRATUM_STATE_DIR=str(root / "state"))
        if server_codex:
            ports = []
            for key in ("DS_MCP_SERVER_PORT", "DS_MCP_SECOND_SERVER_PORT"):
                variables, _ = additional_fixtures.enter_context(mariadb_fixture(secondary=bool(ports)))
                port = int(variables["DS_EXPLORER_MYSQL_PORT"])
                if not 1024 < port <= 65535 or port in ports:
                    raise RuntimeError("The disposable MariaDB fixtures must publish distinct loopback ports.")
                ports.append(port)
                desktop_env[key] = str(port)
            command.append("--server-codex")
        if administrator_codex:
            port, password_file = additional_fixtures.enter_context(administrator_fixture(root))
            desktop_env.update(DS_MCP_SERVER_PORT=str(port), DS_MCP_ADMIN_PASSWORD_FILE=str(password_file))
            command.append("--administrator-codex")
        desktop = subprocess.Popen(
            command,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            text=True,
            env=desktop_env,
        )

        def receive():
            if select.select([desktop.stdout], [], [], 55)[0]:
                line = desktop.stdout.readline()
                if line:
                    return line.strip()
            raise RuntimeError(
                "The mounted desktop did not complete the requested UI step."
            )

        def expect(step):
            if receive() != step:
                raise RuntimeError(f"The mounted desktop did not confirm the fixture step {step}.")

        def send(value):
            desktop.stdin.write(value + "\n")
            desktop.stdin.flush()

        client = None
        try:
            if config_file:
                expect("installed")
                config = {"mcpServers": {"datastratum": {
                    "command": str(binary.with_name("datastratum-mcp")),
                    "args": ["serve", "--transport", "stdio", "--state-dir", str(root / "state")],
                }}}
            else:
                config = json.loads(receive())
                assert Path(config["mcpServers"]["datastratum"]["command"]) == binary.with_name("datastratum-mcp")
            client = Codex(root, config, use_initialized_config=bool(config_file))
            client.start(root)
            # Starting Codex asks nothing. Ask deliberately; the code appears
            # only after the operator chooses Review request.
            assert client.tool("request_access", {})["structuredContent"]["authorization"] == "pending"
            expect("reviewed")
            send(pairing_code(client.proc.pid, root / "read-local-code"))
            expect("paired")
            if sqlite_codex:
                sqlite_scope(client, expect, send)
            elif server_codex:
                server_scope(client, expect, send)
            elif administrator_codex:
                administrator_scope(client, expect, send)
            else:
                assert client.call("public.orders", ["id"])["isError"]
            if guided_codex:
                expect("verification-ready")
                answer = client.tool("get_session_context", {})
                assert not answer.get("isError")
                context = json.loads(answer["content"][0]["text"])
                assert context["status"] == "paired" and context["connections"] == []
                expect("verified")
            send("revoke")
            expect("revoked")
            if not (sqlite_codex or server_codex or administrator_codex):
                assert client.call("public.orders", ["id"])["isError"]
            if config_file:
                import tomllib

                assert client.tool("get_session_context", {})["isError"]
                client.close()
                client = None
                send("remove")
                expect("removed")
                if config_file.resolve(strict=True) != config_file or not config_file.is_file():
                    raise RuntimeError("The removed configuration must remain in the isolated fixture.")
                with config_file.open("rb") as handle:
                    restored = tomllib.load(handle)
                if restored.pop("mcp_servers", {}) or restored != tomllib.loads(INITIALIZED_CODEX_SETTINGS):
                    raise RuntimeError("Removal must preserve the unrelated configuration and leave no MCP entry.")
            send("done")
            if desktop.wait(timeout=6) != 0:
                raise RuntimeError("The mounted desktop fixture did not exit successfully.")
            if db:
                assert db.read_bytes() == original and not list(root.glob(db.name + "-*"))
                print(
                    "Packaged macOS desktop shared one selected schema object from the read-only SQLite file "
                    "with stock Codex. It exercised Ask first, one-use and session decisions, pause, resume, "
                    "and a fresh denial. The withheld object and revoked handle were refused. SQLite file bytes matched."
                )
                return
            if server_codex:
                print(
                    "Packaged macOS desktop shared two MariaDB fixture connections with stock Codex. "
                    "Matching database names had distinct handles. Revoking one set left the other set usable. "
                    "Both sets and the isolated Codex entry were removed."
                )
                return
            if administrator_codex:
                print("Packaged macOS desktop granted restricted session SQL to the isolated MariaDB administrator. "
                      "Stock Codex received the synthetic row automatically, kept the same handles and limits across "
                      "both duration edits, and lost access after revocation.")
                return
            print(
                "Mounted macOS desktop installed the isolated Codex entry, verified a fresh context receipt, revoked access, "
                "and removed the entry while preserving the unrelated fixture settings."
                if guided_codex else
                "Mounted macOS desktop paired and revoked a stock Codex session. Pairing alone disclosed no metadata."
            )
        finally:
            desktop.stdin.close()
            if client:
                client.close()
            if desktop.poll() is None:
                desktop.wait(timeout=20)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--screenshot", type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--guided-codex", action="store_true",
                        help="Install, verify, revoke and remove a Codex entry in a dedicated temporary fixture")
    modes.add_argument("--sqlite-codex", action="store_true",
                       help="Grant one object from an isolated read-only SQLite file, then revoke the grant")
    modes.add_argument("--server-codex", action="store_true",
                       help="Share independently revocable database sets on two disposable loopback MariaDB fixtures")
    modes.add_argument("--administrator-codex", action="store_true",
                       help="Grant and revoke restricted administrator SQL on one disposable loopback MariaDB database")
    args = parser.parse_args()
    run(
        args.package.resolve(strict=True),
        args.screenshot.resolve() if args.screenshot else None,
        guided_codex=args.guided_codex,
        sqlite_codex=args.sqlite_codex,
        server_codex=args.server_codex,
        administrator_codex=args.administrator_codex,
    )
