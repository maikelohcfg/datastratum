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
    if (cmd === "workspaces_list") return { keys: [...host.order], limit: window.hostLimit ?? 32 };
    if (cmd === "workspace_open") {
      const key = create(host.next ?? { state: "disconnected" });
      host.spaces.get(key).slow = host.slow ?? 0; host.slow = 0;
      return key;
    }
    // Window-level commands that belong to no connection.
    if (cmd === "sqlserver_launcher") return false;
    const space = key && host.spaces.get(key);
    if (!key) throw "This request does not identify an open connection.";
    // The outcome of a close that finished after its call stopped waiting, reported once.
    if (cmd === "workspace_close" && !space && host.kept?.has(key)) {
      const kept = host.kept.get(key); host.kept.delete(key);
      if (kept === "unconfirmed") throw "The connection closed here, but not every session confirmed that it ended (reported late).";
      return [...host.order];
    }
    if (!space) throw "That connection workspace is no longer open.";
    // A workspace whose close is still running answers only its status and another close.
    if (space.closing && cmd !== "workbench_context" && cmd !== "workspace_close") throw "This connection is closing. Wait until its close is confirmed.";
    const session = space.current.target?.sessionId ?? space.current.receipt?.sessionId;
    switch (cmd) {
      case "shell_ready": return;
      case "profiles_list": case "export_list": return [];
      // A connection that never answers its status read stays "Checking".
      case "workbench_context":
        if (space.current.state === "hang") return new Promise(() => {});
        // A slow first answer lets a test move away before this pane confirms its session.
        if (space.slow) { const wait = space.slow; space.slow = 0; await new Promise(resolve => setTimeout(resolve, wait)); }
        return structuredClone(space.current);
      case "workspace_close": {
        // "running": the close has not finished, so the workspace stays open. "unconfirmed": it
        // finished without every session confirming its end, and the workspace is removed.
        // `closeOutcomes` answers successive calls; a still-running close reads as disconnected.
        const outcome = host.closeOutcomes?.length ? host.closeOutcomes.shift() : (host.closeOutcome ?? null); host.closeOutcome = null;
        // "late": the close finishes just after this call stopped waiting, so the workspace
        // has left by the time the renderer reads the registry, and the outcome is kept.
        if (outcome === "late") {
          host.spaces.delete(key); host.order = host.order.filter(k => k !== key);
          if (!host.order.length) create({ state: "disconnected" });
          (host.kept ??= new Map()).set(key, "unconfirmed");
          throw "The connection did not confirm that it closed within 2 seconds. It stays open here, and its profile stays reserved, until its sessions end.";
        }
        if (outcome === "running") {
          space.closing = true; space.current = { state: "disconnected" };
          throw "The connection did not confirm that it closed within 2 seconds. It stays open here, and its profile stays reserved, until its sessions end.";
        }
        host.spaces.delete(key); host.order = host.order.filter(k => k !== key);
        if (!host.order.length) create({ state: "disconnected" });
        if (outcome === "unconfirmed") throw "The connection closed here, but not every session confirmed that it ended.";
        return [...host.order];
      }
      case "sqlite_catalog_objects": case "sqlite_catalog_validate":
        if (args.sessionId !== session) throw { kind: "closed", message: "This session is not open in this workspace.", code: null, symbol: null };
        return cmd === "sqlite_catalog_validate" ? 1 : { sessionId: session, pageId: "page-" + session, schemaVersion: 1, offset: 0, hasPrevious: false, hasNext: false,
          objects: [{ objectId: "object-1", name: "marker", kind: "table", strict: false, withoutRowid: false, columnCount: 1 }] };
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
    // The renderer takes the bound from the host; a small one keeps this group short.
    await page.addInitScript(() => { window.hostLimit = 6; });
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
    const prodKey = (await host()).order[2];

    // Hidden panes keep checking their own connections, each naming its own workspace.
    const focused = (await host()).calls.length;
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await page.waitForFunction(([n, keys]) => keys.every(key => window.host.calls.slice(n).some(c => c.cmd === "workbench_context" && c.key === key)), [focused, [dev, local, prodKey]]);
    assert.equal(await strip.getByRole("tab", { selected: true }).getAttribute("aria-controls"), "connection-pane-" + prodKey);

    // Window shortcuts act only in the pane on screen.
    await page.keyboard.press((process.platform === "darwin" ? "Meta" : "Control") + "+k");
    const palettes = page.locator("dialog.command-palette[open]");
    await palettes.first().waitFor();
    assert.deepEqual(await palettes.evaluateAll(list => list.map(d => d.closest(".connection-pane")?.id)), ["connection-pane-" + prodKey]);
    await page.keyboard.press("Escape");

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

    // A pane that confirms its session while hidden routes that session's commands to its own
    // workspace, not to the connection on screen: the host refuses a session sent through
    // another workspace's key.
    await page.evaluate(() => { window.host.next = { state: "connected", target: window.host.target(3, "staging", "Orders late") }; window.host.slow = 600; });
    await page.getByRole("button", { name: "Open another connection" }).click();
    await page.waitForFunction(() => window.host.order.length === 3);
    const late = (await host()).order[2];
    await strip.getByRole("tab", { name: /Orders dev/ }).click();
    await page.waitForFunction(() => window.host.calls.some(c => c.cmd === "schema_objects" && c.args.sessionId === "session-3"));
    assert.equal(await strip.getByRole("tab", { selected: true }).getAttribute("aria-controls"), "connection-pane-" + dev);
    assert.equal(await page.locator("#connection-pane-" + late).getAttribute("hidden"), "");
    const lateCalls = (await host()).calls.filter(c => c.args.sessionId === "session-3");
    assert.ok(lateCalls.length > 0);
    for (const c of lateCalls) assert.equal(c.key, late, c.cmd + " from the hidden pane named another workspace");
    // Its Explorer loaded while hidden.
    await page.locator("#connection-pane-" + late + " button", { hasText: /^orders_late$/ }).waitFor({ state: "attached" });

    const closeReviewed = async name => {
      await page.getByRole("button", { name: "Close connection " + name }).first().click();
      await page.getByRole("dialog", { name: "Close " + name + "?" }).getByRole("button", { name: "Close connection" }).click();
    };
    const notice = page.locator(".connection-notice");

    await closeReviewed("Orders late");
    await page.waitForFunction(() => window.host.order.length === 2);
    await strip.getByRole("tab", { name: /Orders prod/ }).click();

    // A close that has not finished keeps the tab, marked as closing, and says so. Natively
    // the workspace then reads as disconnected, but the next connection never reuses it.
    await page.evaluate(() => { window.host.closeOutcomes = ["running", "running", "running", "unconfirmed"]; });
    await closeReviewed("Orders prod");
    await notice.filter({ hasText: "did not confirm that it closed" }).waitFor();
    assert.equal(await tabs.count(), 2);
    const prodTab = strip.getByRole("tab", { name: /Orders prod production Closing/ });
    await prodTab.waitFor();
    assert.equal(await prodTab.getAttribute("aria-selected"), "true");
    const opened = (await host()).order.length;
    await page.evaluate(() => { window.host.next = { state: "disconnected" }; });
    await page.getByRole("button", { name: "Open another connection" }).click();
    await page.waitForFunction(n => window.host.order.length === n + 1, opened);
    await strip.getByRole("tab", { name: /New connection Not connected/ }).waitFor();
    assert.equal(await prodTab.count(), 1, "the closing connection was not reused");
    // The tab follows the close on its own. It finished without every session confirming,
    // so the connection leaves with that report and its pane never comes back.
    await notice.filter({ hasText: "not every session confirmed" }).waitFor({ timeout: 15000 });
    assert.equal(await strip.getByRole("tab", { name: /Orders prod/ }).count(), 0);
    assert.equal(await page.locator("#connection-pane-" + prodKey).count(), 0);
    assert.equal((await host()).calls.filter(c => c.cmd === "workspace_close" && c.key === prodKey).length, 4);
    // Close the empty connection opened meanwhile. Its close finishes just after the call
    // stopped waiting, so the renderer reads the kept outcome once and stops asking.
    const lateKey = (await host()).order.at(-1);
    await page.evaluate(() => { window.host.closeOutcomes = ["late"]; });
    await page.getByRole("button", { name: "Close connection New connection" }).click();
    await notice.filter({ hasText: "(reported late)" }).waitFor();
    await page.waitForFunction(() => window.host.order.length === 1);
    assert.equal(await strip.getByRole("tab", { name: /New connection/ }).count(), 0);
    await page.waitForTimeout(2000);
    assert.equal((await host()).calls.filter(c => c.cmd === "workspace_close" && c.key === lateKey).length, 2,
      "the outcome was read once and the tab stopped asking");

    // A connection that has not confirmed its state may hold a session, so closing it asks first.
    await page.evaluate(() => { window.host.next = { state: "hang" }; });
    await page.getByRole("button", { name: "Open another connection" }).click();
    await strip.getByRole("tab", { name: /Connection Checking/ }).waitFor();
    await page.getByRole("button", { name: "Close connection Connection" }).click();
    const checking = page.getByRole("dialog", { name: "Close Connection?" });
    await checking.getByText("has not confirmed its state").waitFor();
    await checking.getByRole("button", { name: "Close connection" }).click();
    await page.waitForFunction(() => window.host.order.length === 1);

    // The strip shows how many connections it hides and keeps the selected one in view.
    // The host allows six, so the open button disables at six.
    const open = page.getByRole("button", { name: "Open another connection" });
    for (let n = 3; n < 8; n++) {
      await page.evaluate(n => { window.host.next = { state: "connected", target: window.host.target(n, "staging", "Orders replica " + n) }; }, n);
      await open.click();
      await strip.getByRole("tab", { name: new RegExp("Orders replica " + n + " staging Connected") }).waitFor();
    }
    assert.equal(await tabs.count(), 6);
    assert.equal(await open.isDisabled(), true);
    const selected = strip.getByRole("tab", { selected: true });
    const [box, tab] = await Promise.all([strip.boundingBox(), selected.boundingBox()]);
    assert.ok(tab.x >= box.x - 1 && tab.x + tab.width <= box.x + box.width + 1, "the selected connection is scrolled into view");
    const more = page.getByRole("button", { name: /^Show \d+ more connections? to the left$/ });
    await more.waitFor();
    await more.click();
    await page.getByRole("button", { name: /^Show \d+ more connections? to the right$/ }).waitFor();

    // Closing the last connection leaves an empty place to connect.
    while (await tabs.count() > 1 || !await strip.getByRole("tab", { name: /New connection Not connected/ }).count()) {
      const label = (await page.locator(".connection-tab-close").first().getAttribute("aria-label")).slice("Close connection ".length);
      if (label === "New connection") { await page.locator(".connection-tab-close").first().click(); }
      else await closeReviewed(label);
      await page.waitForTimeout(50);
    }
    assert.equal(await tabs.count(), 1);
    assert.equal(await open.isDisabled(), false);
  } finally {
    await page.close();
  }

  // At the limit Rust reports (32), the strip still lists, scrolls and selects every connection.
  const full = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(full);
  try {
    await full.addInitScript(multiHost);
    await full.goto(origin);
    const strip = full.getByRole("tablist", { name: "Open connections" });
    const tabs = strip.getByRole("tab");
    const visible = full.locator(".connection-pane:not([hidden])");
    await strip.getByRole("tab", { name: /PostgreSQL Orders dev development Connected/ }).waitFor();
    const open = full.getByRole("button", { name: "Open another connection" });
    for (let n = 1; n < 32; n++) {
      await full.evaluate(n => { window.host.next = { state: "connected", target: window.host.target(n, "staging", "Orders replica " + n) }; }, n);
      await open.click();
      await strip.getByRole("tab", { name: new RegExp("Orders replica " + n + " staging Connected") }).waitFor();
    }
    assert.equal(await tabs.count(), 32);
    assert.equal(await full.evaluate(() => window.host.order.length), 32);
    assert.equal(await open.isDisabled(), true);
    assert.equal(await open.getAttribute("title"), "32 connections are open, the most one window holds");
    const inView = async () => {
      const [box, tab] = await Promise.all([strip.boundingBox(), strip.getByRole("tab", { selected: true }).boundingBox()]);
      return tab.x >= box.x - 1 && tab.x + tab.width <= box.x + box.width + 1;
    };
    assert.ok(await strip.getByRole("tab", { name: /Orders replica 31 / }).getAttribute("aria-selected") === "true");
    assert.ok(await inView(), "the newest of 32 connections is in view");
    await visible.getByRole("button", { name: "orders_replica_31", exact: true }).waitFor();
    // The overflow control reaches the first connection, which can then be selected.
    const left = full.getByRole("button", { name: /^Show \d+ more connections? to the left$/ });
    const right = full.getByRole("button", { name: /^Show \d+ more connections? to the right$/ });
    assert.ok(Number((await left.getAttribute("aria-label")).match(/\d+/)[0]) > 20, "most of 32 connections are reported out of view");
    // Each click scrolls most of a strip's width smoothly; let it settle before the next.
    for (let i = 0; i < 20 && await left.count(); i++) { await left.click(); await full.waitForTimeout(600); }
    assert.equal(await left.count(), 0);
    await right.waitFor();
    await strip.getByRole("tab", { name: /Orders dev/ }).click();
    await visible.getByRole("button", { name: "orders_dev", exact: true }).waitFor();
    assert.ok(await inView());
    // Arrow keys still move through a full strip, and the selection stays in view.
    await strip.getByRole("tab", { name: /Orders dev/ }).focus();
    for (let n = 1; n <= 12; n++) await full.keyboard.press("ArrowRight");
    await visible.getByRole("button", { name: "orders_replica_12", exact: true }).waitFor();
    assert.ok(await inView(), "a connection reached by keyboard is scrolled into view");
    // Closing one frees a place.
    await full.getByRole("button", { name: "Close connection Orders replica 12" }).click();
    await full.getByRole("dialog", { name: "Close Orders replica 12?" }).getByRole("button", { name: "Close connection" }).click();
    await full.waitForFunction(() => window.host.order.length === 31);
    assert.equal(await open.isDisabled(), false);
  } finally {
    await full.close();
  }
}
