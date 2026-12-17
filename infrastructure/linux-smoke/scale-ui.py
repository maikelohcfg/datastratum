"""Drive the packaged Debian desktop against the disposable million-order PostgreSQL fixture."""

import ctypes
import importlib.util
from itertools import islice
import json
import os
from pathlib import Path
import subprocess
import sys
import time


module_spec = importlib.util.spec_from_file_location("profile_ui", Path(__file__).with_name("profile-ui.py"))
profile_ui = importlib.util.module_from_spec(module_spec)
sys.modules[module_spec.name] = profile_ui
module_spec.loader.exec_module(profile_ui)
from profile_ui import Atspi, GLib, Surface, accessible_nodes, enable_accessibility, progress, visible_text
from scale_memory import ProcessMemory
import scale_edits


CAPTURE = Path("/capture")
DESTINATION = CAPTURE / "orders.csv"


def sync(name):
    """The host acknowledges a checkpoint after observing it in PostgreSQL or local storage."""
    request = CAPTURE / (name + ".request")
    complete = CAPTURE / (name + ".ok")
    if complete.exists():
        raise RuntimeError("Stale acknowledgement for " + name)
    request.touch(exist_ok=False)
    progress("Requested " + name)
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        if complete.is_file():
            return
        time.sleep(.08)
    raise RuntimeError("Timed out waiting for host checkpoint " + name)


def exact_value(element, expected):
    for node in accessible_nodes(element):
        if node.get_name() == expected:
            return True
        text = node.get_text_iface()
        # WebKitGTK adds a line break for the CSS grid-cell block and U+FFFC
        # for its optional embedded "Follow relationship" button.
        if text is not None and Atspi.Text.get_text(node, 0, 1024) in (expected, expected + "\n", expected + "\n\ufffc"):
            return True
    return False


def describe_node(node):
    if node is None:
        return None
    text = node.get_text_iface()
    attrs = node.get_attributes() or {}
    description = {"role": node.get_role_name(), "name": (node.get_name() or "")[:110],
                   "text": Atspi.Text.get_text(node, 0, 110) if text is not None else "",
                   "attributes": {k: v for k, v in attrs.items()
                                  if k in ("id", "class", "rowindex", "colindex", "row-index", "col-index")}}
    if "TableCell" in node.get_interfaces():
        description["tableCellPosition"] = list(Atspi.TableCell.get_position(node))
    return description


def native_dialog(node):
    if node.get_role_name() not in ("dialog", "file chooser", "alert"):
        return False
    ancestor = node.get_parent()
    while ancestor is not None:
        if ancestor.get_role_name() == "document web":
            return False
        ancestor = ancestor.get_parent()
    return True


