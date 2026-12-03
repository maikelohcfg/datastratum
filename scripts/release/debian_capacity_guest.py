"""Measure the real WebKitGTK app, including its rendering processes, via AT-SPI."""

from pathlib import Path
import importlib.util
import json
import os
import statistics
import subprocess
import sys
import time

spec = importlib.util.spec_from_file_location("profile_ui", "/input/profile-ui.py")
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)
sys.path.insert(0, "/input")
from scale_memory import ProcessMemory  # noqa: E402

SHARED = Path("/shared")
EXE = "/usr/bin/datastratum-desktop"


def rss(pid):
    sampler = ProcessMemory(pid, SHARED / "unused")
    values = []
    for _ in range(6):
        sampler._snapshot(time.monotonic(), proportional=True)
        values.append(sampler.samples[-1])
        time.sleep(0.25)
    if not all(s["webKit"] for s in values):
        raise RuntimeError("The sampler did not identify the renderer processes")
    return {
        "groupRssMedianKiB": round(statistics.median(s["rssKiB"] for s in values)),
        "completeGroupPssMedianKiB": (
            round(statistics.median(s["groupPssKiB"] for s in values))
            if all(s["groupPssKiB"] is not None for s in values)
            else None
        ),
        "pssProcesses": min(s["pssProcesses"] for s in values),
        "appRssMedianKiB": round(statistics.median(s["appKiB"] for s in values)),
        "webKitProcesses": max(s["webKit"] for s in values),
    }


def observe(stage):
    (SHARED / (stage + ".request")).touch()
    path = SHARED / (stage + ".count")
    deadline = time.monotonic() + 30
    while not path.exists():
        if time.monotonic() > deadline:
            raise RuntimeError(f"No independent PostgreSQL count for {stage}")
        time.sleep(0.05)
    return int(path.read_text())


