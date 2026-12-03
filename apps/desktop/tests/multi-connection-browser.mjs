import assert from "node:assert/strict";

// A synthetic native host with one workspace per open connection. Every command must name a
// workspace in the `datastratum-workspace` header, as the Rust extractor requires.
export function multiHost() {
  window.isTauri = true;
  const target = (n, environment, name) => ({
    connectionId: "launch-" + n, connectionRevision: 1, sessionId: "session-" + n, connectionName: name, environment,
    database: "orders", schema: "public", host: "127.0.0.1", port: 21000 + n, engine: "PostgreSQL", transaction: "Idle",
    environmentLaunched: true,
  });
  const host = window.host = { order: [], spaces: new Map(), calls: [], next: null, serial: 0, target };
  const create = current => { const key = crypto.randomUUID(); host.order.push(key); host.spaces.set(key, { current }); return key; };
  create({ state: "connected", target: target(0, "development", "Orders dev") });
  const grants = new Map();
  window.__TAURI_INTERNALS__ = { async invoke(cmd, args = {}, options) {
    const key = options?.headers?.["datastratum-workspace"] ?? null;
    host.calls.push({ cmd, args: structuredClone(args), key });
    if (cmd === "workspaces_list") return [...host.order];
    if (cmd === "workspace_open") return create(host.next ?? { state: "disconnected" });
    // Window-level commands that belong to no connection.
    if (cmd === "sqlserver_launcher") return false;
    const space = key && host.spaces.get(key);
    if (!key) throw "This request does not identify an open connection.";
    if (!space) throw "That connection workspace is no longer open.";
    const session = space.current.target?.sessionId ?? space.current.receipt?.sessionId;
    switch (cmd) {
      case "shell_ready": return;
      case "profiles_list": case "export_list": return [];
      case "workbench_context": return structuredClone(space.current);
      case "workspace_close":
        host.spaces.delete(key); host.order = host.order.filter(k => k !== key);
        if (!host.order.length) create({ state: "disconnected" });
        return [...host.order];
      case "schema_objects":
        if (args.sessionId !== session) throw "This session is not open in this workspace.";
        return { context: { connectionId: space.current.target.connectionId, connectionRevision: 1, sessionId: session, operationId: "op-" + ++host.serial },
          schema: "public", objects: [{ name: space.current.target.connectionName.replace(/\W+/g, "_").toLowerCase(), kind: "BASE TABLE" }], nextAfter: null };
      case "sqlite_file_pick": {
        const file = { selectionId: "grant-" + ++host.serial, intent: args.intent, name: "local.sqlite3", path: "/fixture/local.sqlite3" };
        grants.set(file.selectionId, { file, key }); return structuredClone(file);
      }
      case "sqlite_file_forget": grants.delete(args.selectionId); return;
      case "sqlite_file_admit": {
        const grant = grants.get(args.selectionId);
        if (!grant || grant.key !== key) throw { kind: "stale", message: "Choose the file again." };
        grants.delete(args.selectionId);
        space.current = { state: "sqlite", receipt: { selectionId: args.selectionId, requestId: args.requestId, access: args.access,
          sessionId: "local-" + ++host.serial, name: grant.file.name, path: grant.file.path, created: false, sqliteVersion: "3.54.1", sizeBytes: "8192" } };
        return structuredClone(space.current);
      }
      default:
        // Commands bound to a session must reach the workspace that owns it.
        if (typeof args.sessionId === "string" && args.sessionId !== session) throw "This session is not open in this workspace.";
        throw "Not available in this synthetic host.";
    }
  } };
}

