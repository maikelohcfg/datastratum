import assert from "node:assert/strict";

// A window-scoped synthetic host. Workbench commands refuse a session named through the wrong workspace.
export function multiHost() {
  window.isTauri = true;
  const t = (id, name, database, environment, session = "session-" + id) => ({
    connectionId: id, connectionRevision: 1, sessionId: session, connectionName: name, environment,
    database, schema: "public", host: "127.0.0.1", port: 5432, engine: "PostgreSQL", transaction: "Idle",
    environmentLaunched: !!window.hostLaunchFixture,
  });
  const host = window.host = { order: [], spaces: new Map(), calls: [], editors: new Map(), serial: 0 };
  const create = (current, parent) => {
    const key = crypto.randomUUID();
    host.order.push(key);
    host.spaces.set(key, { current, parent });
    return key;
  };
  create({ state: "connected", target: t("dev", "Orders dev", "orders", "development") });
  if (!window.hostLaunchFixture) create({ state: "connected", target: t("prod", "Orders prod", "orders", "production") });
  const grants = new Map();
  const names = (names, limited = false, message = null) => ({ names, next: null, limited, message });
  window.__TAURI_INTERNALS__ = { async invoke(cmd, args = {}, options) {
    const key = options?.headers?.["datastratum-workspace"] ?? null;
    host.calls.push({ cmd, args: structuredClone(args), key });
    if (cmd === "sqlserver_launcher") return false;
    if (cmd === "workbench_window_start") return null;
    if (cmd === "workbench_window_open") return;
    if (cmd === "profiles_list") return [];
    if (cmd === "workspaces_list") return { keys: [...host.order], limit: 32,
      databaseParents: Object.fromEntries([...host.spaces].flatMap(([key, space]) => space.parent ? [[key, space.parent]] : [])) };
    if (cmd === "workspace_open") return create({ state: "disconnected" });
    const space = key && host.spaces.get(key);
    if (!space) throw "That connection workspace is no longer open.";
    const target = space.current.target;
    const session = target?.sessionId ?? space.current.receipt?.sessionId;
    if (typeof args.sessionId === "string" && args.sessionId !== session) throw "This session is not open in this workspace.";
    switch (cmd) {
      case "shell_ready": return;
      case "export_list": return [];
      case "workbench_context": return structuredClone(space.current);
      case "connection_databases":
        return target.connectionId === "dev" ? names(["orders", "reporting", "slow", "billing", "inventory", "notifications"]) : names(
          ["orders"], true, "This login cannot list every database.");
      case "connection_schemas": return names(["public", "sales"]);
      case "workspace_open_database": {
        if (args.database === "slow") await new Promise(resolve => { window.releaseSlow = resolve; });
        const prior = [...host.spaces].find(([, entry]) => entry.parent === key && entry.current.target?.database === args.database);
        if (prior) return { workspaceKey: prior[0], context: structuredClone(prior[1].current) };
        const context = { state: "connected", target: { ...target, database: args.database, sessionId: session + "-" + args.database + "-" + ++host.serial } };
        return { workspaceKey: create(context, key), context: structuredClone(context) };
      }
      case "workspace_close": {
        if (host.waitClose) {
          host.waitClose = false;
          throw "The connection did not confirm that it closed within 2 seconds.";
        }
        const shut = host.order.filter(id => id === key || host.spaces.get(id).parent === key);
        for (const id of shut) host.spaces.delete(id);
        host.order = host.order.filter(id => !shut.includes(id));
        if (!host.order.length) create({ state: "disconnected" });
        if (host.failClose) { host.failClose = false; throw "The connection closed here, but not every session confirmed that it ended."; }
        return [...host.order];
      }
      case "schema_objects":
        return { context: { connectionId: target.connectionId, connectionRevision: 1, sessionId: session, operationId: "catalog" },
          schema: args.schema, objects: [{ name: "items", kind: "BASE TABLE" }], nextAfter: null };
      case "editor_preview":
        return args.source.trim() ? [{ from: 0, to: args.source.length, startLine: 1, endLine: 1 }] : [];
      case "editor_describe_parameters":
        return [{ range: { from: 0, to: args.source.length, startLine: 1, endLine: 1 }, keys: [], occurrences: [] }];
      case "editor_open": {
        const editorId = "editor-" + ++host.serial;
        const snapshot = { editorId, connectionId: target.connectionId, connectionRevision: target.connectionRevision, transaction: "idle", batch: null };
        host.editors.set(editorId, { key, snapshot });
        return structuredClone(snapshot);
      }
      case "editor_start": {
        const entry = host.editors.get(args.editorId);
        if (entry?.key !== key) throw "This editor belongs to another workspace.";
        const snapshot = entry.snapshot;
        snapshot.transaction = /BEGIN/i.test(args.source) ? "active" : "idle";
        snapshot.batch = { id: args.requestId, scope: args.scope, active: false, cancelRequested: false, statements: [
          { range: { from: 0, to: args.source.length, startLine: 1, endLine: 1 }, state: "completed", pages: 0, rows: "0", affectedRows: "0",
            commandTag: snapshot.transaction === "active" ? "BEGIN" : "SELECT", sqlstate: null, message: null },
        ] };
        return structuredClone(snapshot);
      }
      case "editor_page": return { page: { rows: [], encodedBytes: 2 }, columns: [], firstRow: "1" };
      case "editor_snapshot": return structuredClone(host.editors.get(args.editorId)?.snapshot);
      case "editor_close": host.editors.delete(args.editorId); return;
      case "sqlite_file_pick": {
        const file = { selectionId: "grant-" + ++host.serial, intent: args.intent, name: "local.sqlite3", path: "/fixture/local.sqlite3" };
        grants.set(file.selectionId, { file, key });
        return structuredClone(file);
      }
      case "sqlite_file_forget": grants.delete(args.selectionId); return;
      case "sqlite_file_admit": {
        const grant = grants.get(args.selectionId);
        if (!grant || grant.key !== key) throw { kind: "stale", message: "Choose the file again." };
        grants.delete(args.selectionId);
        space.current = { state: "sqlite", receipt: { selectionId: args.selectionId, requestId: args.requestId, access: args.access,
          sessionId: "local-" + ++host.serial, name: grant.file.name, path: grant.file.path, created: false,
          sqliteVersion: "3.54.1", sizeBytes: "8192" } };
        return structuredClone(space.current);
      }
      default: throw "Not available in this synthetic host: " + cmd;
    }
  } };
}

