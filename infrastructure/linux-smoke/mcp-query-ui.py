"""Compare an installed desktop's reviewed estimate with its STDIO reply and unsent Monaco draft."""
import ctypes
import importlib.util
import json
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("paired", Path(__file__).with_name("mcp-clients-ui.py"))
paired = importlib.util.module_from_spec(spec)
spec.loader.exec_module(paired)
ui = paired.ui


class QuerySurface(paired.Surface):
    def editor(self, number):
        return self.wait("editable SQL document", lambda node:
                         (node.get_name() or "").startswith(f"SQL editor query-{number}.sql")
                         and node.get_state_set().contains(ui.Atspi.StateType.EDITABLE))

    def select_prior_editor(self):
        name = "query-1.sql"
        tab = self.wait("previous SQL editor tab", lambda node:
                        node.get_role_name() == "page tab" and
                        (node.get_name() == name or node.get_name().startswith(name + " ")))
        self.key_action(tab.get_name())
        self.wait("previous SQL editor selected", lambda node:
                  node.get_name() == tab.get_name() and node.get_state_set().contains(ui.Atspi.StateType.SELECTED))

    def exact_plan(self):
        summary = self.wait("exact client response", lambda n:
                            (n.get_name() or "").startswith("Exact client response") and n.get_n_actions() > 0)
        assert summary.grab_focus()
        self.keyboard.keys("space")

        def body(n):
            if n.get_text_iface() is not None:
                value = ui.Atspi.Text.get_text(n, 0, 8192)
                if value.startswith('{"nodes":[') and value.endswith("}"):
                    return value

        result = body(self.wait("complete reviewed plan", body))
        assert str(len(result.encode())) in summary.get_name()
        nodes = json.loads(result)["nodes"]
        assert nodes[0]["type"] == "Limit" and any(n["type"] == "Index Scan" for n in nodes)
        assert all(set(n) == {"depth", "type", "startupCost", "totalCost", "rows", "width"} for n in nodes)
        self.keyboard.keys("space")
        return result

    def local_sql(self):
        # The first Debian build uses the original PostgreSQL spelling. Later
        # builds qualify its built-in bigint operator on the saved login.
        original = Path("/input/query.sql").read_text().removesuffix("\n")
        qualified = original.replace('WHERE "id" >', 'WHERE "id" OPERATOR(pg_catalog.>)')
        accepted = {original, qualified}
        node = self.wait("complete reviewed local SQL", lambda n:
                         n.get_text_iface() and ui.Atspi.Text.get_text(n, 0, 8192) in accepted)
        return ui.Atspi.Text.get_text(node, 0, 8192)

    def exercise(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile("PostgreSQL", "Development", "postgres.datastratum.test",
                              "postgres", "ds_shell_reader", secret)
        finally:
            secret[:] = bytes(len(secret))
        prior = "SELECT 447711;"
        self.action("New SQL editor")
        assert self.editor(1).grab_focus()
        self.keyboard.enter(ctypes.create_string_buffer(prior.encode()))
        self.wait("completed operator draft", lambda n: (n.get_name() or "").startswith("SQL editor query-1.sql")
                  and n.get_text_iface() and prior in ui.Atspi.Text.get_text(n, 0, 512))
        assert self.editor(1).grab_focus()
        assert self.copy_focused_sql() == prior
        receipts = ui.sql_receipts()
        self.press_schema_action("public", "orders")
        self.key_action("Find a command")
        self.key_action("App access (MCP)")
        client = paired.ExternalClient(self.read_config())

        def tool(name, args):
            return client.send("tools/call", {"name": name, "arguments": args})["result"]

        def grants():
            return json.loads(tool("list_query_grants", {})["content"][0]["text"])["grants"]

        try:
            assert {"list_query_grants", "explain_query", "open_in_editor"} <= set(self.pair(client))
            assert not grants()
            self.press("Review query plan")
            self.press("status · text")
            self.field("Start after id", None, "9007199254740992")
            self.press("Preview estimate locally")
            self.label("Estimate the client can receive")
            reviewed = self.exact_plan()
            expected_sql = self.local_sql()
            self.press("Also allow opening this SQL as an unsent desktop draft.")
            self.press("Share this exact estimate with GTK fixture client.")
            self.capture_window("/shared/grant.png")
            self.press("Grant access")
            self.label("Query grant active")
            grant, = grants()
            assert set(grant["operations"]) == {"explain_query", "open_in_editor"}
            args = {"grant": grant["grant"]}
            assert tool("open_in_editor", args)["isError"]
            assert tool("explain_query", args)["content"][0]["text"] == reviewed
            self.label("Estimate delivered")
            assert tool("explain_query", args)["isError"]
            assert grants() == [{"grant": grant["grant"], "operations": ["open_in_editor"]}]
            assert json.loads(tool("open_in_editor", args)["content"][0]["text"]) == {"opened": True}
            draft = self.editor(2)
            assert draft.grab_focus() and self.copy_focused_sql() == expected_sql
            self.label("No query results.")
            self.keyboard.keys("ctrl+Home")
            self.open_editor_parameters()
            self.label("0 of 1 supplied")
            self.wait("empty positional bigint binding", lambda n:
                      (n.get_name() or "").startswith("Value for $1") and n.get_text_iface()
                      and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE) and ui.Atspi.Text.get_text(n, 0, 512) == "")
            self.action("Close Parameters")
            self.select_prior_editor()
            assert self.editor(1).grab_focus() and self.copy_focused_sql() == prior
            self.key_action("Find a command")
            self.key_action("App access (MCP)")
            self.label("SQL draft opened")
            assert not grants() and tool("open_in_editor", args)["isError"]
            assert ui.sql_receipts() == receipts
            print(f"Installed workbench delivered the exact {len(reviewed.encode())}-byte estimate, "
                  "opened a fresh unsent SQL draft with an empty $1, kept the earlier editor and denied replay.", flush=True)
        finally:
            client.close()


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = QuerySurface(sys.argv[1])
    try:
        surface.exercise()
    finally:
        surface.stop()
        surface.keyboard.close()
