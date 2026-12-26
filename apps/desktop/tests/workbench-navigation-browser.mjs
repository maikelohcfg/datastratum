import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

function navigationHost() {
  const host = window.__TAURI_INTERNALS__;
  const invoke = host.invoke;
  const callbacks = new Map();
  const listeners = new Map();
  let next = 0;
  host.transformCallback = callback => {
    const id = ++next;
    callbacks.set(id, callback);
    return id;
  };
  window.mockMenu = command => listeners.get("workbench-menu")?.({ payload: command });
  window.mockTransferPhase = "running";
  host.invoke = async (cmd, args, options) => {
    if (cmd === "plugin:event|listen") {
      listeners.set(args.event, callbacks.get(args.handler));
      return args.handler;
    }
    if (cmd === "export_list") return [];
    if (cmd === "data_movement_history") return args.mode === "copy" ? [{
      mode: "copy", source: "Orders dev", destination: "Orders prod", startedAtMs: Date.UTC(2026, 11, 16),
      receipt: { id: "transfer-fixture", phase: window.mockTransferPhase, rowsCommitted: "4", rowsVerified: "0",
        stepsCommitted: 1, stepsVerified: 0, message: "Local receipt" },
    }] : [];
    return invoke(cmd, args, options);
  };
}

export async function verifyWorkbenchNavigation(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 900, height: 650 } });
  watch(page);
  const button = (parent, name) => parent.getByRole("button", { name, exact: true });
  const rail = page.getByRole("navigation", { name: "Workbench areas" });
  const content = page.getByRole("tablist", { name: "Workspace documents" });
  const activity = page.getByRole("complementary", { name: "Activity navigation" });
  const explorer = page.getByRole("complementary", { name: "Explorer" });
  const sql = page.getByRole("complementary", { name: "SQL navigation" });
  const home = page.getByRole("region", { name: "Connected Home" });
  try {
    await page.addInitScript({ content: `(${multiHost.toString()})();(${navigationHost.toString()})();` });
    await page.goto(origin);
    await home.getByRole("heading", { name: "Connected to orders" }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Toggle results panel" }).count(), 0);
    await button(explorer, "Transfer data…").waitFor();
    const utilities = ["Open workspace…", "Saved schema snapshots", "Join DuckDB & Parquet", "Export formatters", "AI integrations"];
    for (const label of ["Background jobs", ...utilities]) assert.equal(await button(explorer, label).count(), 0);
    assert.equal(await explorer.getByRole("heading", { name: "Workspace", exact: true }).count(), 0);
    await button(page, "Find a command").click();
    const palette = page.getByRole("dialog", { name: "Command palette" });
    for (const label of utilities) await button(palette, label).waitFor();
    await page.keyboard.press("Escape");
    await button(home, "Browse tables").click();
    await explorer.getByRole("button", { name: "items", exact: true }).waitFor();
    await button(rail, "SQL").click();
    await sql.getByText("No SQL editors open.").waitFor();
    assert.equal(await content.getByRole("tab").count(), 0);
    await button(sql, "New SQL").click();
    await sql.getByRole("region", { name: "Orders dev / orders" }).getByRole("button", { name: "query-1.sql" }).waitFor();
    assert.equal(await page.evaluate(() => window.host.calls.some(({ cmd }) => cmd === "editor_start")), false);
    await page.evaluate(() => window.mockMenu("transfer"));
    await content.getByRole("tab", { name: "Transfer data", selected: true }).waitFor();
    const transfer = page.getByRole("region", { name: "Transfer data", exact: true });
    await transfer.waitFor();
    const source = transfer.getByLabel("Source connection", { exact: true });
    const sourceDatabase = transfer.getByLabel("Source database", { exact: true });
    await transfer.getByRole("checkbox", { name: "public.items", exact: true }).waitFor();
    await transfer.getByText("Choose the destination connection and database to write to.").waitFor();
    await transfer.getByText("Development", { exact: true }).first().waitFor();
    const destination = transfer.getByLabel("Destination connection", { exact: true });
    assert.equal(await destination.inputValue(), "", "no destination selected for the user");
    assert.ok(await destination.evaluate(el => el.getBoundingClientRect().bottom < innerHeight - 48));
    assert.ok(await transfer.locator(".movement-environment").first().evaluate(el => el.offsetHeight < 28));
    assert.equal(await transfer.getByText("That connection workspace is no longer open.").count(), 0);
    const sourceValue = await source.inputValue();
    assert.ok(sourceValue);
    assert.equal(await sourceDatabase.inputValue(), "orders");
    await button(rail, "Activity").click();
    await activity.getByText("1 running job").waitFor();
    await activity.getByText("Orders dev → Orders prod").waitFor();
    assert.equal(await source.inputValue(), sourceValue);
    assert.equal(await sourceDatabase.inputValue(), "orders");
    await page.evaluate(() => { window.mockTransferPhase = "failed"; });
    await activity.getByText("Transfer · Failed", { exact: false }).waitFor();
    await button(page.getByRole("navigation", { name: "Open documents" }), "Close transfer data").click();
    await activity.getByText("Transfer · Failed", { exact: false }).waitFor();
    await page.evaluate(() => window.mockMenu("sql"));
    await sql.getByRole("button", { name: "query-1.sql" }).click();
    await content.getByRole("tab", { name: /query-1\.sql/, selected: true }).waitFor();
    await page.evaluate(() => window.mockMenu("close-tab"));
    await content.getByRole("tab", { name: /query-1\.sql/ }).waitFor({ state: "detached" });
  } finally {
    await page.close();
  }
}
