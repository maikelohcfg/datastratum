import assert from "node:assert/strict";

// Only the untouched output pane starts small. A real batch or plan must
// recover room for its rows, controls and status without a manual drag.
export async function checkSqlRoom(page, ready) {
  const output = page.locator(".sql-results:visible, .tds-results:visible").first();
  await output.waitFor();
  if (ready) await output.locator(".sql-ready kbd").waitFor();
  const bounds = await output.evaluate(node => {
    const editor = [...document.querySelectorAll(".sql-editor-area")].find(el => el.clientHeight);
    const divider = node.querySelector("[role=separator]");
    return {
      editor: editor?.clientHeight, output: node.offsetHeight,
      stated: divider ? Number(divider.getAttribute("aria-valuenow")) : null,
      ready: Boolean(node.querySelector(".sql-ready")),
    };
  });
  assert.equal(bounds.ready, ready, JSON.stringify(bounds));
  if (ready) {
    assert.ok(bounds.editor > bounds.output && bounds.output <= 95, JSON.stringify(bounds));
    if (bounds.stated !== null) assert.ok(Math.abs(bounds.output - bounds.stated) <= 1, JSON.stringify(bounds));
  } else assert.ok(bounds.output > 96, JSON.stringify(bounds));
}
