"""Read the approved two-server observation through the installed Debian workbench."""

import importlib.util
import os
from pathlib import Path
import re
import sys

spec = importlib.util.spec_from_file_location("transfer", "/input/transfer-base-ui.py")
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)
ui = transfer.ui


class Comparison(transfer.TransferSurface):
    def run_comparison(self):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile(
                "MySQL",
                "Reporting",
                "mysql.datastratum.test",
                "datastratum_fixture",
                "ds_compare",
                secret,
            )
            self.save_profile(
                "PostgreSQL",
                "Development",
                "postgres.datastratum.test",
                "postgres",
                "ds_reader",
                secret,
            )
        finally:
            secret[:] = bytes(len(secret))
        self.press("customers")
        self.label("100 rows shown")
        self.press("Compare with MySQL…")
        self.label("Review comparison")
        self.select(
            "Target connection", "Reporting", ("Reporting", "datastratum_fixture", "r1")
        )
        self.press(
            "Interpret target DATETIME(6) values as UTC. MySQL stores these values without a time zone."
        )
        self.press("Start comparison")
        self.wait_button("New comparison…")
        self.label("Differences by key")
        # WebKit can split a count from its adjacent label into separate AX text runs.
        # Read the actual rendered group and verify all four counts and union size.
        group = self.wait(
            "Complete comparison totals",
            lambda n: n.get_name() == "Complete comparison totals",
        )
        text = re.sub(r"[\s,\u202f\u2009]+", "", ui.text_runs(group)).lower()
        for field in [
            "2sourceonly",
            "4changed",
            "2targetonly",
            "99994equal",
            "100000rowsperside",
            "100002distinctkeys",
        ]:
            if field not in text:
                raise AssertionError(
                    "Missing count in the displayed customer comparison: " + field
                )
        print(
            "GTK verified all four counts, rows per side and distinct keys.", flush=True
        )
        self.press("17")
        for value in ["1000.17000001", "1000.17000002", "NULL", "Empty string"]:
            self.label(value)
        self.capture_window("/shared/comparison.png")
        self.press("Include equal fields")
        self.label("customer17@example.invalid")
        self.press("Next")
        self.press("7111")
        self.label("2024-01-05 22:31:00.000001")
        self.field("Find", None, "9007199254740993")
        self.press("9007199254740993")
        self.label("+1-555-0100000")
        self.press("Mapping & snapshots")
        self.label("Mapping and snapshot scope")
        print(
            "GTK inspected the exact decimal, SQL NULL, empty string, microsecond, "
            "64-bit key and seven-field mapping.",
            flush=True,
        )


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    surface = Comparison(sys.argv[1])
    try:
        surface.run_comparison()
    finally:
        surface.stop()
        surface.keyboard.close()
    state = Path(os.environ["DATASTRATUM_STATE_DIR"])
    assert state.is_dir()
    markers = [b"customer17@example.invalid", b"1000.17000002", b"+1-555-0100000"]
    for path in state.rglob("*"):
        if path.is_file():
            data = path.read_bytes()
            if any(marker in data for marker in markers):
                raise RuntimeError(
                    "Customer field evidence appeared in durable application state"
                )
    print(
        "Three inspected customer value markers were absent from the desktop state directory.",
        flush=True,
    )