export async function verifyMultiConnection(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  const explorer = page.getByRole("complementary", { name: "Explorer" });
  const strip = page.getByRole("tablist", { name: "Workspace documents" });
  const tabs = strip.getByRole("tab");
  const selected = strip.getByRole("tab", { selected: true });
  const dev = explorer.locator(":scope > ul > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) });
  const prod = explorer.locator(":scope > ul > li").filter({ has: page.getByRole("button", { name: /^Orders prod/ }) });
  const visible = page.locator(".connection-pane:not([hidden])");
  const query = explorer.getByRole("button", { name: "New SQL for selected database" });
  const calls = command => page.evaluate(cmd => window.host.calls.filter(call => call.cmd === cmd), command);
  try {
    await page.addInitScript(multiHost);
    await page.goto(origin);
    await dev.getByRole("button", { name: /^Orders dev/ }).waitFor();
    assert.equal(await tabs.count(), 0);
    assert.equal((await calls("connection_databases")).length, 0);
    assert.equal((await calls("schema_objects")).length, 0);

    await dev.getByRole("button", { name: /^Orders dev/ }).click();
    await dev.getByRole("button", { name: "reporting", exact: true }).click();
    await dev.getByRole("button", { name: "sales", exact: true }).click();
    await dev.getByRole("button", { name: "items", exact: true }).waitFor();
    assert.equal(await tabs.count(), 0);
    const [opened] = await calls("workspace_open_database");
    const [devKey, prodKey, reportingKey] = await page.evaluate(() => window.host.order);
    assert.equal(opened.key, devKey);
    assert.equal(opened.args.database, "reporting");
    assert.equal((await calls("schema_objects"))[0].key, reportingKey);
    await query.click();
    const reporting = strip.getByRole("tab", { name: /query-1.sql.*Orders dev.*reporting/ });
    await reporting.waitFor();
    const editor = visible.getByRole("textbox", { name: "SQL editor query-1.sql" });
    await editor.focus();
    await page.keyboard.insertText("BEGIN");
    await visible.getByRole("button", { name: "Run all" }).click();
    await page.waitForFunction(() => window.host.calls.some(call => call.cmd === "editor_start"));
    assert.equal((await calls("editor_start"))[0].key, reportingKey);
    await visible.getByRole("button", { name: "Transaction · Active" }).waitFor();

    await dev.getByRole("button", { name: "slow", exact: true }).click();
    await page.waitForFunction(() => typeof window.releaseSlow === "function");
    await prod.getByRole("button", { name: /^Orders prod/ }).click();
    await prod.getByRole("button", { name: "orders", exact: true }).click();
    await prod.getByText("This login cannot list every database.").waitFor();
    await page.evaluate(() => window.releaseSlow());
    await dev.getByRole("button", { name: "Disconnect database slow" }).waitFor();
    assert.equal(await selected.getAttribute("aria-controls"), "workspace-pane-" + reportingKey);
    assert.equal(await query.getAttribute("title"), "New SQL · Orders prod / orders");
    assert.equal(await tabs.count(), 1);
    if (process.env.DATASTRATUM_EXPLORER_SCREENSHOT) {
      await explorer.evaluate(element => { element.scrollTop = 0; });
      await page.screenshot({ path: process.env.DATASTRATUM_EXPLORER_SCREENSHOT });
    }

    await query.click();
    const production = strip.getByRole("tab", { name: /query-1.sql.*Orders prod.*orders/ });
    await production.waitFor();
    assert.equal(await selected.getAttribute("aria-controls"), "workspace-pane-" + prodKey);
    assert.equal(await tabs.count(), 2);
    await visible.getByRole("textbox", { name: "SQL editor query-1.sql" }).focus();
    await page.keyboard.insertText("SELECT 2");
    await visible.getByRole("button", { name: "Run all" }).click();
    await page.waitForFunction(() => window.host.calls.filter(call => call.cmd === "editor_start").length === 2);
    assert.equal((await calls("editor_start"))[1].key, prodKey);
    await production.focus();
    await page.keyboard.press("Home");
    await reporting.waitFor();
    assert.equal(await reporting.getAttribute("aria-selected"), "true");
    await visible.getByRole("button", { name: "Transaction · Active" }).waitFor();
    assert.equal((await calls("editor_open")).length, 2, "returning to the active transaction does not reconnect");

    await prod.getByRole("button", { name: "Enter database name…" }).click();
    await prod.getByLabel("Database name").fill("audit");
    await prod.getByRole("button", { name: "Open database", exact: true }).click();
    await prod.getByRole("button", { name: "Disconnect database audit" }).waitFor();
    assert.equal((await calls("workspace_open_database")).at(-1).key, prodKey);
    assert.equal(await tabs.count(), 2);

    await dev.getByRole("button", { name: "Disconnect database reporting" }).click();
    await page.getByRole("dialog", { name: "Disconnect Orders dev / reporting?" }).getByRole("button", { name: "Disconnect" }).click();
    await reporting.waitFor({ state: "detached" });
    assert.equal(await production.count(), 1);
    await dev.getByRole("button", { name: "Open database", exact: true }).click();
    await dev.getByRole("button", { name: "Disconnect database reporting" }).waitFor();
    assert.notEqual(await page.evaluate(() => window.host.order.at(-1)), reportingKey);

    await prod.getByText("⋯", { exact: true }).click();
    await prod.getByRole("button", { name: "Open in New Window" }).click();
    assert.deepEqual((await calls("workbench_window_open")).at(-1).args, { profileId: "prod" });
    assert.equal((await calls("workbench_window_open")).length, 1);
  } finally {
    await page.close();
  }

  const launch = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(launch);
  try {
    await launch.addInitScript({ content: "window.hostLaunchFixture = true; (" + multiHost.toString() + ")();" });
    await launch.goto(origin);
    await launch.getByRole("complementary", { name: "Explorer" }).getByRole("button", { name: "items", exact: true }).waitFor();
    await launch.waitForFunction(() => window.host.calls.some(call => call.cmd === "shell_ready"
      && call.args.sessionId === "session-dev" && call.args.firstObject === "items"));
    assert.equal(await launch.getByRole("tablist", { name: "Workspace documents" }).getByRole("tab").count(), 0);
  } finally {
    await launch.close();
  }
}