def run():
    registration = ui.enable_accessibility()
    surface = ui.Surface(EXE)
    data = {
        "platform": Path("/etc/os-release")
        .read_text()
        .split('PRETTY_NAME="')[1]
        .split('"')[0],
        "architecture": subprocess.check_output(
            ["dpkg", "--print-architecture"], text=True
        ).strip(),
        "webkit": subprocess.check_output(
            ["dpkg-query", "-W", "-f=${Version}", "libwebkit2gtk-4.1-0"], text=True
        ),
        "guestLogicalCpus": len(os.sched_getaffinity(0)),
        "guestLoadAverageAtStart": os.getloadavg(),
        "idleSettleSeconds": 4,
    }

    def save():
        (SHARED / "metrics.json").write_text(json.dumps(data, indent=2) + "\n")

    try:
        for phase in ("firstLaunch", "relaunch"):
            started = time.monotonic()
            surface.launch()
            elapsed = round((time.monotonic() - started) * 1000)
            time.sleep(data["idleSettleSeconds"])
            data[phase] = {"readyMs": elapsed, **rss(surface.process.pid)}
            save()
            surface.stop()
            time.sleep(1)
        env = dict(
            os.environ,
            PGHOST="postgres.datastratum.test",
            PGPORT="5432",
            PGUSER="ds_benchmark_reader",
            PGDATABASE="postgres",
            PGSSLROOTCERT="/input/ca.crt",
        )
        surface.process = subprocess.Popen(
            [EXE, "--connect-env"],
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        surface.application = surface.wait(
            "connected workbench",
            lambda n: (
                n.get_role_name() == "application"
                and n.get_process_id() == surface.process.pid
            ),
        )
        surface.wait(
            "New SQL editor",
            lambda n: (
                n.get_name() == "New SQL editor"
                and n.get_n_actions() > 0
                and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
            ),
        )
        data["catalogConnections"] = observe("catalog")
        budget = "All 20 PostgreSQL SQL and Data tabs, shared by every open connection, are in use. Close one in any connection before opening another."

        def editor(i, panel=None):
            name = f"query-{i}.sql"
            widget = surface.wait(
                "editable " + name,
                lambda n: (
                    n.get_name().startswith("SQL editor " + name)
                    and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                ),
                panel,
            )
            if not widget.grab_focus():
                raise RuntimeError("Could not focus " + name)
            return widget

        workspace_tabs = surface.wait(
            "Workspace tabs", lambda n: n.get_name() == "Workspace tabs"
        )

        def panel_of(parent):
            while parent is not None:
                if (parent.get_attributes().get("id") or "").startswith("sql-panel-"):
                    return parent
                parent = parent.get_parent()
            return None

        def statement(i):
            return f"SELECT 'ds_capacity_{i:02d}'::text AS measured;"

        new_button = surface.wait(
            "New SQL editor",
            lambda n: n.get_name() == "New SQL editor" and n.get_n_actions() > 0,
            workspace_tabs,
        )

        def add_document(i):
            label = f"Close query-{i}.sql"

            def visible():
                workspace_tabs.clear_cache()
                count = workspace_tabs.get_child_count()
                for index in range(count - 1, max(-1, count - 6), -1):
                    child = workspace_tabs.get_child_at_index(index)
                    if any(n.get_name() == label for n in ui.accessible_nodes(child)):
                        return True
                return False

            # Monaco may focus a newly mounted editor while GTK is delivering
            # a keyboard action. An AT-SPI click may also time out after dispatch.
            # Check the named tab before every new attempt.
            for attempt in range(3):
                try:
                    if visible():
                        return True
                    if attempt == 1:
                        if not new_button.grab_focus():
                            continue
                        surface.keyboard.keys("space")
                    else:
                        new_button.do_action(0)
                except ui.GLib.Error:
                    pass
                deadline = time.monotonic() + 3
                while time.monotonic() < deadline:
                    try:
                        if visible():
                            return True
                    except ui.GLib.Error:
                        pass
                    time.sleep(0.08)
                if "--measure-earlier-build" in sys.argv and i > 20:
                    break
            marker = surface.wait(
                f"tab {i} or native capacity limit",
                lambda n: n.get_name() == label or ui.visible_text(n, budget),
            )
            return marker.get_name() == label

        count = 0
        for i in range(1, 52):
            if not add_document(i):
                break
            count = i
        data["openDocuments"] = count
        data["connectionsBeforeQueries"] = observe("drafts")
        data["documentsMemory"] = rss(surface.process.pid)
        save()
        print(
            f"Opened {count} documents; {data['connectionsBeforeQueries']} backend connections",
            flush=True,
        )
        if "--metadata-completion" in sys.argv:
            editor(count)
            source = "SELECT r. FROM public.capacity_fixture AS r"
            ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD).set_text(source, -1)
            surface.keyboard.keys("ctrl+v")
            surface.wait(
                "SQL available for completion",
                lambda n: (
                    n.get_name() == "Run all"
                    and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
            )
            editor(count)
            surface.keyboard.keys("Home")
            for _ in "SELECT r.":
                surface.keyboard.keys("Right")
            surface.keyboard.keys("ctrl+space")
            surface.wait(
                "server column suggestion",
                lambda n: (
                    "ds_capacity_column" in (n.get_name() or "")
                    or ui.visible_text(n, "ds_capacity_column")
                ),
            )
            surface.keyboard.keys("Return")
            if surface.copy_focused_sql() != source.replace(
                "r. ", 'r."ds_capacity_column" '
            ):
                raise RuntimeError(
                    "The accepted suggestion did not insert the exact quoted server column"
                )
            data["connectionsAfterCompletion"] = observe("completion")
            if data["connectionsAfterCompletion"] != data["catalogConnections"]:
                raise RuntimeError("Catalog suggestions opened a new SQL session")
            data["metadataCompletion"] = True
            surface.keyboard.keys("BackSpace")

        def enter(i):
            panel = panel_of(editor(i))
            clipboard = ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD)
            clipboard.set_text(statement(i), -1)
            surface.keyboard.keys("ctrl+v")
            surface.wait(
                f"accepted SQL paste in document {i}",
                lambda n: (
                    n.get_name() == "Run all"
                    and n.get_state_set().contains(ui.Atspi.StateType.ENABLED)
                ),
                panel,
            )
            data.setdefault("typedDocumentNumbers", []).append(i)
            data["typedDocuments"] = len(data["typedDocumentNumbers"])
            save()
            return panel

        def returned(i, panel):
            grid = surface.wait(
                f"result for query-{i}.sql",
                lambda n: (
                    n.get_name() == "Read-only result"
                    and n.get_role_name() in ("table", "tree table")
                ),
                panel,
            )
            surface.label(f"ds_capacity_{i:02d}", grid)

        modern = count == 51
        first = count if modern else 1
        for slot in range(20):
            i = first + slot
            if modern:
                if slot and not add_document(i):
                    raise RuntimeError(f"Could not create SQL document {i}")
            else:
                surface.action(f"query-{i}.sql", workspace_tabs)
            panel = enter(i)
            if not slot:
                data["connectionsAfterTyping"] = observe("typed")
                if data["connectionsAfterTyping"] != data["connectionsBeforeQueries"]:
                    raise RuntimeError("Typing SQL opened a database connection")
            surface.keyboard.keys("ctrl+Return")
            returned(i, panel)
            data["executedDocuments"] = slot + 1
            save()
            if (slot + 1) % 5 == 0:
                print(f"Returned expected native values in {slot + 1} tabs", flush=True)
        data["connectionsAfterQueries"] = observe("queries")
        data["activeMemory"] = rss(surface.process.pid)
        if data["connectionsAfterQueries"] != 21:
            raise RuntimeError(
                "The SQL editors and catalog did not hold 21 server connections"
            )
        if modern:
            refused = first + 20
            if not add_document(refused):
                raise RuntimeError(
                    "Could not open the unsent document used to check refusal"
                )
            data["peakOpenDocuments"] = refused
            panel = enter(refused)
            surface.keyboard.keys("ctrl+Return")
            surface.label(budget)
            data["connectionsAfterRefusal"] = observe("refused")
            if data["connectionsAfterRefusal"] != 21:
                raise RuntimeError(
                    "The refused query consumed an extra server connection"
                )
            surface.action(f"Close query-{first}.sql", workspace_tabs)
            surface.label("Close SQL editor?")
            surface.action("Close editor")
            data["connectionsAfterRelease"] = observe("released")
            editor(refused)
            surface.keyboard.keys("ctrl+Return")
            returned(refused, None)
            data["connectionsAfterRetry"] = observe("recovered")
            data["recoveredRefusedDocument"] = True
        surface.stop()
        data["connectionsAfterExit"] = observe("exit")
        if data["connectionsAfterExit"] != 0:
            raise RuntimeError("Fixture SQL sessions survived the desktop exit")
        data["fiftyOneOpenDocuments"] = count == 51
        data["blankDocumentsUsedOnlyCatalog"] = (
            data["connectionsBeforeQueries"] == data["catalogConnections"]
        )
        data["complete"] = True
        if "--measure-earlier-build" not in sys.argv and (
            count != 51
            or data["catalogConnections"] != 1
            or not data["blankDocumentsUsedOnlyCatalog"]
        ):
            raise RuntimeError(
                "The release target needs 51 usable documents with only the catalog connected before Run"
            )
    finally:
        save()
        surface.stop()
        surface.keyboard.close()
        del registration


if __name__ == "__main__":
    run()
