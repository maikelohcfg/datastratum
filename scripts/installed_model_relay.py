"""Carry synthetic fixture requests over Docker stdio to a host-loopback Ollama."""

import base64
from http.client import HTTPConnection
import ipaddress
import json
import subprocess
import sys
import threading
from urllib.parse import urlsplit

PREFIX = "DS-MODEL "
ROUTES = {"/api/show", "/api/chat"}
MAX_REPLY = 4 * 1024 * 1024


class GuestRelay:
    def __init__(self):
        self.lock = threading.Lock()

    def exchange(self, message):
        with self.lock:
            print(PREFIX + json.dumps(message), flush=True)
            return json.loads(sys.stdin.readline())

    def __call__(self, route, body):
        reply = self.exchange(
            {"route": route, "body": base64.b64encode(body).decode("ascii")}
        )
        return reply["status"], base64.b64decode(reply["body"], validate=True)

    def check_before_approval(self):
        return self.exchange({"checkpoint": "index_absent"}) == {"absent": True}


def exercise(command, password, endpoint, model, index_absent):
    url = urlsplit(endpoint)
    if (
        url.scheme != "http"
        or not ipaddress.ip_address(url.hostname).is_loopback
        or (
            url.path not in ("", "/")
            or url.username
            or url.password
            or url.query
            or url.fragment
        )
    ):
        raise ValueError("The fixture accepts a literal host-loopback Ollama endpoint.")

    with subprocess.Popen(
        command, text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as guest:
        assert guest.stdin and guest.stdout
        deadline = threading.Timer(540, guest.kill)
        deadline.start()
        try:
            guest.stdin.write(password + "\n")
            guest.stdin.flush()
            for line in guest.stdout:
                if not line.startswith(PREFIX):
                    print(line, end="", flush=True)
                    continue
                request = json.loads(line[len(PREFIX) :])
                if request == {"checkpoint": "index_absent"}:
                    reply = {"absent": index_absent()}
                else:
                    route = request["route"]
                    body = base64.b64decode(request["body"], validate=True)
                    if (
                        route not in ROUTES
                        or len(body) > 32768
                        or json.loads(body)["model"] != model
                    ):
                        raise ValueError(
                            "Unexpected route, request size or model in the fixture"
                        )
                    connection = HTTPConnection(
                        url.hostname, url.port or 80, timeout=120
                    )
                    try:
                        connection.request(
                            "POST", route, body, {"Content-Type": "application/json"}
                        )
                        response = connection.getresponse()
                        data = response.read(MAX_REPLY + 1)
                        if len(data) > MAX_REPLY:
                            raise ValueError(
                                "Ollama response exceeded the fixture limit"
                            )
                        reply = {
                            "status": response.status,
                            "body": base64.b64encode(data).decode("ascii"),
                        }
                    finally:
                        connection.close()
                guest.stdin.write(json.dumps(reply) + "\n")
                guest.stdin.flush()
            if guest.wait():
                raise RuntimeError("The installed model walkthrough failed")
        finally:
            deadline.cancel()
            if guest.poll() is None:
                guest.kill()
