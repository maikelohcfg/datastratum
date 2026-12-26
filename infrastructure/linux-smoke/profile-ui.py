"""Exercise the saved PostgreSQL profile through the packaged Debian UI and GTK secure control."""

from contextlib import contextmanager
import ctypes
from ctypes.util import find_library
from itertools import islice
import json
import os
from pathlib import Path
import secrets
import sqlite3
import subprocess
import sys
import tempfile
import time

import gi

gi.require_version("Atspi", "2.0")
gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Atspi, Gdk, Gio, GLib, Gtk


PROFILE = "Debian TLS profile"
TABLE = "desktop_tls_sample"
PRIVATE_SOURCE = ("-- Revisión de órdenes 📦\n"
                  "SELECT :amount::numeric AS amount, 'private-draft-note-68  '::text AS note;")
PRIVATE_EDIT = PRIVATE_SOURCE + "\n-- unfinished private-draft-edit-72\nSELECT "
PRIVATE_RESUMED = PRIVATE_EDIT.replace("📦", "nº 17") + "sample_id FROM public.desktop_tls_sample WHERE "
WAIT = 40
# How long a deferred expectation waits once what it needs is there.
SOFT_WAIT = 5
START = time.monotonic()


def progress(label):
    print(f"[profile UI +{time.monotonic() - START:.1f}s] {label}", flush=True)


class WaitTimeout(RuntimeError):
    """A wait ran out of time; any other error from a wait stays fatal."""


class DeferredFailures(AssertionError):
    """Expectations deferred by Surface.expect_soon, reported when the script ends."""


@contextmanager
def deferred_failures(surface):
    """Run a script so that every deferred failure ends it red.

    A normal end with deferred failures raises DeferredFailures listing them. Any
    other error prints the list first and is raised unchanged.
    """
    try:
        yield
    except DeferredFailures:
        raise
    except BaseException:
        if surface.deferred_list():
            print("[profile UI] deferred failures before this error:\n  " + "\n  ".join(surface.deferred_list()),
                  file=sys.stderr, flush=True)
        raise
    if surface.deferred_list():
        raise DeferredFailures("Deferred failures:\n  " + "\n  ".join(surface.deferred_list()))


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
                                   "section", "panel", "landmark", "notification", "alert", "scroll pane", "table cell",
                                   "table column header", "table row header", "definition", "description value", "description term"):
        return False
    if node.get_state_set().contains(Atspi.StateType.EDITABLE):
        return False
    # In AT-SPI 2.56 Accessible.get_text() now returns the interface itself.
    text = node.get_text_iface()
    return text is not None and expected in Atspi.Text.get_text(node, 0, 512)


def text_runs(node, depth=0):
    """Read complete renditions, including WebKit's inline child placeholders."""
    if not node or depth > 24:
        return ""
    interface = node.get_text_iface()
    text = Atspi.Text.get_text(node, 0, 8192) if interface is not None else ""
    if text and "\ufffc" not in text:
        return text
    children = [text_runs(node.get_child_at_index(i), depth + 1) for i in range(node.get_child_count())]
    if text and text.count("\ufffc") == len(children):
        parts = text.split("\ufffc")
        return parts[0] + "".join(child + tail for child, tail in zip(children, parts[1:]))
    return "".join(children) or text or node.get_name() or ""


EXPLAINED_STATES = (("focused", Atspi.StateType.FOCUSED), ("enabled", Atspi.StateType.ENABLED),
                    ("editable", Atspi.StateType.EDITABLE), ("expanded", Atspi.StateType.EXPANDED),
                    ("selected", Atspi.StateType.SELECTED), ("checked", Atspi.StateType.CHECKED),
                    ("showing", Atspi.StateType.SHOWING))
CONTAINER_ROLES = ("dialog", "alert", "file chooser", "menu", "popup menu", "list box")


