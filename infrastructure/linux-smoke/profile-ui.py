"""Exercise the saved PostgreSQL profile through the packaged Debian UI and GTK secure control."""

import ctypes
from ctypes.util import find_library
import os
from pathlib import Path
import secrets
import subprocess
import sys
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib


PROFILE = "Debian TLS profile"
TABLE = "desktop_tls_sample"
WAIT = 40
START = time.monotonic()


def progress(label):
    print(f"[profile UI +{time.monotonic() - START:.1f}s] {label}", flush=True)


def keyring_call(path, interface, method, parameters):
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    return bus.call_sync("org.freedesktop.secrets", path, interface, method, parameters, None,
                         Gio.DBusCallFlags.NONE, 5000, None).unpack()[0]


def collection_property(collection, name):
    return keyring_call(collection, "org.freedesktop.DBus.Properties", "Get",
                        GLib.Variant("(ss)", ("org.freedesktop.Secret.Collection", name)))


def start_private_keyring():
    # This container owns its D-Bus session and freshly created XDG directories.
    control = Path(os.environ["XDG_RUNTIME_DIR"]) / "keyring"
    control.mkdir(mode=0o700)
    os.environ["GNOME_KEYRING_CONTROL"] = str(control)
    daemon = ["gnome-keyring-daemon", "--control-directory", str(control)]
    subprocess.run([*daemon, "--unlock"], input=secrets.token_hex(32).encode(), check=True,
                   stdout=subprocess.DEVNULL, timeout=8)
    subprocess.run([*daemon, "--start", "--components=secrets"], check=True,
                   stdout=subprocess.DEVNULL, timeout=8)
    collection = keyring_call("/org/freedesktop/secrets", "org.freedesktop.Secret.Service", "ReadAlias",
                              GLib.Variant("(s)", ("default",)))
    if not collection.startswith("/org/freedesktop/secrets/collection/") or collection_property(collection, "Locked"):
        raise RuntimeError("The private default GNOME keyring did not unlock")
    if collection_property(collection, "Items"):
        raise RuntimeError("The disposable GNOME keyring was not empty at startup")
    progress("Initialized the empty, unlocked default Secret Service collection")
    return collection


def enable_accessibility():
    for setting in ("IsEnabled", "ScreenReaderEnabled"):
        subprocess.run(["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path",
                        "/org/a11y/bus", "--method", "org.freedesktop.DBus.Properties.Set",
                        "org.a11y.Status", setting, "<true>"], check=True, stdout=subprocess.DEVNULL)
    subprocess.run(["gsettings", "set", "org.gnome.desktop.interface", "toolkit-accessibility", "true"], check=True)
    Atspi.init()
    listener = Atspi.EventListener.new(lambda *_: None)
    listener.register("object:children-changed")
    listener.register("object:state-changed")
    return listener


def accessible_nodes(root):
    pending = [root]
    while pending:
        node = pending.pop()
        if node is None:
            continue
        try:
            node.clear_cache()
            yield node
            count = node.get_child_count()
            pending.extend(node.get_child_at_index(i) for i in reversed(range(count)))
        except GLib.Error:
            # Both GTK and WebKit can retire a node while a sheet or session changes.
            continue


def visible_text(node, expected):
    if node.get_name() == expected:
        return True
    if node.get_role_name() not in ("paragraph", "static", "text", "label", "heading", "unknown", "status bar",
                                   "section", "panel", "landmark", "scroll pane"):
        return False
    if node.get_state_set().contains(Atspi.StateType.EDITABLE):
        return False
    text = node.get_text_iface()
    return text is not None and expected in text.get_text(0, 512)


