"""Exercise private fixture creation in the installed desktop and its native file chooser."""

import importlib.util
import os
from pathlib import Path
import sys

spec = importlib.util.spec_from_file_location("transfer", "/input/customer-transfer-ui.py")
transfer = importlib.util.module_from_spec(spec)
spec.loader.exec_module(transfer)
ui = transfer.ui


class PrivateFixture(transfer.TransferSurface):
    def choose_file(self):
        self.key_action("Choose destination…")
        chooser = self.wait(
            "the native SQLite destination dialog",
            lambda n: n.get_name() == "Choose new SQLite database location"
            and n.get_role_name() in ("file chooser", "dialog"),
        )
        parent = chooser.get_parent()
        while parent:
            if parent.get_role_name() == "document web":
                raise RuntimeError("Expected the GTK file chooser")
            parent = parent.get_parent()
        self.keyboard.keys("ctrl+l")
        field = self.wait(
            "the focused destination field",
            lambda n: n.get_role_name() in ("entry", "text")
            and n.get_state_set().contains(ui.Atspi.StateType.EDITABLE)
            and n.get_state_set().contains(ui.Atspi.StateType.FOCUSED),
            chooser,
        )
        path = "/shared/reviewed.sqlite"
        assert not Path(path).exists()
        assert field.set_text_contents(path)
        self.wait(
            "the selected test destination",
            lambda n: n.get_text_iface() is not None and ui.Atspi.Text.get_text(n, 0, 1024) == path,
            chooser,
        )
        self.action("Choose location", chooser)
        self.label("reviewed.sqlite")

    def exercise(self, collection):
        self.launch()
        secret = bytearray(os.environ.pop("PGPASSWORD").encode())
        try:
            self.save_profile(
                "PostgreSQL", "Development", "postgres.datastratum.test", "postgres",
                "ds_shell_reader", secret,
            )
        finally:
            secret[:] = bytes(len(secret))
        self.open_database_tree("Development", "postgres")
        self.expand_explorer_branch("Database tools")
        self.press("Database overview")
        self.press("Create private fixture…")
        self.press("Create device key…")
        self.field("Key label", None, "Support fixtures")
        self.press("Create key")
        # The PostgreSQL credential was session-only. The one new, opaque item
        # in this freshly unlocked collection belongs to the selected fixture key.
        self.wait(
            "new Secret Service item",
            lambda node: node.get_role_name() == "application"
            and len(ui.collection_property(collection, "Items")) == 1,
        )
        ui.progress("Confirmed the fixture key's native Secret Service entry")
        self.choose_file()
        ui.progress("Selected the unused SQLite destination through GTK")
        self.press("Preview transformed rows")
        self.label("Transformed preview")
        self.label("Customers · 6")
        self.press("Orders · 12")
        parent = self.wait(
            "the transformed order's parent",
            lambda n: n.get_role_name() in ("button", "push button")
            and (n.get_name() or "").startswith("Inspect parent customer "),
        )
        self.press(parent.get_name())
        self.label("Generated email")
        self.press("Create SQLite file…")
        self.label("Create local SQLite fixture?")
        self.press("Cancel")
        ui.progress("Inspected the transformed parent and cancelled the first confirmation")
        assert not Path("/shared/reviewed.sqlite").exists()
        self.press("Create SQLite file…")
        self.press("Create fixture")
        self.wait_button("Verify selected file")
        self.press("Verify selected file")
        self.label("Verification receipt")
        self.label("All 12 child keys resolve · 0 orphan orders")
        self.label("ok · foreign_key_check returned 0 rows")
        self.capture_window("/shared/fixture.png")
        print(
            "The installed app used its native vault and file picker, showed six customers "
            "and twelve linked orders, preserved the selected parent link, cancelled one "
            "confirmation and verified the published database through a fresh read.",
            flush=True,
        )


if __name__ == "__main__":
    listener = ui.enable_accessibility()
    collection = ui.start_private_keyring()
    surface = PrivateFixture(sys.argv[1])
    try:
        surface.exercise(collection)
    finally:
        surface.stop()
        surface.keyboard.close()