def explain_timeout(description, root, hints=(), *, limit=40, scan=6000):
    """Print, on a timeout only, the nodes that help fix the next run from its log.

    `root` is a callable that returns the node to search from. `hints` are names
    the wait expects, for a wait whose description shares no word with them; the
    nodes whose names share a word with a hint are listed first, each with its
    parent. Each printed node is one line: its role, its accessible name, its
    focused, enabled, editable, expanded, selected, checked and showing states,
    "described" when it has a description (never the description itself), and
    its action names. An editable node or a password field gets its role, states,
    actions and element id, and no name, since WebKitGTK puts a field's value in
    its name. Nothing else is printed: no text content, description, value or
    attribute but the id.
    The search visits at most `scan` nodes, and the walks inside containers at
    most `scan` more between them; at most `limit` lines are printed.
    It never raises.
    """
    def words(text):
        return {word for word in "".join(c if c.isalnum() or c == "_" else " " for c in text.lower()).split()
                if len(word) >= 3}

    def brief(node):
        role = node.get_role_name()
        states = node.get_state_set()
        if role == "password text" or states.contains(Atspi.StateType.EDITABLE):
            # WebKitGTK appends a field's value to its name, so print no name
            # at all for a field: only the element id identifies it.
            identifier = (node.get_attributes() or {}).get("id")
            return role + " (field" + (f" id={identifier!r}" if identifier else "") + ")"
        return f"{role} {(node.get_name() or '')[:80]!r}"

    def line(node, parent=False):
        try:
            role = node.get_role_name()
            states = node.get_state_set()
            shown = brief(node)[len(role) + 1:]
            flags = [label for label, state in EXPLAINED_STATES if states.contains(state)]
            if node.get_description():
                flags.append("described")
            actions = [node.get_action_name(i) for i in range(node.get_n_actions())]
            text = f"  {role} {shown} [{','.join(flags)}]" + (f" actions={actions}" if actions else "")
            above = node.get_parent() if parent else None
            return text + (f" in {brief(above)}" if above is not None else "")
        except Exception:
            return "  (node retired)"

    try:
        source = root()
        wanted = words(description)
        expected = set().union(*(words(hint) for hint in hints))
        focused, containers, hinted, related, seen = [], [], [], [], 0
        for node in islice(accessible_nodes(source), scan):
            seen += 1
            try:
                states = node.get_state_set()
                if states.contains(Atspi.StateType.FOCUSED):
                    focused.append(node)
                if node.get_role_name() in CONTAINER_ROLES:
                    containers.append(node)
                if node.get_role_name() == "password text":
                    continue
                named = words(node.get_name() or "")
                if expected & named:
                    hinted.append(node)
                elif wanted & named:
                    related.append(node)
            except Exception:
                continue
        # The nearest container holds a focused node, or else a node named like a hint;
        # otherwise take the last one found.
        targets = focused or hinted[:5]
        # These walks share one budget of `scan` nodes, so the whole dump stays bounded.
        nearest, spent = None, 0
        for container in reversed(containers):
            if spent >= scan:
                break
            try:
                inside = list(islice(accessible_nodes(container), scan - spent))
            except Exception:
                continue
            spent += len(inside)
            if nearest is None:
                nearest = (container, inside)
            if any(node in inside for node in targets):
                nearest = (container, inside)
                break
        out = [f"[profile UI] timed out waiting for {description}; searched {seen} nodes, {spent} in containers"]
        # Sections stay under `limit` together: 1 + 5 + 13 + 13 + 8 lines at most.
        out.append(f" focused ({len(focused)}):")
        out.extend(line(node) for node in focused[:4])
        if nearest:
            container, inside = nearest
            out.append(f" nearest {container.get_role_name()} ({len(inside)} nodes):")
            out.extend(line(node) for node in inside[:12])
        if hints:
            out.append(f" names sharing a word with what the wait expects ({len(hinted)}), with their parents:")
            out.extend(line(node, parent=True) for node in hinted[:12])
        out.append(f" names sharing a word with the wait ({len(related)}):")
        out.extend(line(node) for node in related[:7])
        print("\n".join(out[:limit]), file=sys.stderr, flush=True)
    except Exception as error:
        print(f"[profile UI] could not describe the timeout: {type(error).__name__}", file=sys.stderr, flush=True)


def state_database(name):
    return sqlite3.connect((Path(os.environ["DATASTRATUM_STATE_DIR"]) / name).as_uri() + "?mode=ro", uri=True)


def sql_receipts():
    with state_database("activity.sqlite") as database:
        return database.execute("SELECT id, connection_id, revision, session_id, state FROM operation "
                                "WHERE actor='desktop' AND action='sql' ORDER BY id").fetchall()


