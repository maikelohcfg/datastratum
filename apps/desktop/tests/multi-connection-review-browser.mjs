import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

export async function verifyMultiConnectionReview(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  const explorer = page.getByRole("complementary", { name: "Explorer" });
  const strip = page.getByRole("tablist", { name: "Workspace documents" });
  const visible = page.locator(".connection-pane:not([hidden])");
  const modifier = process.platform === "darwin" ? "Meta" : "Control";
  try {
    await page.addInitScript(multiHost);
    await page.goto(origin);
    await explorer.getByRole("button", { name: /^Orders dev/ }).click();
    const dev = explorer.locator(":scope > ul > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) });
    await dev.getByRole("button", { name: "orders", exact: true }).click();
    await dev.getByRole("button", { name: "New SQL editor", exact: true }).click();
    const sql = strip.getByRole("tab", { name: /query-1.sql.*Orders dev/ });
    await sql.waitFor();
    const [devKey] = await page.evaluate(() => window.host.order);

    await explorer.getByRole("button", { name: "New connection" }).click();
    const setup = page.getByRole("dialog");
    await setup.getByRole("button", { name: "SQLite", exact: true }).click();
    await setup.getByRole("button", { name: "Choose file…", exact: true }).click();
    await setup.getByRole("button", { name: "Open database", exact: true }).click();
    await explorer.getByRole("button", { name: /^local.sqlite3 Open/ }).click();
    assert.equal(await strip.getByRole("tab").count(), 1, "opening a file does not create a document");
    assert.equal(await sql.getAttribute("aria-selected"), "true");
    await explorer.getByRole("button", { name: "Connection details", exact: true }).click();
    const file = strip.getByRole("tab", { name: /Connection.*local.sqlite3/ });
    await file.waitFor();
    const localKey = await page.evaluate(() => window.host.order.at(-1));
    await sql.click();
    await strip.getByRole("button", { name: "Close connection details", exact:true }).click();
    await file.waitFor({state:"detached"});
    assert.equal(await sql.getAttribute("aria-selected"),"true");
    assert.equal(await page.evaluate(()=>window.host.calls.filter(call=>call.cmd==="workspace_close" || call.cmd==="sqlite_file_disconnect").length),0);
    await explorer.getByRole("button", { name: "Connection details", exact: true }).click();
    await file.waitFor();

    await page.evaluate(() => {
      const inner = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = (cmd, args, options) => cmd !== "sqlite_file_disconnect" ? inner(cmd, args, options)
        : new Promise((_, reject) => { window.failDisconnect = () => reject("The file session did not confirm that it closed."); });
    });
    await visible.getByRole("button", { name: "Disconnect", exact: true }).click();
    await page.waitForFunction(() => typeof window.failDisconnect === "function");
    await sql.click();
    const before = await page.evaluate(() => window.host.calls.length);
    await page.evaluate(() => window.failDisconnect());
    await page.waitForFunction(n => window.host.calls.slice(n).some(call => call.cmd === "workbench_context"), before);
    const reads = await page.evaluate(n => window.host.calls.slice(n).filter(call => call.cmd === "workbench_context").map(call => call.key), before);
    assert.deepEqual(reads, [localKey], "an asynchronous file check stays on the file's workspace");
    assert.equal(await sql.getAttribute("aria-selected"), "true");
    await file.waitFor();

    await page.keyboard.press(modifier + "+k");
    await visible.getByRole("dialog", { name: "Command palette" }).waitFor();
    assert.deepEqual(await page.locator("dialog.command-palette[open]").evaluateAll(list => list.map(dialog => dialog.closest(".connection-pane")?.id)),
      ["workspace-pane-" + devKey]);
    await page.keyboard.press("Escape");

    await page.evaluate(() => { window.host.waitClose = true; window.host.failClose = true; });
    await explorer.getByRole("button", { name: "Close local.sqlite3" }).click();
    await page.getByRole("dialog", { name: "Disconnect local.sqlite3?" }).getByRole("button", { name: "Keep editing" }).click();
    await file.waitFor();
    await explorer.getByRole("button", { name: "Close local.sqlite3" }).click();
    await page.getByRole("dialog", { name: "Disconnect local.sqlite3?" }).getByRole("button", { name: "Disconnect" }).click();
    await page.getByRole("status").filter({ hasText: "did not confirm that it closed" }).waitFor();
    await file.waitFor();
    await page.getByRole("status").filter({ hasText: "not every session confirmed" }).waitFor();
    await file.waitFor({ state: "detached" });
    assert.equal(await sql.getAttribute("aria-selected"), "true");
    const closes = await page.evaluate(() => window.host.calls.filter(call => call.cmd === "workspace_close").map(call => call.key));
    assert.deepEqual(closes, [localKey, localKey]);
  } finally {
    await page.close();
  }
}
