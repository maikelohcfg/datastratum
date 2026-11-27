"""Loopback-only TLS pass-through for disposable database integration checks."""
from contextlib import contextmanager
import socket
import socketserver
import threading


class Relay(socketserver.ThreadingTCPServer):
    """Pass TLS bytes unchanged, with a gate on replies from the real server."""
    daemon_threads = True
    allow_reuse_address = True

    def __init__(self, port):
        super().__init__(("127.0.0.1", 0), Forward)
        self.upstream_port = int(port)
        self.allow_replies = threading.Event()
        self.allow_replies.set()
        self.reply_held = threading.Event()
        self.lock = threading.Lock()
        self.sockets = set()
        self.held_sockets = set()
        self.hold_reply_when = None

    def cut(self, *, held_only=False):
        with self.lock:
            for stream in list(self.held_sockets if held_only else self.sockets):
                try:
                    stream.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass
        self.allow_replies.set()


class Forward(socketserver.BaseRequestHandler):
    def handle(self):
        with socket.create_connection(("127.0.0.1", self.server.upstream_port), timeout=5) as remote:
            remote.settimeout(None)
            with self.server.lock:
                self.server.sockets.update((self.request, remote))

            def copy(source, destination, gated):
                try:
                    while block := source.recv(65536):
                        predicate = self.server.hold_reply_when
                        if gated and predicate is not None and predicate():
                            self.server.allow_replies.clear()
                        if gated and not self.server.allow_replies.is_set():
                            with self.server.lock:
                                self.server.held_sockets.update((source, destination))
                                self.server.reply_held.set()
                        if gated and not self.server.allow_replies.wait(30):
                            break
                        if gated:
                            with self.server.lock:
                                self.server.held_sockets.difference_update((source, destination))
                        destination.sendall(block)
                except OSError:
                    pass
                finally:
                    try:
                        destination.shutdown(socket.SHUT_WR)
                    except OSError:
                        pass

            up = threading.Thread(target=copy, args=(self.request, remote, False), daemon=True)
            up.start()
            try:
                copy(remote, self.request, True)
                up.join(timeout=10)
            finally:
                with self.server.lock:
                    self.server.sockets.difference_update((self.request, remote))
                    self.server.held_sockets.difference_update((self.request, remote))


@contextmanager
def relay(port):
    with Relay(port) as forwarding:
        thread = threading.Thread(target=forwarding.serve_forever, daemon=True)
        thread.start()
        try:
            yield forwarding
        finally:
            forwarding.cut()
            forwarding.shutdown()
            thread.join(timeout=3)
