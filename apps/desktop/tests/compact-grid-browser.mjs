import assert from "node:assert/strict";

export async function assertVisibleRows(clip, {
  rows = "tbody tr", header = "thead tr", minimum = 1,
} = {}) {
  // A viewport change re-lays out the grid over a few frames. Measure until
  // the condition holds or the layout has had time to settle.
  const measure = () => clip.evaluate((element, { rows, header }) => {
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
  const ready = geometry => geometry.headerVisible && geometry.visible >= minimum;
  let geometry = await measure();
  for (const deadline = Date.now() + 2000; !ready(geometry) && Date.now() < deadline;) {
    await clip.page().waitForTimeout(50);
    geometry = await measure();
  }
  assert.ok(geometry.headerVisible && geometry.visible >= minimum, "The grid needs its header and " + minimum +
    " fully visible row(s): " + JSON.stringify(geometry));
}
