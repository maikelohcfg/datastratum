"""Exercise reviewed edits on the packaged workbench while the host owns a competing connection."""

from profile_ui import Atspi, accessible_nodes


def dialog(surface, title):
    return surface.wait(title, lambda node: node.get_role_name() == "dialog" and node.get_name() == title)


def stage_refund(surface, order_id, original):
    identity = surface.cell(order_id - 1, 0, str(order_id))
    if not identity.grab_focus():
        raise RuntimeError(f"Could not focus order {order_id} in the Data grid")
    surface.keyboard.keys("F2")
    form = dialog(surface, "Edit row")
    surface.label(f"public.orders · id = {order_id}", form)
    selector = surface.wait("status input mode", lambda node: (node.get_name() or "").startswith("Input mode for status")
                            and node.get_role_name() == "combo box", form)
    if not selector.grab_focus():
        raise RuntimeError("Could not focus the status input mode")
    surface.keyboard.keys("v")  # Select Value in the closed HTML select.
    surface.wait(f"original status {original}", lambda node: (node.get_name() or "").startswith("status value")
                 and node.get_state_set().contains(Atspi.StateType.EDITABLE)
                 and Atspi.Text.get_text(node, 0, 64) == original, form)
    surface.field("status value", None, "refunded")
    surface.action("Stage update", form)
    surface.wait(f"staged order {order_id}", lambda node: node.get_name() == f"Edit staged update id = {order_id}")


def review_refunds(surface, second_original):
    surface.action("Review changes")
    review = dialog(surface, "Review staged changes")
    surface.label("2 operations in one PostgreSQL transaction", review)
    for order_id, original in ((1, "paid"), (2, second_original)):
        surface.key_action(f"{order_id} · Update · id = {order_id}")
        panel = surface.wait(f"reviewed operation {order_id}", lambda node: node.get_name() == f"Operation {order_id}", review)
        surface.label(f"status · {original} → refunded", panel)
        surface.label('UPDATE ONLY "public"."orders"', panel)
        surface.label("Bound parameters", panel)
        surface.label("original xmin", panel)
    return review


def comparison_row(table, index, values):
    """Read exact text by column, so the database value and proposed value cannot be interchanged."""
    for column, value in enumerate(values):
        cell = table.get_accessible_at(index, column)
        if cell is None or not any(node.get_name() == value or
                                   (node.get_text_iface() and Atspi.Text.get_text(node, 0, 128) in (value, value + "\n"))
                                   for node in accessible_nodes(cell)):
            return False
    return True


def checked_conflict_table(node):
    if node.get_role_name() != "table":
        return False
    table = node.get_table_iface()
    if table is None or table.get_n_columns() != 4:
        return False
    return (comparison_row(table, 0, ("Field", "Original", "Current database", "Staged"))
            and any(comparison_row(table, index, ("status", "shipped", "open", "refunded"))
                    for index in range(1, table.get_n_rows())))


def exercise(surface, sync):
    stage_refund(surface, 1, "paid")
    stage_refund(surface, 2, "shipped")
    review = review_refunds(surface, "shipped")
    sync("staged")
    surface.timed("conflicting_apply", lambda: surface.action("Apply 2 changes", review),
                  lambda: surface.label("PostgreSQL rolled back the group. Your edits remain staged."))
    sync("rolled-back")

    surface.action("Resolve conflict")
    conflict = dialog(surface, "Resolve changed row")
    surface.label("public.orders · id = 2", conflict)
    surface.label("Expected one affected row, PostgreSQL reported 0. The group rolled back.", conflict)
    surface.wait("status comparison: shipped, open, refunded", checked_conflict_table, conflict)
    surface.capture_window("/capture/conflict.png")
    surface.key_action("Rebase draft")
    review = review_refunds(surface, "open")
    surface.timed("rebased_apply", lambda: surface.action("Apply 2 changes", review),
                  lambda: surface.label("Committed · 1 + 1 affected rows"))
    surface.label("No staged changes.")
    sync("committed")
