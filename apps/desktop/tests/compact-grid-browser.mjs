import assert from "node:assert/strict";

export async function assertVisibleRows(clip, {
  rows = "tbody tr", header = "thead tr", minimum = 1,
} = {}) {
  const geometry = await clip.evaluate((element, { rows, header }) => {
    const bounds = element.getBoundingClientRect();
    let top = Math.max(0, bounds.top + element.clientTop);
    let bottom = Math.min(innerHeight, bounds.top + element.clientTop + element.clientHeight);
    for (let parent = element.parentElement; parent; parent = parent.parentElement) {
      if (getComputedStyle(parent).overflowY === "visible") continue;
      const outer = parent.getBoundingClientRect();
      top = Math.max(top, outer.top + parent.clientTop);
      bottom = Math.min(bottom, outer.top + parent.clientTop + parent.clientHeight);
    }
    const headingElement = header ? element.querySelector(header) : null;
    const sticky = headingElement?.querySelector("th") ?? headingElement;
    const heading = headingElement?.getBoundingClientRect();
    const rowTop = Math.max(top, heading?.bottom ?? top);
    const visible = [...element.querySelectorAll(rows)].map(row => row.getBoundingClientRect()).filter(row =>
      row.height > 0 && row.top >= rowTop - 1 && row.bottom <= bottom + 1).length;
    return { top, rowTop, bottom, visible, headerVisible: !header || !!heading && !!sticky &&
      getComputedStyle(sticky).position === "sticky" && heading.top >= top - 1 && heading.bottom < bottom };
  }, { rows, header });
  assert.ok(geometry.headerVisible && geometry.visible >= minimum, "The grid needs its header and " + minimum +
    " fully visible row(s): " + JSON.stringify(geometry));
}
