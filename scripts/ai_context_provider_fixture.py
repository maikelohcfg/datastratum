"""In-memory Ollama-shaped fixture and optional loopback observer for synthetic test requests."""

from argparse import ArgumentParser
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import hmac
import ipaddress
import json
from pathlib import Path
from urllib.parse import urlsplit


class ProviderFixture(ThreadingHTTPServer):
    def __init__(self, port=0, upstream=None, revoke=None, pause=None, expected_bearer=None, relay=None):
        self.upstream = None
        self.relay = relay
        if upstream:
            url = urlsplit(upstream)
            if not (url.scheme == "http" and url.path in ("", "/") and not url.username
                    and not url.password and not url.query and not url.fragment
                    and ipaddress.ip_address(url.hostname).is_loopback):
                raise ValueError("The test observer requires an HTTP loopback Ollama endpoint")
            self.upstream = (url.hostname, url.port or 80)
        self.expected_auth = f"Bearer {expected_bearer}" if expected_bearer else ""
        self.pause = pause
        self.revoke = revoke
        self.chat = []
        super().__init__(("127.0.0.1", port), Handler)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def write_response(self, status, data):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def write_lines(self, model, parts, pause=None):
        """Stream one reply as line-delimited JSON, the way Ollama answers `stream: true`."""
        self.send_response(200)
        self.send_header("Content-Type", "application/x-ndjson")
        self.end_headers()
        self.close_connection = True
        try:
            for text in parts:
                line = {"model": model, "done": False, "message": {"role": "assistant", "content": text}}
                self.wfile.write(json.dumps(line).encode() + b"\n")
                self.wfile.flush()
            if pause:
                pause()
                return
            done = {"model": model, "done": True, "done_reason": "stop", "prompt_eval_count": 212,
                    "eval_count": 31, "message": {"role": "assistant", "content": ""}}
            self.wfile.write(json.dumps(done).encode() + b"\n")
        except (BrokenPipeError, ConnectionResetError):
            pass

    def explore(self, request, context):
        """Script a multi-step turn: one fixed metadata tool call per reply, then an answer."""
        scope, prompt, messages = context["approved_scope"], context["prompt"], request["messages"]
        reads = sum(m["role"] == "tool" for m in messages)
        asked = messages[-1]["role"] == "user" and len(messages) > 2

        def call(name, arguments):
            message = {"role": "assistant", "content": "", "tool_calls": [{"function": {"name": name, "arguments": arguments}}]}
            self.write_response(200, json.dumps({"model": request["model"], "done": True, "message": message}).encode())

        first, second = scope["tables"][0], scope["tables"][-1]
        plan = [("list_tables", {"schema": scope["schema"]}), ("list_foreign_keys", {"table": first}),
                ("describe_table", {"table": second})]
        if prompt == "explore-outside":
            call("describe_table", {"table": "public.order_notes"})
        elif prompt == "explore-sql":
            call("run_sql", {"sql": "SELECT * FROM public.orders"})
        elif prompt == "explore-greedy":
            call("list_tables", {"schema": scope["schema"]})
        elif prompt == "explore-brief":
            self.write_lines(request["model"], ["Ask about a table ", "to get started."])
        elif prompt == "explore-drift" and reads == 0:
            call("describe_table", {"table": second})
        elif asked:
            call("describe_table", {"table": first})
        elif prompt == "explore" and reads < len(plan):
            call(*plan[reads])
        elif reads <= len(plan):
            self.write_lines(request["model"], ["public.orders references public.customers ", "through customer_id."])
        else:
            self.write_lines(request["model"], ["The key column is ", "customer_id, a bigint."])

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "-1"))
        if self.path not in ("/api/chat", "/api/show") or not 0 <= size <= 32768:
            self.send_error(400)
            return
        if not hmac.compare_digest(self.headers.get("Authorization", ""), self.server.expected_auth):
            self.send_error(401)
            return
        body = self.rfile.read(size)
        if self.path == "/api/chat":
            self.server.chat.append(body)
        if self.server.relay:
            status, data = self.server.relay(self.path, body)
            self.write_response(status, data)
            return
        if self.server.upstream:
            conn = HTTPConnection(*self.server.upstream, timeout=120)
            try:
                conn.request("POST", self.path, body=body, headers={"Content-Type": "application/json"})
                reply = conn.getresponse()
                data = reply.read(4 * 1024 * 1024 + 1)
                assert len(data) <= 4 * 1024 * 1024
                self.write_response(reply.status, data)
            finally:
                conn.close()
            return
        if self.path == "/api/show":
            response = {"capabilities": ["tools"], "details": {"format": "gguf"},
                        "model_info": {"general.architecture": "fixture"}}
        else:
            request = json.loads(body)
            context = json.loads(request["messages"][1]["content"])
            prompt = context["prompt"]
            if "approved_scope" in context:
                self.explore(request, context)
                return
            if prompt == "slow" and self.server.pause:
                # The reply starts, then stalls: the turn is stopped while text is arriving.
                self.write_lines(request["model"], ["Partial "], self.server.pause)
                return
            if prompt == "limited":
                data = json.dumps({"error": "rate limit reached for key sk-fixture-private"}).encode()
                self.send_response(429)
                self.send_header("Content-Type", "application/json")
                self.send_header("Retry-After", "7")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)
                return
            if prompt == "disconnect":
                self.close_connection = True
                return
            assistant = {"role": "assistant", "content": ""}
            tool = (request.get("tools") or [{}])[0].get("function", {}).get("name")
            if tool in ("estimate_index_query", "propose_index"):
                scope = dict(context["selected_scope"])
                if tool == "propose_index":
                    scope["columns"] = scope["columns"][1:]
                assistant["tool_calls"] = [{"function":{"name":tool,"arguments":scope}}]
            elif prompt == "draft-direct":
                # Some models answer from the selected names without asking for the metadata read.
                assistant["content"] = "```sql\nSELECT id, placed_at FROM public.orders ORDER BY placed_at DESC LIMIT 20;\n```"
            elif request["messages"][-1]["role"] == "tool" and prompt == "draft":
                self.write_lines(request["model"], [
                    "```sql\nSELECT \"id\", \"placed_at\" FROM public.orders ",
                    "WHERE \"customer_id\" = $1 ORDER BY \"placed_at\" DESC LIMIT 20;\n```\n",
                    "It lists one customer's latest orders."])
                return
            elif request["messages"][-1]["role"] == "tool" and prompt == "draft-write":
                assistant["content"] = "```sql\nDELETE FROM public.orders;\n```"
            elif request["messages"][-1]["role"] == "tool":
                assistant["content"] = "The selected PostgreSQL columns are required. The two identifiers are bigint."
            else:
                name = "execute_read_query" if prompt == "row" else "describe_object"
                assistant["tool_calls"] = [{"function": {"name": name, "arguments": context["selected_scope"]}}]
                if prompt == "drift" and self.server.revoke:
                    self.server.revoke()
            response = {"model": request["model"], "done": True, "message": assistant}
        self.write_response(200, json.dumps(response).encode())


if __name__ == "__main__":
    parser = ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, required=True)
    parser.add_argument("--ready", type=Path, required=True)
    args = parser.parse_args()
    with ProviderFixture(port=args.port) as server:
        args.ready.touch()
        server.serve_forever()