class Keyboard:
    """Use X11 key input in the Xvfb desktop; the protected value never enters a subprocess argv."""

    def __init__(self):
        self.lib = ctypes.CDLL(find_library("xdo") or "libxdo.so.3")
        self.lib.xdo_new.argtypes = [ctypes.c_char_p]
        self.lib.xdo_new.restype = ctypes.c_void_p
        self.lib.xdo_free.argtypes = [ctypes.c_void_p]
        self.lib.xdo_enter_text_window.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.POINTER(ctypes.c_char), ctypes.c_uint]
        self.lib.xdo_send_keysequence_window.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_char_p, ctypes.c_uint]
        self.handle = self.lib.xdo_new(None)
        if not self.handle:
            raise RuntimeError("Could not access the isolated X11 display")

    def enter(self, value):
        if self.lib.xdo_enter_text_window(self.handle, 0, value, 3500):
            raise RuntimeError("X11 could not enter the field")

    def select_all(self):
        if self.lib.xdo_send_keysequence_window(self.handle, 0, b"ctrl+a", 3000):
            raise RuntimeError("X11 could not select the current field")

    def close(self):
        self.lib.xdo_free(self.handle)


class Surface:
    def __init__(self, binary):
        self.binary = binary
        self.process = None
        self.application = None
        self.keyboard = Keyboard()

    def launch(self):
        # The user launches the package normally. Only the test process trusts the throwaway CA.
        env = {key: value for key, value in os.environ.items() if not key.startswith("PG")}
        env["SSL_CERT_FILE"] = "/input/ca.crt"
        self.process = subprocess.Popen([self.binary], env=env, stdin=subprocess.DEVNULL,
                                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.application = self.wait("packaged GTK application", lambda n: n.get_role_name() == "application"
                                     and n.get_process_id() == self.process.pid)
        self.disconnected()

    def disconnected(self):
        target = self.wait("execution target", lambda n: n.get_name() == "Execution target")
        self.label("Disconnected", target)

    def stop(self):
        if self.process and self.process.poll() is None:
            self.process.terminate()
            try:
                self.process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                self.process.kill()
                self.process.wait(timeout=5)
        self.process = None
        self.application = None

    def wait(self, description, predicate, root=None):
        deadline = time.monotonic() + WAIT
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                raise RuntimeError(f"The desktop exited while waiting for {description}")
            while GLib.MainContext.default().iteration(False):
                pass
            source = root if root is not None else self.application if self.application is not None else Atspi.get_desktop(0)
            for node in accessible_nodes(source):
                try:
                    if predicate(node):
                        return node
                except GLib.Error:
                    pass
            time.sleep(.12)
        raise RuntimeError(f"Timed out waiting for {description}")

    def label(self, name, root=None):
        return self.wait(name, lambda n: visible_text(n, name), root)

    def action(self, name, root=None):
        control = self.wait(name, lambda n: n.get_name() == name and n.get_n_actions() > 0
                            and n.get_state_set().contains(Atspi.StateType.ENABLED), root)
        for i in range(control.get_n_actions()):
            if control.get_action_name(i).lower() in ("click", "press", "activate", "toggle"):
                if control.do_action(i):
                    return
        raise RuntimeError(f"Could not activate {name}")

    def field(self, name, identifier, value):
        # WebKitGTK appends the placeholder or current value to a labelled entry's
        # accessible name. Its stable AT-SPI id also distinguishes Database and Database host.
        def matches(node):
            return (node.get_role_name() == "entry" and node.get_attributes().get("id") == identifier
                    and node.get_name().startswith(name))

        control = self.wait(name, matches)
        if not control.grab_focus():
            raise RuntimeError(f"Could not focus {name}")
        self.keyboard.select_all()
        self.keyboard.enter(ctypes.create_string_buffer(value.encode("utf-8")))
        self.wait("entered " + name, lambda n: matches(n) and n.get_text(0, 512) == value)

    def enter_secret(self, secret, device):
        dialog = self.wait("native GTK credential dialog", lambda n: n.get_role_name() == "dialog"
                           and any(c.get_role_name() == "password text" for c in accessible_nodes(n)))
        # A WebView document must not own the secure field.
        owner = dialog.get_parent()
        while owner is not None:
            if owner.get_role_name() == "document web":
                raise RuntimeError("Protected field appeared inside a WebView document")
            owner = owner.get_parent()
        destination = "Secret Service keyring" if device else "This session only"
        self.action(destination, dialog)
        self.wait("checked " + destination, lambda n: n.get_name() == destination
                  and n.get_state_set().contains(Atspi.StateType.CHECKED), dialog)
        field = self.wait("GTK protected password field", lambda n: n.get_role_name() == "password text", dialog)
        target = field.get_description() or ""
        if not all(value in target for value in (PROFILE, os.environ["PGHOST"], os.environ["PGUSER"], os.environ["PGDATABASE"])):
            raise RuntimeError("The protected field does not identify the expected native database target")
        if not field.grab_focus():
            raise RuntimeError("Could not focus the native protected field")
        buffer = (ctypes.c_char * len(secret)).from_buffer(secret)
        self.keyboard.enter(buffer)
        self.action("Use credential" if device else "Use for this session", dialog)

    def connect_and_open_table(self):
        self.action("Connect")
        self.label("Session connected")
        self.action("Close connection setup")
        self.action(TABLE)
        self.label("public." + TABLE)
        progress("Opened the fixture table rendered by the real connected explorer")

    def disconnect_profile(self):
        self.action("Open profile " + PROFILE)
        self.action("Disconnect")
        self.label("Session disconnected")
        self.action("Close connection setup")
        self.disconnected()

    def exercise(self, secret, collection):
        self.launch()
        self.action("New connection")
        self.field("Profile name", "profile-name", PROFILE)
        self.field("Database host", "db-host", os.environ["PGHOST"])
        self.field("Database", "db-name", os.environ["PGDATABASE"])
        self.field("Database user", "db-user", os.environ["PGUSER"])
        progress("Filled the new profile through the WebView accessibility tree")
        self.action("Open native entry")
        self.enter_secret(secret, device=collection is not None)
        secret[:] = bytes(len(secret))
        self.label("Credential ready for this target")
        progress("The target-bound GTK password field accepted the selected storage")
        if collection and collection_property(collection, "Items"):
            raise RuntimeError("The native draft wrote a keyring item before Save")
        self.action("Test connection")
        self.label("Connection test passed")
        self.action("Save profile")
        self.label("Profile saved on this device")
        if collection and len(collection_property(collection, "Items")) != 1:
            raise RuntimeError("Save did not create exactly one item in the fixture keyring")
        progress("Verified TLS test passed and the profile was saved separately")
        self.connect_and_open_table()
        self.disconnect_profile()
        self.stop()
        self.launch()
        self.action("Open profile " + PROFILE)
        if collection:
            self.label("Credential stored on this device.")
            self.connect_and_open_table()
            self.disconnect_profile()
            progress("Reconnected after process restart using the saved device credential without re-entering a password")
        else:
            self.label("No credential attached to this target.")
            progress("Disconnected and reopened the saved profile after restart with its session-only credential absent")


def main():
    if len(sys.argv) != 3 or sys.argv[2] not in ("session", "device") or not Path(sys.argv[1]).is_file() or os.geteuid() == 0:
        raise RuntimeError("Run with a packaged executable and storage mode as the unprivileged smoke user")
    secret = bytearray(sys.stdin.buffer.readline(100))
    if len(secret) != 65 or secret[-1] != 10 or any(c not in b"0123456789abcdef" for c in secret[:-1]):
        raise RuntimeError("Missing ephemeral fixture input")
    secret[-1] = 0
    collection = start_private_keyring() if sys.argv[2] == "device" else None
    listener = enable_accessibility()
    surface = Surface(sys.argv[1])
    try:
        surface.exercise(secret, collection)
    finally:
        for i in range(len(secret)):
            secret[i] = 0
        surface.stop()
        surface.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