def confirmed_draft(source):
    deadline = time.monotonic() + 8
    while time.monotonic() < deadline:
        while GLib.MainContext.default().iteration(False):
            pass
        with state_database("private-drafts.sqlite") as drafts:
            rows = drafts.execute("SELECT id, version, source FROM draft").fetchall()
        if len(rows) == 1 and rows[0][2] == source:
            return rows[0][:2]
        time.sleep(.08)
    raise RuntimeError("The expected editor text was not confirmed in the private draft store")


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
        self.keys("ctrl+a")

    def keys(self, sequence):
        if self.lib.xdo_send_keysequence_window(self.handle, 0, sequence.encode("ascii"), 3000):
            raise RuntimeError("X11 could not send the keyboard action")
        if sequence == "ctrl+v":
            # GTK owns this fixture's clipboard. Dispatch the selection request
            # before a synchronous AT-SPI call can block both processes. The
            # callers still check the actual pasted draft or planner state.
            loop = GLib.MainLoop()
            GLib.timeout_add(200, loop.quit)
            loop.run()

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
        self.label("Disconnected")
        self.wait("Connection button on Home", lambda n: n.get_role_name() in ("button", "push button")
                  and n.get_name() in ("Create a connection", "Add another connection")
                  and n.get_state_set().contains(Atspi.StateType.ENABLED))

    def expand_explorer_branch(self, name):
        def matches(node):
            label = node.get_name() or ""
            state = node.get_state_set()
            return (node.get_role_name() in ("button", "push button", "toggle button")
                    and (label == name or label.startswith(name + " "))
                    and state.contains(Atspi.StateType.ENABLED)
                    and state.contains(Atspi.StateType.EXPANDABLE))

        branch = self.wait("Explorer branch " + name, matches)
        if not branch.get_state_set().contains(Atspi.StateType.EXPANDED):
            self.action(branch.get_name(), branch)
            self.wait("Expanded " + name, lambda n: matches(n) and n.get_state_set().contains(Atspi.StateType.EXPANDED))

    def select_server_action(self, name, action):
        # WebKitGTK exposes the trigger as a combo box. Scope the item to
        # its open menu so the similarly named app command cannot win.
        label = "Actions for " + name
        self.wait(label, lambda n: n.get_name() == label and n.grab_focus())
        self.keyboard.keys("space")
        menu = self.wait(label + " menu", lambda n: n.get_role_name() == "menu" and n.get_name() == label)
        self.wait(action, lambda n: n.get_name() == action and n.grab_focus(), menu)
        self.keyboard.keys("Return")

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

    def deferred_list(self):
        return self.__dict__.setdefault("deferred", [])

    def expect_soon(self, description, present, expected, root=None, hints=()):
        """Wait for `present` as usual, then give `expected` SOFT_WAIT seconds on it.

        Use it only for a property whose WebKitGTK exposure is unproven, such as
        focus on a heading. If `present` never comes the error is fatal. If only
        `expected` is missing, the timeout dump is printed and the failure is
        recorded; deferred_failures() fails the script when it ends.
        """
        node = self.wait(description, present, root, hints)
        try:
            return self.wait(description + " (deferred)", lambda n: present(n) and expected(n), root, hints, SOFT_WAIT)
        except WaitTimeout:
            self.deferred_list().append(description)
            progress("Deferred failure: " + description)
            return node

    def succeed(self, label):
        """Print a script's success line, unless a failure was deferred."""
        if not self.deferred_list():
            progress(label)

    def wait(self, description, predicate, root=None, hints=(), timeout=None):
        deadline = time.monotonic() + (WAIT if timeout is None else timeout)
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
        explain_timeout(description, lambda: root if root is not None
                        else self.application if self.application is not None else Atspi.get_desktop(0), hints)
        raise WaitTimeout(f"Timed out waiting for {description}")

    def label(self, name, root=None):
        return self.wait(name, lambda n: visible_text(n, name), root)

    def action(self, name, root=None):
        # WebKit exposes headings and landmarks like Explorer with an empty action.
        # Wait for a real control, even when a heading precedes it in the tree.
        def actionable(node):
            if node.get_name() != name or not node.get_state_set().contains(Atspi.StateType.ENABLED):
                return False
            return node.get_role_name() == "page tab" or any(
                node.get_action_name(i) for i in range(node.get_n_actions())
            )

        control = self.wait(name, actionable, root)
        actions = [control.get_action_name(i).lower() for i in range(control.get_n_actions())]
        for i, action in enumerate(actions):
            if action in ("click", "press", "activate", "toggle", "switch", "expand", "collapse") or (
                    action in ("check", "uncheck") and control.get_role_name() == "check box") or (
                    action == "select" and control.get_role_name() == "radio button"):
                if control.do_action(i):
                    return
        if control.get_role_name() == "page tab" and control.grab_focus():
            self.keyboard.keys("space")
            self.wait("selected " + name, lambda n: n.get_name() == name
                      and n.get_state_set().contains(Atspi.StateType.SELECTED), root)
            return
        raise RuntimeError(f"Could not activate {name} through {control.get_role_name()} actions {actions}")

    def edit_saved_profile(self, name):
        self.select_server_action(name, "Edit profile…")

    def field(self, name, identifier, value):
        # WebKitGTK appends the placeholder or current value to a labelled entry's
        # accessible name. Its stable AT-SPI id also distinguishes Database and Database host.
        def matches(node):
            return (node.get_role_name() in ("entry", "text") and node.get_state_set().contains(Atspi.StateType.EDITABLE)
                    and (identifier is None or node.get_attributes().get("id") == identifier) and node.get_name().startswith(name))

        control = self.wait(name, matches)
        if not control.grab_focus():
            raise RuntimeError(f"Could not focus {name}")
        self.keyboard.select_all()
        self.keyboard.enter(ctypes.create_string_buffer(value.encode("utf-8")))
        self.wait("entered " + name, lambda n: matches(n) and Atspi.Text.get_text(n, 0, 512) == value)

    def key_action(self, name):
        # WebKitGTK exposes a button with aria-haspopup="dialog" as a combo box.
        control = self.wait(name, lambda n: n.get_name() == name and n.get_role_name() in ("button", "push button", "page tab", "combo box")
                            and n.get_state_set().contains(Atspi.StateType.ENABLED))
        if not control.grab_focus():
            raise RuntimeError(f"Could not focus {name}")
        self.keyboard.keys("space")

    def open_editor_parameters(self):
        # The badge can arrive between AT-SPI calls. Focus the control by its
        # stable label prefix instead of searching again for its former name.
        self.wait("SQL Parameters toolbar button", lambda n: n.get_role_name() in ("button", "push button")
                  and (n.get_name() or "").startswith("Parameters")
                  and n.get_state_set().contains(Atspi.StateType.ENABLED) and n.grab_focus())
        self.keyboard.keys("space")

    def parameter_kind(self, key, expected):
        name = "Value kind for " + key
        selector = self.wait(name, lambda n: n.get_name().startswith(name)
                             and n.get_state_set().contains(Atspi.StateType.FOCUSABLE))
        if not selector.grab_focus():
            raise RuntimeError(f"Could not focus {name}")
        # The closed HTML select handles option type-ahead in the WebKit document.
        # Opening it instead can transfer focus to a separate GTK popup.
        self.keyboard.keys(expected[0].lower())
        rendered = "Zero characters" if expected == "Empty text" else "SQL NULL"
        self.wait(expected + " for " + key, lambda n: (n.get_name() or "").startswith("Value for " + key)
                  and n.get_text_iface() and Atspi.Text.get_text(n, 0, 64) == rendered)

    def capture_window(self, destination):
        window = self.wait("packaged workbench window", lambda n: n.get_role_name() in ("frame", "window"))
        bounds = window.get_extents(Atspi.CoordType.SCREEN)
        display = Gdk.get_default_root_window()
        x, y = max(0, bounds.x), max(0, bounds.y)
        width = min(display.get_width(), bounds.x + bounds.width) - x
        height = min(display.get_height(), bounds.y + bounds.height) - y
        capture = Gdk.pixbuf_get_from_window(display, x, y, width, height)
        if not capture or not capture.savev(destination, "png", [], []):
            raise RuntimeError("Could not capture the packaged workbench window")

    def copy_focused_sql(self):
        clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)
        self.keyboard.select_all()
        sentinel = "desktop SQL clipboard check"
        clipboard.set_text(sentinel, -1)
        self.keyboard.keys("ctrl+c")
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            while GLib.MainContext.default().iteration(False):
                pass
            text = clipboard.wait_for_text()
            if text and text != sentinel:
                return text
            time.sleep(.08)
        raise RuntimeError("The SQL editor did not copy its current draft")

    def enter_secret(self, secret, device, target_fields=None):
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
        if target_fields is None:
            target_fields = (PROFILE, os.environ["PGHOST"], os.environ["PGUSER"], os.environ["PGDATABASE"])
        if not all(value in target for value in target_fields):
            raise RuntimeError("The protected field does not identify the expected native database target")
        if not field.grab_focus():
            raise RuntimeError("Could not focus the native protected field")
        buffer = (ctypes.c_char * len(secret)).from_buffer(secret)
        self.keyboard.enter(buffer)
        if not device:
            self.action("Use for this session", dialog)
            return
        primary = self.wait("native credential confirmation", lambda n: n.get_role_name() in ("button", "push button")
                            and n.get_name() in ("Use credential", "Save credential", "Review replacement")
                            and n.get_state_set().contains(Atspi.StateType.ENABLED), dialog).get_name()
        self.action(primary, dialog)
        if primary == "Review replacement":
            confirm = self.wait("confirmed replacement of the fixture credential", lambda n: n.get_role_name() in ("button", "push button")
                                and n.get_name() in ("Use replacement", "Replace credential"), dialog)
            self.action(confirm.get_name(), dialog)

    def page_range(self, expected):
        pagination = self.wait("Table pagination", lambda n: n.get_name() == "Table pagination")
        self.wait(expected, lambda n: n.get_name() == expected or
                  (n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 128).strip() == expected), pagination)

    def connect_and_open_table(self):
        self.action("Connect")
        self.label("Session connected")
        self.action("Close connection setup")
        self.expand_explorer_branch(PROFILE)
        self.expand_explorer_branch(os.environ["PGDATABASE"])
        self.expand_explorer_branch("public")
        self.action(TABLE)
        workspace = "public." + TABLE + " Data workspace"
        region = self.wait(workspace, lambda n: n.get_name() == workspace)
        grid = self.wait("Table Data grid", lambda node: node.get_name() == "Table data"
                         and node.get_table_iface() is not None, region)
        self.label("sample_id", grid)
        self.label("74041", grid)
        self.page_range("1–1")
        progress("Read fixture value 74041 through the packaged Table Data grid")

    def filter_data(self):
        self.action("Filter")
        # Opening the filter editor already creates the first condition.
        self.field("Filter value 1", None, "74042")
        self.action("Apply filter")
        self.wait("empty Table Data grid", lambda node: node.get_name() == "Table data, no matching rows"
                  and node.get_role_name() in ("table", "tree table"))
        self.page_range("0 rows")
        self.action("Filter")
        self.action("Remove filter 1")
        self.action("Apply filter")
        self.label("74041")
        self.page_range("1–1")
        progress("Filtered to an empty result and restored the original database row")

    def export_json(self):
        self.action("Export…")
        setup = self.wait("export setup", lambda n: n.get_role_name() == "dialog" and n.get_name() == "Export table")
        self.action("JSON", setup)
        self.wait("selected JSON format", lambda n: n.get_name() == "JSON"
                  and n.get_state_set().contains(Atspi.StateType.CHECKED), setup)
        self.action("Choose destination…", setup)

        def native_picker(node):
            if node.get_role_name() not in ("dialog", "file chooser") or node.get_name() != "Export table":
                return False
            owner = node.get_parent()
            while owner is not None:
                if owner.get_role_name() == "document web":
                    return False
                owner = owner.get_parent()
            return True

        chooser = self.wait("native GTK Save As dialog", native_picker)
        suggested = TABLE + ".json"
        name = self.wait("native suggested JSON filename",
                         lambda n: n.get_state_set().contains(Atspi.StateType.EDITABLE)
                         and n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 512) == suggested, chooser)
        progress("The packaged app opened a native GTK Save As dialog with the JSON extension")
        with tempfile.TemporaryDirectory(dir=os.environ["XDG_RUNTIME_DIR"]) as folder:
            destination = Path(folder) / "verified-row.json"
            if not name.grab_focus():
                raise RuntimeError("Could not focus the GTK Save As filename")
            self.keyboard.select_all()
            self.keyboard.enter(ctypes.create_string_buffer(os.fsencode(destination)))
            self.wait("entered native JSON destination", lambda n: n.get_text_iface() is not None
                      and n.get_state_set().contains(Atspi.StateType.EDITABLE)
                      and Atspi.Text.get_text(n, 0, 1024) == str(destination), chooser)
            self.action("Save", chooser)
            # GTK may recreate WebKit accessibility objects when it returns focus.
            # Reacquire the action. A confirmed grant is required to enable it.
            ready = self.wait("Start export after native destination confirmation",
                              lambda n: (n.get_name() == "Start export" and n.get_n_actions() > 0
                                         and n.get_state_set().contains(Atspi.StateType.ENABLED))
                              or n.get_role_name() == "alert")
            if ready.get_role_name() == "alert":
                raise RuntimeError("The export setup rejected the destination: " + Atspi.Text.get_text(ready, 0, 512))
            self.action("Start export")
            # Explorer has a button with the same name as the expanded jobs dock.
            dock = self.wait("background job dock", lambda n: n.get_name() == "Background jobs"
                             and any(child.get_name() == "Collapse" for child in accessible_nodes(n)))
            self.label("File published", dock)

            if set(Path(folder).iterdir()) != {destination} or destination.is_symlink():
                raise RuntimeError("Expected a single published JSON file in the private destination directory")
            payload = destination.read_bytes()
            rows = json.loads(payload)
            if rows != [{"sample_id": 74041}] or type(rows[0]["sample_id"]) is not int:
                raise RuntimeError("The published JSON does not contain the exact fixture row")
            state = Path(os.environ["DATASTRATUM_STATE_DIR"])
            with sqlite3.connect((state / "exports.sqlite").as_uri() + "?mode=ro", uri=True) as journal:
                [(record,)] = journal.execute("SELECT record FROM job WHERE active=0").fetchall()
            job = json.loads(record)["job"]
            if (job["phase"], job["format"], job["database"], job["schema"], job["table"], job["role"], job["scope"],
                job["rows"], job["bytes"], job["destination"]) != (
                    "published", "json", os.environ["PGDATABASE"], "public", TABLE, os.environ["PGUSER"], "Entire table",
                    "1", str(len(payload)), str(destination)):
                raise RuntimeError("The published file does not match its native job record")
            with sqlite3.connect((state / "activity.sqlite").as_uri() + "?mode=ro", uri=True) as activity:
                sessions = activity.execute("SELECT DISTINCT session_id FROM operation "
                                            "WHERE actor='desktop' AND action='table_browse' AND state='completed'").fetchall()
            if sessions != [(job["sourceTabId"],)] or not job["sessionId"] or job["sessionId"] == job["sourceTabId"]:
                raise RuntimeError("Expected a separate export session pinned to the active Data tab")
            progress(f"GTK Save As published a {len(payload)}-byte JSON file with sample_id 74041. "
                     "The native job recorded one row in a separate read-only session.")
        self.action("Collapse", dock)

    def exercise_sql(self):
        self.action("New SQL editor")
        def focus():
            field = self.wait("editable SQL document", lambda n: n.get_name().startswith("SQL editor query-1.sql")
                              and n.get_state_set().contains(Atspi.StateType.EDITABLE))
            if not field.grab_focus():
                raise RuntimeError("Could not focus the SQL editor")
            self.wait("focused SQL document", lambda n: n.get_name().startswith("SQL editor query-1.sql")
                      and n.get_state_set().contains(Atspi.StateType.FOCUSED))

        def cell(value):
            grid = self.wait("read-only SQL result", lambda n: n.get_name() == "Read-only result"
                             and n.get_role_name() in ("table", "tree table"))
            self.label(value, grid)

        draft = ("select 'scope-one' as marker;\n"
                 "with x(n) as (select 9007199254740993::bigint) select n, null::text as missing, "
                 "''::text as empty_text, decode('00ff','hex') as raw from x;\n"
                 "select 'scope-three' as marker;")
        clipboard = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)

        def copy_document():
            focus()
            return self.copy_focused_sql()

        focus()
        progress("Focused the packaged Monaco SQL document through AT-SPI")
        clipboard.set_text(draft, -1)
        self.keyboard.keys("ctrl+v")
        self.action("Format SQL")
        self.label("Undo formatting")
        formatted = copy_document()
        if formatted.count("\n") <= draft.count("\n") or "'scope-three'" not in formatted:
            raise RuntimeError("Format SQL did not reflow the pasted queries")
        self.action("Undo formatting")
        if copy_document() != draft:
            raise RuntimeError("Undo did not restore the exact original SQL")
        progress("Verified that Format reflowed the pasted SQL and Undo restored the exact draft")
        self.keyboard.keys("ctrl+End")
        self.label("Current statement · line 3")
        self.keyboard.keys("ctrl+Return")
        self.label("Completed · 1 statement")
        cell("scope-three")
        progress("Formatted a pasted CTE, restored it with one Undo, and ran only the query at the caret")

        def select_two():
            focus()
            self.keyboard.keys("ctrl+Home")
            self.keyboard.keys("shift+Down")
            self.keyboard.keys("shift+Down")
            self.label("Selection · lines 1–2")

        select_two()
        self.keyboard.keys("ctrl+Return")
        self.label("Completed · 2 statements")
        self.key_action("Statement 2, Completed")
        for value in ("9007199254740993", "NULL", "Empty text", "00 FF"):
            cell(value)
        progress("The selected second statement rendered the bigint, NULL, empty text and bytea cells")
        self.key_action("Inspect value")
        inspector = self.wait("value inspector", lambda n: n.get_role_name() == "dialog" and n.get_name() == "Inspect value")
        self.label("n · int8 · row 1", inspector)
        self.label("9007199254740993", inspector)
        self.keyboard.keys("Escape")
        progress("Inspected the bigint 9007199254740993 and distinguished SQL NULL, empty text and bytes 00 FF")
        select_two()
        self.key_action("Run all")
        self.label("Completed · 3 statements")
        self.key_action("Statement 1, Completed")
        cell("scope-one")
        self.key_action("Statement 3, Completed")
        cell("scope-three")
        progress("Ran two selected statements and all three tab statements, and inspected their real, exact results")

        focus()
        self.keyboard.select_all()
        clipboard.set_text("SELECT :amount::numeric AS exact_amount, :memo::text AS memo, $3::text AS note, "
                           "'ds-history-private-literal'::text AS label /* ds-history-private-comment */;\n"
                           "SELECT :amount::text AS repeated_amount, sample_id FROM public.desktop_tls_sample;", -1)
        self.keyboard.keys("ctrl+v")
        self.key_action("Run all")
        self.label("Values required")
        self.field("Value for :amount", None, "9007199254740993.0700")
        self.parameter_kind(":memo", "Empty text")
        self.parameter_kind("$3", "SQL NULL")
        self.label("3 of 3 supplied")
        self.key_action("Keep editing")
        cell("scope-three")
        self.key_action("Run all")
        self.label("3 of 3 supplied")
        if screenshot := os.environ.get("DATASTRATUM_UI_SCREENSHOT"):
            self.capture_window(screenshot)
        self.key_action("Run 2 statements")
        self.label("Completed · 2 statements")
        self.key_action("Statement 1, Completed")
        cell("9007199254740993.0700")
        cell("Empty text")
        cell("NULL")
        self.key_action("Statement 2, Completed")
        cell("9007199254740993.0700")
        cell("74041")
        progress("Verified the exact decimal twice, zero-length text and a SQL NULL after explicit Run")

        self.exercise_estimate(focus, cell, clipboard)

        focus()
        self.keyboard.select_all()
        clipboard.set_text("SELECT :amount IS NULL;\nSELECT :amount::numeric;", -1)
        self.keyboard.keys("ctrl+v")
        self.key_action("Run all")
        self.key_action("Run 2 statements")
        self.label("Failed · 2 statements")
        self.label("Statement 2, Not run")
        self.wait("selected Messages tab", lambda n: n.get_name() == "Messages" and n.get_state_set().contains(Atspi.StateType.SELECTED))
        output = self.wait("SQL output", lambda n: n.get_name() == "SQL output")
        self.wait("SQLSTATE 42P18 from PostgreSQL", lambda n: n.get_text_iface() and "42P18" in Atspi.Text.get_text(n, 0, 512), output)
        progress("An ambiguous parameter opened Messages with SQLSTATE 42P18 and stopped execution before statement 2")
        self.keep_private_draft(focus, clipboard)

    def exercise_estimate(self, focus, cell, clipboard):
        selected = ("SELECT sample_id FROM public.desktop_tls_sample WHERE sample_id=:sample_id::integer "
                    "AND :trace::text IS NOT NULL;")
        focus()
        self.keyboard.select_all()
        clipboard.set_text("SELECT 'unselected-estimate-marker';\n" + selected, -1)
        self.keyboard.keys("ctrl+v")
        # The clipboard request crosses GTK and WebKit. Wait for the paste
        # before selecting its second line, even on a busy shared runner.
        self.label(f"Ln 2, Col {len(selected) + 1}")
        self.keyboard.keys("Home")
        self.label("Ln 2, Col 1")
        self.keyboard.keys("shift+End")
        self.wait("one selected SQL line", lambda n: visible_text(n, "Selection · line 2"))
        self.key_action("Estimate")
        self.field("Value for :sample_id", None, "74041")
        self.field("Value for :trace", None, "ds-estimate-private-selection")
        self.key_action("Estimate statement")
        tree = self.wait("estimated PostgreSQL plan tree", lambda n: n.get_name() == "Estimated plan nodes")
        self.wait("a PostgreSQL scan of desktop_tls_sample", lambda n: "Seq Scan" in n.get_name()
                  and "desktop_tls_sample" in n.get_name(), tree)
        if screenshot := os.environ.get("DATASTRATUM_ESTIMATE_SCREENSHOT"):
            self.capture_window(screenshot)
        progress("The Plan tab displayed the PostgreSQL scan of desktop_tls_sample")
        self.key_action("Estimated statement")
        dialog = self.wait("estimated statement dialog", lambda n: n.get_role_name() == "dialog"
                           and n.get_name() == "Estimated statement")
        query_node = self.wait("original selected query", lambda n: n.get_text_iface()
                               and selected in Atspi.Text.get_text(n, 0, 1024), dialog)
        text = Atspi.Text.get_text(query_node, 0, 1024)
        if "unselected-estimate-marker" in text or "ds-estimate-private-selection" in text:
            raise RuntimeError("Estimated statement did not preserve just the original placeholder query")
        self.keyboard.keys("Escape")
        self.key_action("Results")
        cell("74041")
        cell("9007199254740993.0700")

        focus()
        self.keyboard.select_all()
        invalid = "SELECT :estimate_integer::integer;"
        clipboard.set_text(invalid, -1)
        self.keyboard.keys("ctrl+v")
        self.label(f"Ln 1, Col {len(invalid) + 1}")
        self.key_action("Estimate")
        self.field("Value for :estimate_integer", None, "ds-estimate-private-invalid")
        self.key_action("Estimate statement")
        self.wait("visible failed planner SQLSTATE 22P02", lambda n:
                  n.get_text_iface() and "22P02" in Atspi.Text.get_text(n, 0, 512))
        self.key_action("Results")
        cell("74041")
        cell("9007199254740993.0700")
        progress("Estimated exactly the selected, bound reader query, inspected its PostgreSQL scan and original SQL, "
                 "and retained both prior result cells after an independent 22P02 planning failure")

    def exercise_builder(self):
        self.key_action(f"{TABLE} · public · {PROFILE} / {os.environ['PGDATABASE']}")
        self.action("Query builder")
        self.action("Open in SQL editor")
        field = self.wait("generated SQL draft", lambda n: n.get_name().startswith("SQL editor query-2.sql")
                          and n.get_state_set().contains(Atspi.StateType.EDITABLE))
        self.label("No query results.")
        if not field.grab_focus():
            raise RuntimeError("Could not focus the generated SQL")
        self.keyboard.keys("ctrl+End")
        self.keyboard.enter(ctypes.create_string_buffer(b" "))
        self.action("Run all")
        grid = self.wait("read-only builder result", lambda n: n.get_name() == "Read-only result"
                         and n.get_role_name() in ("table", "tree table"))
        self.label("74041", grid)
        self.key_action("Close query-2.sql")
        self.key_action("Close editor")
        progress("Opened a query builder from Table Data and ran its editable SQL on an independent session")

    def history_dialog(self, name):
        return self.wait(name, lambda n: n.get_role_name() == "dialog" and n.get_name() == name)

    def close_private_editor(self):
        close = self.wait("active SQL tab close button", lambda n: (n.get_name() or "").startswith("Close query-")
                          and n.get_state_set().contains(Atspi.StateType.ENABLED))
        self.key_action(close.get_name())
        def closed_or_review(node):
            if node.get_role_name() == "dialog":
                return True
            return node.get_role_name() == "document web" and not any(
                (child.get_name() or "").startswith("SQL editor query-")
                and child.get_state_set().contains(Atspi.StateType.EDITABLE)
                for child in accessible_nodes(node))
        result = self.wait("confirmed saved tab close or close review", closed_or_review)
        if result.get_role_name() == "dialog":
            self.action("Close editor", result)

    def keep_private_draft(self, focus, clipboard):
        store = Path(os.environ["DATASTRATUM_STATE_DIR"]) / "private-drafts.sqlite"
        if store.exists():
            raise RuntimeError("The temporary SQL editor created a private draft before opt-in")
        focus()
        self.keyboard.select_all()
        clipboard.set_text(PRIVATE_SOURCE, -1)
        self.keyboard.keys("ctrl+v")
        self.key_action("Keep draft on this device…")
        self.wait("draft retention consent", lambda n: n.get_role_name() == "dialog")
        self.keyboard.keys("Escape")
        self.key_action("Keep draft on this device…")
        consent = self.wait("reopened draft retention consent", lambda n: n.get_role_name() == "dialog")
        if store.exists():
            raise RuntimeError("Dismissing draft consent retained a copy on disk")
        self.action("Keep draft", consent)
        self.label("Saved on this device")
        original_id, original_version = confirmed_draft(PRIVATE_SOURCE)
        focus()
        self.keyboard.select_all()
        clipboard.set_text(PRIVATE_EDIT, -1)
        self.keyboard.keys("ctrl+v")
        updated_id, updated_version = confirmed_draft(PRIVATE_EDIT)
        if updated_id != original_id or updated_version <= original_version:
            raise RuntimeError("Editing the opted-in tab did not advance its original draft")
        self.label("Saved on this device")
        self.close_private_editor()
        progress("Confirmed per-tab opt-in and automatic save of exact Unicode SQL, literals, comments and unfinished text")

    def reopen_private_draft(self, receipts, *, restarted):
        source = PRIVATE_RESUMED if restarted else PRIVATE_EDIT
        before_id, before_version = confirmed_draft(source)
        self.action("SQL")
        self.action("Private drafts")
        self.label("Saved SQL text")
        if restarted and (capture := os.environ.get("DATASTRATUM_DRAFTS_SCREENSHOT")):
            self.capture_window(capture)
        self.key_action("Open in SQL editor")
        def focus():
            field = self.wait("restored private SQL editor", lambda n: (n.get_name() or "").startswith("SQL editor query-")
                              and n.get_state_set().contains(Atspi.StateType.EDITABLE))
            if not field.grab_focus():
                raise RuntimeError("Could not focus the restored private draft")
        focus()
        self.label("No query results.")
        self.wait("idle transaction on the restored SQL editor", lambda n: n.get_name() == "Transaction · Idle"
                  and n.get_state_set().contains(Atspi.StateType.ENABLED))
        if self.copy_focused_sql() != source:
            raise RuntimeError("Restored editor text differs from the exact local private draft")
        self.keyboard.keys("ctrl+Home")
        self.open_editor_parameters()
        self.label("0 of 1 supplied")
        self.wait("unset private draft parameter", lambda n: (n.get_name() or "").startswith("Value for :amount")
                  and n.get_state_set().contains(Atspi.StateType.EDITABLE) and Atspi.Text.get_text(n, 0, 512) == "")
        self.action("Close Parameters")
        if not restarted:
            focus()
            self.keyboard.select_all()
            Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD).set_text(PRIVATE_RESUMED, -1)
            self.keyboard.keys("ctrl+v")
            after_id, after_version = confirmed_draft(PRIVATE_RESUMED)
            if before_id != after_id or after_version <= before_version:
                raise RuntimeError("Reopening a draft did not resume the same retained document")
            self.label("Saved on this device")
        self.close_private_editor()
        if restarted:
            self.action("SQL")
            self.action("Private drafts")
            self.key_action("Remove…")
            dialog = self.wait("remove draft review", lambda n: n.get_role_name() == "dialog")
            self.action("Remove draft", dialog)
            deadline = time.monotonic() + 8
            while True:
                with state_database("private-drafts.sqlite") as drafts:
                    if drafts.execute("SELECT count(*) FROM draft").fetchone() == (0,):
                        break
                if time.monotonic() > deadline:
                    raise RuntimeError("Removing the draft left its local copy on disk")
                time.sleep(.08)
        if sql_receipts() != receipts:
            raise RuntimeError("Opening, resuming, or removing the private SQL draft submitted SQL")
        self.action("Explorer")
        progress("Recovered the edited private draft after process restart and removed its confirmed copy" if restarted
                 else "Reopened the closed private draft as a fresh unsent editor and updated the original stored identity")

    def enable_history(self):
        self.action("SQL")
        self.action("Query history")
        self.label("Query history is off")
        self.action("Set up recording…")
        setup = self.history_dialog("Set up query history")
        self.wait("history retention selector", lambda n: n.get_name().startswith("Keep history for")
                  and n.get_role_name() == "combo box", setup)
        self.action("Turn on recording", setup)
        self.label("No recorded statements")
        with state_database("query-history.sqlite") as history:
            if history.execute("SELECT enabled, days FROM policy").fetchall() != [(1, 7)]:
                raise RuntimeError("Opt-in did not enable seven-day recording for this saved profile")
        self.action("Explorer")
        progress("Opted in to seven-day query history for the saved profile before running SQL")

    def verify_saved_history(self, receipts):
        if len(receipts) != 11 or sql_receipts() != receipts:
            raise RuntimeError("The original editor receipts did not survive disconnect and restart")
        with state_database("query-history.sqlite") as history:
            originals = history.execute("SELECT id, connection, revision, session FROM entry ORDER BY id").fetchall()
            if originals != [row[:4] for row in receipts]:
                raise RuntimeError("Archived statements do not match the original SQL operations and session owners")
            selected = history.execute(
                "SELECT e.id, t.body FROM entry e JOIN template t ON e.id=t.id "
                "WHERE e.scope='all' AND e.ordinal=1 AND e.statement_count=2 AND instr(t.body, ':memo')>0"
            ).fetchall()
        if len(selected) != 1:
            raise RuntimeError("Expected one reusable template for the bound two-statement run")
        entry_id, template = selected[0]
        original_editor = next(row[3] for row in receipts if row[0] == entry_id)
        keys = (":amount", ":memo", "$3", ":history_value_1")
        if not all(key in template for key in keys):
            raise RuntimeError("The saved template omitted an authored or generated parameter")

        state = Path(os.environ["DATASTRATUM_STATE_DIR"])
        markers = (b"9007199254740993.0700", b"ds-history-private-", b"scope-one", b"scope-three",
                   b"ds-estimate-private-", b"unselected-estimate-marker")
        for storage in ("activity.sqlite", "query-history.sqlite"):
            for suffix in ("", "-wal", "-journal", "-shm"):
                file = state / (storage + suffix)
                if not file.is_file():
                    continue
                content = file.read_bytes()
                if any(marker in content for marker in markers):
                    raise RuntimeError("A private fixture literal, binding or comment appeared in " + storage)

        self.action("SQL")
        self.action("Query history")
        listed = self.wait("restored history list", lambda n: n.get_name() == "History entries")
        for outcome in ("Failed", "Not run"):
            self.wait(outcome + " history receipt", lambda n: (n.get_name() or "").startswith("SELECT,")
                      and (", " + outcome + ", ") in n.get_name(), listed)

        def matches_receipt(node):
            name = (node.get_name() or "").lower()
            return name.startswith("select") and "completed" in name and "entire tab · 1 of 2" in name

        receipt = self.wait("original completed bound statement in restored history", matches_receipt, listed)
        if not receipt.grab_focus():
            raise RuntimeError("Could not focus the saved history receipt")
        self.keyboard.keys("Return")
        self.wait("saved SQL template", lambda n: n.get_name() == "Saved SQL template")
        details = self.wait("statement details", lambda n: n.get_name() == "Statement details")
        self.label(original_editor, details)
        self.label(":history_value_1")
        if screenshot := os.environ.get("DATASTRATUM_HISTORY_SCREENSHOT"):
            self.capture_window(screenshot)
        self.action("Open as SQL draft")
        draft = self.wait("fresh SQL history draft", lambda n: n.get_name().startswith("SQL editor query-1.sql")
                          and n.get_state_set().contains(Atspi.StateType.EDITABLE))
        self.label("No query results.")
        if not draft.grab_focus() or self.copy_focused_sql() != template:
            raise RuntimeError("The new editor did not contain the exact stored SQL template")
        self.keyboard.keys("ctrl+Home")
        self.open_editor_parameters()
        self.label("0 of 4 supplied")
        for key in keys:
            self.wait("empty history draft parameter " + key, lambda n: n.get_name().startswith("Value for " + key)
                      and n.get_state_set().contains(Atspi.StateType.EDITABLE) and Atspi.Text.get_text(n, 0, 512) == "")
        self.action("Close Parameters")
        if sql_receipts() != receipts:
            raise RuntimeError("Opening or inspecting a history draft submitted additional SQL")
        self.key_action("Close query-1.sql")
        self.key_action("Close editor")
        self.action("Query history")
        self.key_action("History settings")
        self.action("Clear history…", self.history_dialog("History settings"))
        self.action("Clear history", self.history_dialog("Clear this history?"))
        self.label("No recorded statements")
        self.key_action("History settings")
        settings = self.history_dialog("History settings")
        with state_database("query-history.sqlite") as history:
            if history.execute("SELECT enabled, days, (SELECT count(*) FROM entry) FROM policy").fetchall() != [(1, 7, 0)]:
                raise RuntimeError("Clear did not remove this revision's records while retaining its policy")
        self.action("Turn off recording…", settings)
        self.action("Turn off and clear history", self.history_dialog("Turn off query history?"))
        self.label("Query history is off")
        if sql_receipts() != receipts:
            raise RuntimeError("Clearing history changed the underlying audit")
        self.action("Explorer")
        progress("Restored all 11 receipts after restart, reopened the exact template with four empty inputs, "
                 "and cleared and disabled recording while preserving all SQL audit receipts")

    def disconnect_profile(self):
        self.edit_saved_profile(PROFILE)
        self.action("Disconnect")
        self.label("Session disconnected")
        self.action("Close connection setup")
        self.disconnected()

    def exercise(self, secret, collection):
        self.launch()
        self.action("New connection")
        self.action("PostgreSQL")
        self.wait("initial focus on Database host", lambda n: n.get_attributes().get("id") == "db-host"
                  and n.get_state_set().contains(Atspi.StateType.FOCUSED))
        self.field("Profile name", "profile-name", PROFILE)
        self.field("Database host", "db-host", os.environ["PGHOST"])
        self.field("Database", "db-name", os.environ["PGDATABASE"])
        self.field("Database user", "db-user", os.environ["PGUSER"])
        progress("Filled the new profile through the WebView accessibility tree")
        self.action("Enter password…")
        self.enter_secret(secret, device=collection is not None)
        if collection:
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
        if collection is None:
            self.filter_data()
            self.export_json()
            self.enable_history()
            self.exercise_sql()
            self.exercise_builder()
            receipts = sql_receipts()
            self.reopen_private_draft(receipts, restarted=False)
        self.disconnect_profile()
        self.stop()
        self.launch()
        self.edit_saved_profile(PROFILE)
        if collection:
            self.label("Credential stored on this device.")
            self.connect_and_open_table()
            self.disconnect_profile()
            progress("Reconnected after process restart using the saved device credential without re-entering a password")
        else:
            self.label("No credential attached to this target.")
            self.action("Enter password…")
            self.enter_secret(secret, device=False)
            secret[:] = bytes(len(secret))
            self.label("Credential status updated")
            self.action("Connect")
            self.label("Session connected")
            self.action("Close connection setup")
            self.verify_saved_history(receipts)
            self.reopen_private_draft(receipts, restarted=True)
            self.disconnect_profile()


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
