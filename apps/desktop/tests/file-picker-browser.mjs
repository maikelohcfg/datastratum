import assert from "node:assert/strict";

// Move focus as soon as the selected file is ready, before the next frame.
// The picker must not reclaim it after the operator starts choosing access.
export async function checkPickerFocus(page, pick) {
  const open = page.getByRole("button", {name:"Open database", exact:true});
  assert(await open.isDisabled());
  await open.evaluate(button => {
    const observer = new MutationObserver(() => {
      if (button.disabled) return;
      observer.disconnect();
      const input = button.closest("dialog").querySelector('input[aria-label="Read and write"]');
      input.focus();
      window.accessFocusedAfterPick = document.activeElement === input;
    });
    observer.observe(button, {attributes:true, attributeFilter:["disabled"]});
  });
  await pick();
  const write = page.getByRole("radio", {name:"Read and write", exact:true});
  await write.waitFor();
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert(await page.evaluate(() => window.accessFocusedAfterPick), "Could not focus the access control when the picker returned");
  assert(await write.evaluate(node => document.activeElement === node), "The picker stole focus from the access control");
  assert(!await write.isChecked());
}
