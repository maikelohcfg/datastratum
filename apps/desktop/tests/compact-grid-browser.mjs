import assert from "node:assert/strict";

// Complete both focus moves in one frame so a late tab callback cannot
// accidentally pass on a fast machine.
export async function assertCatalogFocus(tab, row) {
  await tab.focus();
  const kept = await row.evaluate(async target => {
    const active = document.activeElement;
    if (active?.getAttribute("role") !== "tab") return false;
    active.click();
    target.focus({preventScroll:true});
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return document.activeElement === target;
  });
  assert.ok(kept, "Tab activation must not pull focus back from the catalog row");
}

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

// Exercise presentation-only navigation through the same entry point in each engine.
export async function assertColumnLookup(page, name) {
  const open=page.getByRole("button", {name:"Grid layout…", exact:true});
  await page.waitForFunction(() => {
    const field = [...document.querySelectorAll(".table-grid-toolbar input")].find(el => el.getBoundingClientRect().width);
    if (!field) return false;
    const r=field.getBoundingClientRect();
    return field === document.elementFromPoint(r.left+r.width/2,r.top+r.height/2);
  });
  assert.ok(await open.evaluate(el=>parseFloat(getComputedStyle(el).borderTopWidth)>0));
  await open.click();
  const dialog = page.getByRole("dialog", {name:"Grid layout", exact:true});
  await dialog.getByLabel("Find loaded columns").fill(name);
  assert.ok(await dialog.evaluate(element => element.scrollWidth <= element.clientWidth + 1));
  assert.ok(await dialog.getByRole("checkbox").first().evaluate(el=>{
    const r=el.getBoundingClientRect();
    return r.width>=12 && r.width<=20 && r.height>=12 && r.height<=20;
  }));
  await dialog.getByRole("button", {name:"Jump to " + name, exact:true}).click();
  await dialog.waitFor({state:"hidden"});
  await page.waitForFunction(field => {
    const cell = document.activeElement?.closest('[role=gridcell]');
    const index = cell?.getAttribute("aria-colindex");
    return index && cell.closest('[role=grid]')?.querySelector('.grid-column-heading[aria-colindex="' + index + '"]')?.getAttribute("aria-label") === field;
  }, name);
}
