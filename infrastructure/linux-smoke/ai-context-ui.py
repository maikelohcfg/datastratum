"""Exercise the installed WebKitGTK disclosure flow and observe its loopback requests."""

from contextlib import contextmanager
import importlib.util
import json
import os
from pathlib import Path
import secrets
import ssl
import sys
import threading
import time

from ai_context_provider_fixture import ProviderFixture
from installed_model_relay import GuestRelay

spec = importlib.util.spec_from_file_location("transfer", Path(__file__).with_name("customer-transfer-ui.py"))
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)
ui = transfer.ui


class TeamProvider(ProviderFixture):
    """Count connections as well as accepted chat messages to the isolated HTTPS recipient."""

    def __init__(self, token):
        super().__init__(expected_bearer=token)
        self.connections = 0
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain("/input/server.crt", "/tmp/ds-test-team-server.key")
        self.socket = tls.wrap_socket(self.socket, server_side=True)

    def verify_request(self, request, client_address):
        self.connections += 1
        return super().verify_request(request, client_address)


@contextmanager
def serving(server):
    with server:
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


class AssistantSurface(transfer.TransferSurface):
    def read_payload(self):
        summary = self.wait("complete disclosure summary", lambda n: (n.get_name() or "").startswith(
            "Inspect complete disclosure") and n.get_n_actions() > 0)
        # WebKit exposes HTML summary through an unnamed platform action. Use
        # its native keyboard activation, as a keyboard-only user would.
        if not summary.grab_focus():
            raise RuntimeError("Could not focus the exact disclosure summary")
        self.keyboard.keys("space")

        def json_content(n):
            if n.get_text_iface() is None:
                return None
            value = ui.Atspi.Text.get_text(n, 0, 65536)
            return value if value.startswith('{"') and value.endswith("}") else None

        node = self.wait("reviewed JSON request body", json_content)
        payload = json_content(node).encode("utf-8")
        assert str(len(payload)) in summary.get_name()
        return payload

    def exercise_index(self, provider, team):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile("PostgreSQL", "Staging", "postgres.datastratum.test",
                              "postgres", "ds_shell_reader", secret, environment="Staging")
        finally:
            secret[:] = bytes(len(secret))
        self.press("orders")
        self.press("Configure one turn")
        self.label("Prepare an assistant turn")
        self.select("Assistant task", "Investigate a query for an index")
        for name, prefix in [("Return column", "i"), ("Equality column", "c"), ("Order by descending", "p")]:
            combo = self.wait(name, lambda n: n.get_role_name() == "combo box" and (n.get_name() or "").startswith(name))
            if not combo.grab_focus():
                raise RuntimeError(f"Could not focus {name}")
            self.keyboard.keys(prefix)
        self.field("Equality value", None, "11")
        if os.environ.get("DS_INSTALLED_INDEX_MODEL"):
            self.field("Prompt", None, "Use estimate_index_query with the selected object and columns to inspect latest orders for one customer. After receiving the plan use propose_index with this object and the two keys customer_id and placed_at to request a staging B-tree review.")
        self.press("Review first request")
        first = self.read_payload()
        query = json.loads(json.loads(first)["messages"][-1]["content"])["query"]
        assert [query["projection"], query["equality"], query["descending_order"]] == ["id", "customer_id", "placed_at"]
        assert query["parameter"] == {"type":"bigint","value":"11"}
        assert not provider.chat
        ui.progress("Reviewed the parameterized query before its first disclosure.")
        self.press("Send first request once")
        self.press("Allow one estimated plan")
        self.label("Review plan disclosure")
        follow_up = self.read_payload()
        result = json.loads(json.loads(follow_up)["messages"][-1]["content"])
        assert [c["name"] for c in result["columns"]] == ["id", "customer_id", "placed_at"]
        assert {"Limit", "Sort"} <= {node["node"] for node in result["estimate"]["plan"]}
        assert "$1" in result["estimate"]["query"]
        assert provider.chat == [first]
        ui.progress("Reviewed the PostgreSQL estimated plan before the second disclosure.")
        self.press("Send plan once")
        self.press("Open index proposal")
        self.label("Estimated plan")
        # AT-SPI receives the document before WebKit presents its next frame to Xvfb.
        time.sleep(0.3)
        self.capture_window("/shared/disclosure.png")
        self.press("Review approval…")
        self.label("Create this index in staging?")
        if os.environ.get("DS_INSTALLED_INDEX_MODEL"):
            assert provider.relay.check_before_approval()
        ui.progress("Opened the native-backed proposal and its staging confirmation.")
        self.press("Approve and run once")
        self.label("Commit acknowledged")
        self.press("Verify in fresh session")
        self.label("Index verified")
        assert provider.chat == [first, follow_up]
        assert team.connections == 0
        ui.progress("Confirmed two reviewed provider requests, one desktop approval and fresh index verification.")

    def exercise(self, provider, team, token):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile("PostgreSQL", "Development", "postgres.datastratum.test",
                              "postgres", "ds_shell_reader", secret)
        finally:
            secret[:] = bytes(len(secret))
        self.press("orders")
        self.press("Configure one turn")
        self.label("Prepare an assistant turn")
        self.press("Review first request")
        self.label("Review first request")
        first = self.read_payload()
        assert provider.chat == []
        self.press("Send first request once")
        self.label("Allow this metadata read?")
        assert provider.chat == [first]
        self.press("Allow one metadata read")
        self.label("Review metadata disclosure")
        assert provider.chat == [first]
        self.capture_window("/shared/disclosure.png")
        self.press("Keep result local")
        self.label("Metadata kept on this device")
        assert provider.chat == [first]
        ui.progress("Withheld the metadata. Only the reviewed first request reached the provider.")
        self.press("New turn…")
        self.label("Prepare an assistant turn")
        self.press("Review first request")
        second_first = self.read_payload()
        self.press("Send first request once")
        self.label("Allow this metadata read?")
        self.press("Allow one metadata read")
        self.label("Review metadata disclosure")
        follow_up = self.read_payload()
        assert provider.chat == [first, second_first]
        self.press("Send metadata once")
        self.label("Provider reply")
        assert provider.chat == [first, second_first, follow_up]
        metadata = json.loads(json.loads(follow_up)["messages"][-1]["content"])
        assert [c["name"] for c in metadata["columns"]] == ["id", "customer_id", "placed_at"]
        assert team.connections == 0
        self.press("New turn…")
        self.label("Prepare an assistant turn")
        self.press("Local endpoints only")
        self.label("Switch to a remote recipient?")
        self.press("Keep local only")
        assert team.connections == 0
        self.press("Local endpoints only")
        self.press("Enable remote selection")
        recipient = self.wait("Provider and model", lambda n: n.get_role_name() == "combo box"
                              and (n.get_name() or "").startswith("Provider and model"))
        if not recipient.grab_focus():
            raise RuntimeError("Could not focus the configured provider choices")
        # This fixture configures exactly one local and one remote recipient.
        self.keyboard.keys("End")
        self.label(f"https://localhost:{team.server_port}/api/chat")
        self.press("Review first request")
        remote_first = self.read_payload()
        assert team.connections == 0 and not team.chat
        assert json.loads(remote_first)["model"] == "team-tools"
        assert token.encode() not in remote_first
        self.press("Send first request once")
        self.label("Allow this metadata read?")
        assert team.chat == [remote_first]
        self.press("Allow one metadata read")
        self.label("Review metadata disclosure")
        self.label("Remote disclosure")
        remote_follow_up = self.read_payload()
        assert team.chat == [remote_first]
        assert token.encode() not in remote_follow_up
        self.press("Send metadata once")
        self.label("Provider reply")
        assert team.chat == [remote_first, remote_follow_up]
        assert provider.chat == [first, second_first, follow_up]
        assert all(token.encode() not in body for body in provider.chat + team.chat)
        print("Confirmed three installed turns and five byte-exact requests. The isolated HTTPS recipient "
              "was contacted only after explicit routing and send approval, and verified its native "
              "bearer header without including credentials in any JSON body.", flush=True)


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    token = secrets.token_urlsafe(32)
    model = os.environ.get("DS_INSTALLED_INDEX_MODEL")
    relay = GuestRelay() if model else None
    with serving(ProviderFixture(relay=relay)) as provider, serving(TeamProvider(token)) as team:
        os.environ["DATASTRATUM_AI_REMOTE_ENDPOINT"] = f"https://localhost:{team.server_port}"
        os.environ["DATASTRATUM_AI_REMOTE_MODEL"] = "team-tools"
        os.environ["DATASTRATUM_AI_REMOTE_BEARER"] = token
        os.environ["DATASTRATUM_AI_LOCAL_ENDPOINT"] = f"http://127.0.0.1:{provider.server_port}"
        os.environ["DATASTRATUM_AI_LOCAL_MODEL"] = model or "fixture-tools"
        surface = AssistantSurface(sys.argv[1])
        try:
            if os.environ.get("DS_INDEX_EXERCISE") == "1":
                surface.exercise_index(provider, team)
            else:
                surface.exercise(provider, team, token)
        finally:
            surface.stop()
            surface.keyboard.close()