export async function verifyMultiConnection(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  try {
    await page.addInitScript(multiHost);
    await page.goto(origin);
    const strip = page.getByRole("tablist", { name: "Open connections" });
    const tabs = strip.getByRole("tab");
    const host = () => page.evaluate(() => ({ order: window.host.order, calls: window.host.calls }));
    const visible = page.locator(".connection-pane:not([hidden])");
    await strip.getByRole("tab", { name: /PostgreSQL Orders dev development Connected/ }).waitFor();
    const [dev] = (await host()).order;

    // Open an object document in the first connection.
    await visible.getByRole("button", { name: "orders_dev", exact: true }).click();
    await visible.getByRole("heading", { name: "public.orders_dev" }).waitFor();
    await visible.getByText("development", { exact: true }).first().waitFor();

    // A new connection from a connected explorer opens beside it, in its own workspace.
    await visible.getByRole("button", { name: "New connection", exact: true }).click();
    await page.waitForFunction(() => window.host.order.length === 2);
    const [, local] = (await host()).order;
    assert.equal(await tabs.count(), 2);
    assert.equal(await strip.getByRole("tab", { selected: true }).getAttribute("aria-controls"), "connection-pane-" + local);
    const dialog = page.getByRole("dialog");
    await dialog.getByRole("button", { name: "SQLite", exact: true }).click();
    await dialog.getByRole("button", { name: "Choose file…", exact: true }).click();
    await dialog.getByRole("button", { name: "Open database", exact: true }).click();
    await strip.getByRole("tab", { name: /SQLite local\.sqlite3 Read only Open/ }).waitFor();
    // The dev pane stays mounted but hidden and inert while the file is on screen.
    assert.equal(await page.locator("#connection-pane-" + dev).getAttribute("hidden"), "");
    assert.equal(await page.locator("#connection-pane-" + dev).getAttribute("inert"), "");

    // A third workspace, labelled production in text as well as style.
    await page.evaluate(() => { window.host.next = { state: "connected", target: window.host.target(2, "production", "Orders prod") }; });
    await page.getByRole("button", { name: "Open another connection" }).click();
    const prod = strip.getByRole("tab", { name: /PostgreSQL Orders prod production Connected/ });
    await prod.waitFor();
    assert.equal(await prod.getAttribute("aria-selected"), "true");
    await visible.getByRole("button", { name: "orders_prod", exact: true }).waitFor();
    const environment = strip.locator(".connection-tab.production .connection-tab-environment");
    assert.equal(await environment.textContent(), "production");
    assert.equal(await environment.evaluate(el => getComputedStyle(el).textTransform), "uppercase");

    // Switching back keeps the dev document as it was; nothing reconnects.
    const before = (await host()).calls.filter(c => c.cmd === "workbench_context" && c.key === dev).length;
    await strip.getByRole("tab", { name: /Orders dev/ }).click();
    await visible.getByRole("heading", { name: "public.orders_dev" }).waitFor();
    assert.equal((await host()).calls.filter(c => c.cmd === "workbench_context" && c.key === dev).length, before);
    // Arrow keys move between connections.
    await strip.getByRole("tab", { name: /Orders dev/ }).focus();
    await page.keyboard.press("ArrowRight");
    await visible.getByRole("region", { name: "SQLite connection receipt" }).waitFor();

    // Closing a live connection asks first, then closes only that workspace.
    await page.getByRole("button", { name: "Close connection local.sqlite3" }).click();
    const review = page.getByRole("dialog", { name: "Close local.sqlite3?" });
    await review.getByRole("button", { name: "Keep editing" }).click();
    assert.equal(await tabs.count(), 3);
    await page.getByRole("button", { name: "Close connection local.sqlite3" }).click();
    await review.getByRole("button", { name: "Close connection" }).click();
    await page.waitForFunction(() => window.host.order.length === 2);
    assert.equal(await tabs.count(), 2);
    await strip.getByRole("tab", { name: /Orders dev/ }).click();
    await visible.getByRole("heading", { name: "public.orders_dev" }).waitFor();

    const { calls } = await host();
    // Every command but the registry listing names one workspace, and session commands name the session's own.
    assert.deepEqual(calls.filter(c => !c.key && !["workspaces_list", "workspace_open", "sqlserver_launcher"].includes(c.cmd)), [], "unnamed command");
    const sessions = { "session-0": dev };
    for (const c of calls.filter(c => c.cmd === "schema_objects")) {
      if (sessions[c.args.sessionId]) assert.equal(c.key, sessions[c.args.sessionId]);
    }
    for (const c of calls.filter(c => c.cmd.startsWith("sqlite_file_"))) assert.equal(c.key, local);
    assert.deepEqual(calls.filter(c => c.cmd === "workspace_close").map(c => c.key), [local]);

    // Closing the last connection leaves an empty place to connect.
    for (const name of ["Orders prod", "Orders dev"]) {
      await page.getByRole("button", { name: "Close connection " + name }).click();
      await page.getByRole("dialog", { name: "Close " + name + "?" }).getByRole("button", { name: "Close connection" }).click();
    }
    await strip.getByRole("tab", { name: /New connection Not connected/ }).waitFor();
    assert.equal(await tabs.count(), 1);
  } finally {
    await page.close();
  }
}