class ScaleSurface(Surface):
    def __init__(self, executable):
        super().__init__(executable)
        self.measurements = {}

    def launch(self):
        if os.environ.get("PGUSER") != "ds_scale_writer" or os.environ.get("PGDATABASE") != "ds_scale":
            raise RuntimeError("The scale check needs the disposable ds_scale writer and database")
        secret = bytearray(sys.stdin.buffer.readline(4097))
        if len(secret) < 2 or len(secret) > 4096 or secret[-1] != 10 or 0 in secret:
            raise RuntimeError("Expected a single fixture credential over stdin")
        inherit = (
            "HOME", "PATH", "LANG", "LC_ALL", "TZ", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS",
            "AT_SPI_BUS_ADDRESS", "GTK_MODULES", "GDK_BACKEND", "XDG_DATA_HOME", "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR", "LIBGL_ALWAYS_SOFTWARE", "WEBKIT_DISABLE_DMABUF_RENDERER",
            "DATASTRATUM_STATE_DIR", "PGHOST", "PGPORT", "PGDATABASE", "PGUSER", "PGSSLROOTCERT",
        )
        env = {key: os.environ[key] for key in inherit if key in os.environ}
        try:
            env["PGPASSWORD"] = secret[:-1].decode("ascii")
            self.process = subprocess.Popen([self.binary, "--connect-env"], env=env, stdin=subprocess.DEVNULL,
                                            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        finally:
            env.pop("PGPASSWORD", None)
            secret[:] = bytes(len(secret))

    def await_application(self):
        self.application = self.wait("packaged scale workbench", lambda n: n.get_role_name() == "application"
                                     and n.get_process_id() == self.process.pid)

    def timed(self, name, action, observe):
        if name in self.measurements:
            raise RuntimeError("Duplicate UI measurement " + name)
        started = time.monotonic_ns()
        action()
        result = observe()
        elapsed = (time.monotonic_ns() - started) / 1_000_000
        self.measurements[name] = round(elapsed, 2)
        progress(f"{name} observed after {elapsed:.1f} ms")
        return result

    def ready_button(self, name):
        control = self.wait("actionable " + name, lambda n: n.get_name() == name and n.get_n_actions() > 0
                            and n.get_state_set().contains(Atspi.StateType.ENABLED))
        index = next((i for i in range(control.get_n_actions())
                      if control.get_action_name(i).lower() in ("click", "press", "activate")), None)
        if index is None or not control.grab_focus():
            raise RuntimeError("Could not prepare the visible " + name + " control")

        def activate():
            if not control.do_action(index):
                raise RuntimeError("The visible " + name + " control could not be activated")
        return activate

    def grid(self):
        return self.wait("visible Table Data grid", lambda n: n.get_name() == "Table data"
                         and n.get_role_name() in ("table", "tree table"))

    def cell(self, row, column, expected):
        """Data coordinates exclude the header and the visual row-number gutter."""
        found = None

        def position_matches(node):
            if node is None or node.get_role_name() != "table cell":
                return False
            attrs = node.get_attributes()
            return attrs.get("rowindex") == str(row + 2) and attrs.get("colindex") == str(column + 2)

        def locate(grid):
            nonlocal found
            if grid.get_name() != "Table data" or grid.get_role_name() not in ("table", "tree table"):
                return False
            table = grid.get_table_iface()
            if table is not None and row + 1 < table.get_n_rows() and column + 1 < table.get_n_columns():
                node = table.get_accessible_at(row + 1, column + 1)
                if position_matches(node):
                    if not exact_value(node, expected):
                        return False
                    found = node
                    return True
            # The native table indexes only the virtual rows. WebKit's rowindex
            # and colindex attributes preserve each cell's logical position.
            for node in accessible_nodes(grid):
                if position_matches(node) and exact_value(node, expected):
                    found = node
                    return True
            return False

        try:
            self.wait(f"grid data row {row + 1}, column {column + 1}, value {expected}", locate)
        except RuntimeError:
            self.grid_diagnostics()
            raise
        return found

    def grid_diagnostics(self):
        # Only this disposable fixture's rendered grid and UI notices are inspected.
        # Do not include process environments or native credential fields.
        for node in accessible_nodes(self.application):
            try:
                if node.get_name() in ("Table data", "Table data, no matching rows"):
                    table = node.get_table_iface()
                    if table is not None:
                        rows, columns = table.get_n_rows(), table.get_n_columns()
                        sample = [[describe_node(table.get_accessible_at(r, c))
                                   for c in range(min(columns, 4))] for r in range(min(rows, 3))]
                        progress("GTK table coordinates " + json.dumps({"rows": rows, "columns": columns, "sample": sample}))
                    progress("GTK grid nodes " + json.dumps([describe_node(c) for c in islice(accessible_nodes(node), 25)]))
                elif node.get_role_name() in ("alert", "status bar") or "td-notice" in (node.get_attributes() or {}).get("class", ""):
                    progress("GTK notice " + json.dumps(describe_node(node)))
            except (GLib.Error, TypeError, ValueError) as error:
                progress("GTK grid diagnostic unavailable: " + str(error)[:160])

    def select_with_keys(self, label, keys):
        self.wait(label, lambda n: (n.get_name() or "").startswith(label)
                  and n.get_state_set().contains(Atspi.StateType.FOCUSABLE) and n.grab_focus())
        for key in keys:
            self.keyboard.keys(key)

    def start_export(self, replacing):
        if DESTINATION.is_file() != replacing:
            raise RuntimeError("Unexpected starting state for the CSV destination")
        self.action("Export…")
        setup = self.wait("table export setup", lambda n: n.get_role_name() == "dialog" and n.get_name() == "Export table")
        self.action("CSV", setup)
        for label in ("CSV", "Entire table"):
            self.wait("selected " + label, lambda n: (n.get_name() or "").startswith(label)
                      and n.get_state_set().contains(Atspi.StateType.CHECKED), setup)
        self.action("Choose destination…", setup)
        chooser = self.wait("native CSV destination picker", lambda n: n.get_name() == "Export table" and native_dialog(n))
        field = self.wait("suggested orders.csv", lambda n: n.get_state_set().contains(Atspi.StateType.EDITABLE)
                          and n.get_text_iface() is not None and Atspi.Text.get_text(n, 0, 512) == DESTINATION.name, chooser)
        if not field.grab_focus():
            raise RuntimeError("Could not focus the native CSV filename")
        self.keyboard.select_all()
        self.keyboard.enter(ctypes.create_string_buffer(os.fsencode(DESTINATION)))
        self.wait("entered CSV destination", lambda n: n.get_text_iface() is not None
                  and n.get_state_set().contains(Atspi.StateType.EDITABLE) and Atspi.Text.get_text(n, 0, 1024) == str(DESTINATION), chooser)
        self.action("Save", chooser)
        if replacing:
            replace = self.wait("GTK replacement confirmation", lambda n: n.get_name() == "Replace"
                                and n.get_role_name() in ("button", "push button")
                                and n.get_state_set().contains(Atspi.StateType.ENABLED)
                                and any(native_dialog(p) for p in self.ancestors(n)))
            if not replace.grab_focus():
                raise RuntimeError("Could not focus GTK’s replacement confirmation")
            self.keyboard.keys("space")
        # Reacquire the WebKit controls after GTK has granted this exact path.
        self.action("Start export")
        dock = self.jobs()
        self.label("Writing temporary file", dock)

    @staticmethod
    def ancestors(node):
        node = node.get_parent()
        while node is not None:
            yield node
            node = node.get_parent()

    def jobs(self):
        return self.wait("background export jobs", lambda n: n.get_name() == "Background jobs")

    def replacement_progress(self):
        prefix = json.loads((CAPTURE / "replacement-prefix.json").read_text())
        minimum = prefix["rows"]
        if not isinstance(minimum, int) or minimum < 1 or not isinstance(prefix["bytes"], int) or prefix["bytes"] < 1:
            raise RuntimeError("Expected a nonempty host-confirmed replacement CSV prefix")
        dock = self.jobs()
        self.label("Writing temporary file", dock)
        self.wait("active replacement cancellation control", lambda n: n.get_name() == "Cancel export"
                  and n.get_state_set().contains(Atspi.StateType.ENABLED), dock)
        observed = None

        def reached(term):
            nonlocal observed
            if term.get_role_name() not in ("description term", "term") or not exact_value(term, "Rows written"):
                return False
            group = term.get_parent()
            index = term.get_index_in_parent() + 1
            if group is None or index < 1 or index >= group.get_child_count():
                return False
            definition = group.get_child_at_index(index)
            if definition is None or definition.get_role_name() not in ("description value", "definition"):
                return False
            for node in accessible_nodes(definition):
                text = node.get_text_iface()
                for label in (node.get_name(), Atspi.Text.get_text(node, 0, 64) if text is not None else None):
                    rendered = (label or "").strip()
                    digits = rendered.replace(",", "")
                    if digits.isascii() and digits.isdecimal() and rendered in (digits, f"{int(digits):,}"):
                        observed = int(digits)
                        return observed >= minimum
            return False

        try:
            self.wait("the blocked replacement’s Rows written to reach the on-disk prefix", reached, dock)
        except RuntimeError as error:
            raise RuntimeError(f"The active dock showed {observed!r} rows written. "
                               f"The held replacement file already contained {minimum} complete rows.") from error
        return {"rowsWritten": observed, "partialRows": minimum, "partialBytes": prefix["bytes"]}

    def wait_for_publication(self):
        dock = self.jobs()
        deadline = time.monotonic() + 180
        while time.monotonic() < deadline and self.process.poll() is None:
            while GLib.MainContext.default().iteration(False):
                pass
            for node in accessible_nodes(dock):
                if visible_text(node, "File published"):
                    return
                if visible_text(node, "File write or export failed") or visible_text(node, "Publication unconfirmed"):
                    raise RuntimeError("The packaged export reported a publication failure")
            time.sleep(.1)
        raise RuntimeError("The packaged export did not confirm publication within 180 seconds")

    def focused_order(self, first_id, offset, grid):
        value = str(first_id + offset)
        return self.wait("focused order " + value, lambda n: n.get_role_name() == "table cell"
                         and n.get_state_set().contains(Atspi.StateType.FOCUSED)
                         and n.get_attributes().get("rowindex") == str(offset + 2)
                         and n.get_attributes().get("colindex") == "2" and exact_value(n, value), grid)

    def streaming_navigation(self, next_page):
        partials = list(CAPTURE.glob(".datastratum-*.partial"))
        if len(partials) != 1:
            raise RuntimeError("Expected one active writer for the unblocked page measurement")
        partial = partials[0]

        def growing(before, after, action):
            if (before.st_dev, before.st_ino) != (after.st_dev, after.st_ino) or after.st_size <= before.st_size:
                raise RuntimeError(f"The same CSV temporary file did not grow during {action} "
                                   f"({before.st_size} to {after.st_size} bytes)")
            return {"partialBytesBefore": before.st_size, "partialBytesAfter": after.st_size}

        def page_arrived():
            first = self.cell(0, 0, "101")
            return first, partial.stat()
        before_page = partial.stat()
        first, after_page = self.timed("next_page_during_active_export", next_page, page_arrived)
        page = growing(before_page, after_page, "the visible page transition")
        page.update(firstVisibleOrderId=101, actionToVisibleMs=self.measurements["next_page_during_active_export"])

        if not first.grab_focus():
            raise RuntimeError("Could not focus the first order for the active-writer scroll")
        grid = self.grid()
        bounds = grid.get_extents(Atspi.CoordType.SCREEN)
        origin = first.get_extents(Atspi.CoordType.SCREEN)
        if origin.height < 1 or bounds.height < 1:
            raise RuntimeError("The visible grid geometry was unavailable")
        # Move at least six times and beyond the last fully visible row. The
        # expanded jobs dock determines how many rows fit on this desktop.
        steps = max(6, (bounds.y + bounds.height - origin.y) // origin.height + 1)
        if steps >= 100:
            raise RuntimeError("The displayed grid geometry exceeds the native page size")

        def scroll():
            for _ in range(steps):
                self.keyboard.keys("Down")

        def scrolled():
            last = self.focused_order(101, steps, grid)
            return last, partial.stat()
        before_scroll = partial.stat()
        last, after_scroll = self.timed("keyboard_scroll_during_active_export", scroll, scrolled)
        moved = origin.y + steps * origin.height - last.get_extents(Atspi.CoordType.SCREEN).y
        if moved <= 0:
            raise RuntimeError("The focused order changed without scrolling the visible grid")
        keyboard = growing(before_scroll, after_scroll, "keyboard scrolling")
        keyboard.update(firstOrderId=101, focusedOrderId=101 + steps, downKeyPresses=steps, scrolledPixels=moved,
                        actionToVisibleMs=self.measurements["keyboard_scroll_during_active_export"])
        return {"page": page, "scroll": keyboard}

    def browse(self):
        self.timed("next_keyset_page_first_id_101", lambda: self.action("Next row page"), lambda: self.cell(0, 0, "101"))
        first = self.cell(0, 0, "101")
        if not first.grab_focus():
            raise RuntimeError("Could not focus the first order on page two")

        grid = self.grid()

        def scroll():
            for offset in range(0, 40, 10):
                for _ in range(10):
                    self.keyboard.keys("Down")
                if offset < 30:
                    self.focused_order(101, offset + 10, grid)

        self.timed("scroll_40_rows_by_keyboard", scroll, lambda: self.focused_order(101, 40, grid))
        self.timed("previous_keyset_page_first_id_1", lambda: self.action("Previous row page"), lambda: self.cell(0, 0, "1"))
        self.action("Filter")
        self.select_with_keys("Filter operator 1", ["Home", *(["Down"] * 5)])
        self.field("Filter value 1", None, "999996")

        def filtered():
            self.label("5 rows on this page")
            self.cell(0, 0, "999996")
            self.cell(4, 0, "1000000")
        self.timed("tail_filter_five_order_ids", lambda: self.action("Apply filter"), filtered)
        self.action("Sort")
        self.action("↓ Descending")

        def descending():
            self.cell(0, 0, "1000000")
            self.cell(4, 0, "999996")
        self.timed("sort_filtered_id_descending", lambda: self.action("Apply sort"), descending)
        fk = self.cell(0, 1, "100000")
        self.timed("follow_order_to_customer_100000", lambda: self.action("Follow relationship from customer_id", fk),
                   lambda: self.cell(0, 1, "Customer 100000"))
        self.cell(0, 0, "100000")
        self.label("1 row on this page")
        self.timed("return_to_source_order_1000000", lambda: self.action("Back to source table"),
                   lambda: self.cell(0, 0, "1000000"))
        self.action("Sort")
        self.action("Remove sort 1")
        self.action("Apply sort")
        self.cell(0, 0, "999996")
        self.action("Filter")
        self.action("Remove filter 1")
        self.action("Apply filter")
        self.cell(0, 0, "1")
        self.cell(1, 0, "2")

    def exercise_scale(self):
        open_orders = self.ready_button("orders")
        def first_page():
            self.cell(0, 0, "1")
            self.label("100 rows on this page")
        self.timed("open_orders_first_100", open_orders, first_page)
        self.start_export(replacing=False)
        sync("export-blocked")
        self.action("Collapse", self.jobs())
        self.browse()
        scale_edits.exercise(self, sync)
        self.action("Expand", self.jobs())
        self.label("Writing temporary file", self.jobs())
        active = {}
        next_page = self.ready_button("Next row page")

        def release_and_page():
            sync("release-export")
            active.update(self.streaming_navigation(next_page))
        self.timed("release_stream_to_published", release_and_page, self.wait_for_publication)
        self.start_export(replacing=True)
        sync("cancel-blocked")
        replacement = self.replacement_progress()
        self.timed("cancel_action_to_confirmed", lambda: self.action("Cancel export", self.jobs()),
                   lambda: self.label("Cancelled", self.jobs()))
        sync("cancelled")
        (CAPTURE / "ui-metrics.json").write_text(json.dumps({
            "unit": "ms", "clock": "monotonic", "measurements": self.measurements,
            "streamingPage": active["page"], "streamingScroll": active["scroll"],
            "replacementBeforeCancel": replacement,
            "timing": {
                "open_orders_first_100": "From activation of the already available Orders control to observing ID 1 and 100 rows on this page.",
                "next_page_during_active_export": "From activation of the prepared Next row page control to observing ID 101 and sampling the same growing CSV temporary file.",
                "keyboard_scroll_during_active_export": "From the first Down key to observing the correct focused order beyond the initial viewport and sampling the same growing file.",
                "release_stream_to_published": "From the host release request through the concurrent page transition to the desktop publication confirmation.",
                "other_measurements": "Include AT-SPI control discovery, input dispatch, and polling for the expected visible result. The 40-row keyboard scroll includes three intermediate focus observations.",
            },
        }, indent=2, allow_nan=False) + "\n")


def main():
    if len(sys.argv) != 2 or not Path(sys.argv[1]).is_file() or os.geteuid() == 0:
        raise RuntimeError("Run as the unprivileged smoke user with the extracted desktop executable")
    listener = enable_accessibility()
    surface = ScaleSurface(sys.argv[1])
    try:
        surface.launch()
        with ProcessMemory(surface.process.pid, CAPTURE / "memory.json"):
            surface.await_application()
            surface.exercise_scale()
    finally:
        surface.stop()
        surface.keyboard.close()
        listener.deregister("object:children-changed")
        listener.deregister("object:state-changed")


if __name__ == "__main__":
    main()
