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
        sampler._snapshot(time.monotonic())
        values.append(sampler.samples[-1])
        time.sleep(0.25)
    if not all(s["webKit"] for s in values):
        raise RuntimeError("The sampler did not identify the renderer processes")
    return {
        "groupRssMedianKiB": round(statistics.median(s["rssKiB"] for s in values)),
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
        budget = "Close an existing SQL or Data tab before opening another."
        count = 0
        for i in range(1, 52):
            surface.action("New SQL editor")
            marker = surface.wait(
                f"tab {i} or native capacity limit",
                lambda n: (
                    n.get_name() == f"Close query-{i}.sql" or ui.visible_text(n, budget)
                ),
            )
            if marker.get_name() != f"Close query-{i}.sql":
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
        for i in range(1, min(count, 20) + 1):
            name = f"query-{i}.sql"
            tab = surface.wait(
                "SQL tab " + name,
                lambda n: (
                    n.get_role_name() in ("page tab", "tab")
                    and n.get_name().endswith(name)
                ),
            )
            if not tab.do_action(0):
                raise RuntimeError("Could not select SQL tab")
            editor = surface.wait(
                "editable " + name,
                lambda n: (
                    n.get_name().startswith("SQL editor " + name)
                    and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
                ),
            )
            if not editor.grab_focus():
                raise RuntimeError("Could not focus Monaco")
            marker = f"ds_capacity_{i:02d}"
            clipboard = ui.Gtk.Clipboard.get(ui.Gdk.SELECTION_CLIPBOARD)
            clipboard.set_text(f"SELECT '{marker}'::text AS measured;", -1)
            surface.keyboard.keys("ctrl+v")
            surface.keyboard.keys("ctrl+Return")
            grid = surface.wait(
                "typed result",
                lambda n: (
                    n.get_name() == "Read-only result"
                    and n.get_role_name() in ("table", "tree table")
                ),
            )
            surface.label(marker, grid)
            data["executedDocuments"] = i
            save()
            if i % 5 == 0:
                print(f"Returned expected native values in {i} tabs", flush=True)
        data["connectionsAfterQueries"] = observe("queries")
        data["activeMemory"] = rss(surface.process.pid)
        if count < 20 or data["connectionsAfterQueries"] < 21:
            raise RuntimeError(
                "Twenty simultaneous native editor sessions were not demonstrated"
            )
        surface.stop()
        data["connectionsAfterExit"] = observe("exit")
        if data["connectionsAfterExit"] != 0:
            raise RuntimeError("Fixture SQL sessions survived the desktop exit")
        data["fiftyOneUsableDocuments"] = count == 51
        data["blankDocumentsUsedOnlyCatalog"] = (
            data["connectionsBeforeQueries"] == data["catalogConnections"]
        )
        data["complete"] = True
    finally:
        save()
        surface.stop()
        surface.keyboard.close()
        del registration


if __name__ == "__main__":
    run()
