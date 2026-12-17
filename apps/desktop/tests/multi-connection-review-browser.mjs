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
    const dev = explorer.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) });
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
    const local = explorer.getByRole("button", { name: /^local.sqlite3 Open/ });
    await local.waitFor();
    assert.equal(await local.getAttribute("aria-expanded"), "true", "opening a file reveals its tables");
    assert.equal(await strip.getByRole("tab").count(), 1, "opening a file does not create a document");
    assert.equal(await sql.getAttribute("aria-selected"), "true");
    await explorer.getByRole("button", { name: "Connection details", exact: true }).click();
    const file = strip.getByRole("tab", { name: /Connection.*local.sqlite3/ });
    await file.waitFor();
    const localKey = await page.evaluate(() => window.host.order.at(-1));
    await sql.click();
    const closeFile = page.getByRole("group", {name:"Document actions"}).getByRole("button", { name: "Close connection details", exact:true });
    assert.equal(await strip.getByRole("button").count(), 0, "Only tabs belong to the tab list");
    const [tabRect, closeRect] = await Promise.all([file.boundingBox(),closeFile.boundingBox()]);
    assert.ok(closeRect && tabRect && closeRect.x > tabRect.x && closeRect.x + closeRect.width <= tabRect.x + tabRect.width
      && closeRect.width >= 24 && closeRect.height >= 24, "The close button stays aligned with the file it closes");
    await closeFile.click();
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

    // Discovery can retire a catalog. A stale Connected badge and a Retry
    // button must not survive a confirmed close until the next timer tick.
    const prod = explorer.getByRole("button", { name: /^Orders prod/ });
    const mark = await page.evaluate(() => {
      const inner = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = async (cmd, args, options) => {
        if (cmd === "connection_databases" && args.sessionId === "session-prod") {
          await new Promise(resolve => { window.finishDiscovery = resolve; });
          window.host.spaces.get(window.host.order[1]).current = { state: "profile_closed", changed: false };
          throw "The catalog connection was lost.";
        }
        return inner(cmd, args, options);
      };
      return window.host.calls.length;
    });
    await prod.click();
    await page.waitForFunction(() => typeof window.finishDiscovery === "function");
    await sql.focus();
    await page.evaluate(() => window.finishDiscovery());
    await page.getByRole("status").filter({ hasText: "Orders prod / orders" }).filter({ hasText: "Reopen the saved profile" }).waitFor({timeout:5000});
    await prod.waitFor({state:"detached"});
    assert.equal(await explorer.getByRole("button", {name:"Retry",exact:true}).count(), 0);
    assert(await sql.evaluate(tab => document.activeElement === tab), "A late disconnect must leave focus in the other connection");
    assert.equal(await sql.getAttribute("aria-selected"), "true");
    const requests = await page.evaluate(n => window.host.calls.slice(n).filter(call =>
      call.cmd === "workbench_context" || call.cmd === "profile_connect").map(call =>
      [call.cmd, window.host.order.indexOf(call.key), call.args.retry]), mark);
    assert.deepEqual(requests, [["workbench_context", 1, false]]);
    // A lost root leaves a live child under its own workspace. A second
    // loss must offer cleanup with the last known label and no new reads.
    await dev.getByRole("button", { name: "reporting", exact: true }).click();
    await dev.getByRole("button", { name: "Disconnect database reporting" }).waitFor();
    const child = await page.evaluate(() => {
      const [root, , child] = window.host.order;
      window.host.spaces.get(root).current = { state: "profile_closed", changed: false };
      window.dispatchEvent(new Event("focus"));
      return child;
    });
    const sessions = explorer.getByRole("list", { name: "Database sessions" });
    const database = sessions.getByRole("button", { name: /^reporting Orders dev/ });
    await database.click();
    await sessions.getByRole("button", { name: "sales", exact: true }).click();
    await sessions.getByRole("button", { name: "items", exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.host.calls.filter(call => call.cmd === "schema_objects").at(-1).key), child);
    const loss = await page.evaluate(child => {
      window.host.spaces.get(child).current = { state: "profile_closed", changed: true };
      window.dispatchEvent(new Event("focus"));
      return window.host.calls.length;
    }, child);
    await sessions.getByRole("button", { name: "Close database session Orders dev / reporting" }).click();
    await page.getByRole("dialog", { name: "Close Orders dev / reporting?" }).getByRole("button", { name: "Close session" }).click();
    await sessions.waitFor({state:"detached"});
    assert.deepEqual(await page.evaluate(mark => window.host.calls.slice(mark).filter(call =>
      ["workspace_close", "profile_connect", "workspace_open_database", "schema_objects"].includes(call.cmd))
      .map(call => [call.cmd, call.key]), loss), [["workspace_close", child]]);
  } finally {
    await page.close();
  }
}
