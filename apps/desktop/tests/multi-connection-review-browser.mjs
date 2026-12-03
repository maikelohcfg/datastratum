import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

// Independent review of the connection strip: what a hidden pane may still do. Uses the
// synthetic host of the multi-connection group, which refuses a session presented
// through another workspace's key.
export async function verifyMultiConnectionReview(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  const modifier = process.platform === "darwin" ? "Meta" : "Control";
  const failures = [];
  try {
    await page.addInitScript(multiHost);
    await page.goto(origin);
    const strip = page.getByRole("tablist", { name: "Open connections" });
    const visible = page.locator(".connection-pane:not([hidden])");
    await strip.getByRole("tab", { name: /PostgreSQL Orders dev development Connected/ }).waitFor();
    const [dev] = await page.evaluate(() => window.host.order);

    // A local file beside the development connection.
    await visible.getByRole("button", { name: "New connection", exact: true }).click();
    await page.waitForFunction(() => window.host.order.length === 2);
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "SQLite", exact: true }).click();
    await dialog.getByRole("button", { name: "Choose file…", exact: true }).click();
    await dialog.getByRole("button", { name: "Open database", exact: true }).click();
    await strip.getByRole("tab", { name: /SQLite local\.sqlite3 Read only Open/ }).waitFor();

    // 1. A disconnect that does not confirm, answered after the person switched connections.
    //    The file's pane must keep describing the file, not adopt the connection on screen.
    await page.evaluate(() => {
      const inner = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = (cmd, args, options) => cmd !== "sqlite_file_disconnect" ? inner(cmd, args, options)
        : new Promise((_, reject) => { window.failDisconnect = () => reject("The file session did not confirm that it closed."); });
    });
    await visible.getByRole("button", { name: "Disconnect", exact: true }).click();
    await page.waitForFunction(() => typeof window.failDisconnect === "function");
    await strip.getByRole("tab", { name: /Orders dev/ }).click();
    await visible.getByRole("button", { name: "orders_dev", exact: true }).waitFor();
    const before = await page.evaluate(() => window.host.calls.length);
    await page.evaluate(() => window.failDisconnect());
    await page.waitForFunction(n => window.host.calls.slice(n).some(c => c.cmd === "workbench_context"), before);
    await page.waitForTimeout(300);
    const [, local] = await page.evaluate(() => window.host.order);
    const reads = await page.evaluate(n => window.host.calls.slice(n).filter(c => c.cmd === "workbench_context").map(c => c.key), before);
    if (reads.some(key => key !== local)) failures.push("the file pane's fallback status read named the connection on screen instead of its own workspace");
    const crossed = await page.evaluate(([n, key]) => window.host.calls.slice(n).filter(c => c.key === key && c.args.sessionId === "session-0").map(c => c.cmd), [before, local]);
    if (crossed.length) failures.push("the file pane then sent " + crossed.join(", ") + " for the development session through the file's workspace");
    // The host refuses that command, and the pane re-reads its own workspace: it must end as the file.
    assert.equal(await strip.getByRole("tab", { name: /Orders dev/ }).count(), 1);
    await strip.getByRole("tab", { name: /SQLite local\.sqlite3/ }).waitFor();

    // 2. A third connection on screen. The command palette shortcut belongs to it, not to a hidden pane.
    await page.evaluate(() => { window.host.next = { state: "connected", target: window.host.target(2, "production", "Orders prod") }; });
    await page.getByRole("button", { name: "Open another connection" }).click();
    await strip.getByRole("tab", { name: /PostgreSQL Orders prod production Connected/ }).waitFor();
    await visible.getByRole("button", { name: "orders_prod", exact: true }).waitFor();
    await page.keyboard.press(modifier + "+k");
    await page.waitForTimeout(300);
    const palettes = await page.evaluate(() => [...document.querySelectorAll("dialog.command-palette[open]")]
      .map(d => d.closest(".connection-pane")?.id ?? "outside"));
    const prodPane = await visible.getAttribute("id");
    if (!palettes.includes(prodPane)) failures.push("the palette shortcut did not open the palette of the connection on screen (open in: " + (palettes.join(", ") || "none") + ")");
    if (palettes.some(id => id !== prodPane)) failures.push("the palette shortcut opened a palette inside a hidden pane (" + palettes.filter(id => id !== prodPane).join(", ") + "; development is connection-pane-" + dev + ")");

    assert.deepEqual(failures, []);
  } finally {
    await page.close();
  }
}
