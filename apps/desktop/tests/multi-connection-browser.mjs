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
  const profile = (id, name, database) => ({ id, revision: 1, credentialAttached: true,
    fields: { name, database, host: "localhost", port: 5432, username: "operator", environment: "development", storage: "session", ssh: null } });
  const saved = new Map(window.hostSavedFixture ? [["archive", profile("archive", "Archive", "archive")],
    ["prod", { ...profile("prod", "Orders prod", "orders"), fields: { ...profile("prod", "Orders prod", "orders").fields, environment: "production" } }],
    ["credential", { ...profile("credential", "Credential required", "protected"), credentialAttached: false }]] : []);
  if (window.hostTransferMariaDb) {
    const connection = profile("quality", "Quality-local", "");
    connection.fields.mysql = { engine: "mariadb" };
    saved.set(connection.id, connection);
  }
  const create = (current, parent) => {
    const key = crypto.randomUUID();
    host.order.push(key);
    host.spaces.set(key, { current, parent });
    return key;
  };
  if (window.hostBlankFixture) create({ state: "disconnected" });
  else {
    create({ state: "connected", target: t("dev", "Orders dev", "orders", "development") });
    if (!window.hostLaunchFixture) create({ state: "connected", target: t("prod", "Orders prod", "orders", "production") });
  }
  const grants = new Map();
  const names = (names, limited = false, message = null) => ({ names, next: null, limited, message });
  window.__TAURI_INTERNALS__ = { async invoke(cmd, args = {}, options) {
    const key = options?.headers?.["datastratum-workspace"] ?? null;
    host.calls.push({ cmd, args: structuredClone(args), key });
    if (cmd === "sqlserver_launcher") return false;
    if (cmd === "workbench_window_start") return null;
    if (cmd === "workbench_window_open") return;
    if (cmd === "profiles_list") return structuredClone([...saved.values()]);
    if (cmd === "profile_open" && saved.has(args.profileId)) {
      const { id, revision, fields, credentialAttached } = saved.get(args.profileId);
      return { draftId: "fixture-" + id, profileId: id, revision, fields, credentialAttached, vaultAvailable: true,
        credentialPending: false, credentialOutcomeUnconfirmed: false, credentialSessionOverride: false, pinnedFingerprint: null };
    }
    if (cmd === "profile_discard") return;
    if (cmd === "profile_rename" || cmd === "profile_remove") {
      const profile = saved.get(args.profileId);
      if (profile?.revision !== args.revision || [...host.spaces.values()].some(space => space.current.target?.connectionId === args.profileId)) throw "The saved profile changed or is active.";
      if (cmd === "profile_rename") {
        profile.fields.name = args.name;
        profile.revision++;
      } else { saved.delete(profile.id); return false; }
      return;
    }
    if (cmd === "workspaces_list") return { keys: [...host.order], limit: 32,
      databaseParents: Object.fromEntries([...host.spaces].flatMap(([key, space]) => space.parent ? [[key, space.parent]] : [])) };
    if (cmd === "workspace_open") return create({ state: "disconnected" });
    if (cmd === "data_movement_history") return [];
    if (cmd === "data_movement_endpoints") {
      const snapshot = [...host.spaces].flatMap(([workspaceId, entry]) => {
        const target = entry.current.target;
        return target ? [{ id: { workspaceId, sessionId: target.sessionId }, engine: target.engine === "MariaDB" ? "mariadb" : "postgres",
          name: target.connectionName, database: target.database, environment: target.environment, writeBlocker: null,
          setupBinding: `${target.connectionId}/${target.database}/${target.connectionRevision}` }] : [];
      });
      if (host.holdEndpointRead) {
        host.holdEndpointRead = false;
        await new Promise(resolve => { host.releaseEndpointRead = resolve; });
        host.staleEndpointsReturned = true;
      }
      return snapshot;
    }
    if (cmd === "data_movement_objects") {
      const target = host.spaces.get(args.endpoint.workspaceId)?.current.target;
      if (!target || !target.database || target.sessionId !== args.endpoint.sessionId) throw "The movement database is no longer open.";
      return { objects: [{ schema: target.engine === "MariaDB" ? target.database : "public", name: "items" }], nextAfter: null };
    }
    const space = key && host.spaces.get(key);
    if (!space) throw "That connection workspace is no longer open.";
    const target = space.current.target;
    const session = target?.sessionId ?? space.current.receipt?.sessionId;
    if (typeof args.sessionId === "string" && args.sessionId !== session) throw "This session is not open in this workspace.";
    switch (cmd) {
      case "shell_ready": return;
      case "export_list": return [];
      case "workbench_context": return structuredClone(space.current);
      case "profile_connect_saved": {
        const profile = saved.get(args.profileId);
        if (target || profile?.revision !== args.revision) throw "The saved profile changed or is active.";
        if (!profile.credentialAttached) throw "Use native entry to attach a credential for this target.";
        if (profile.id === "quality") await new Promise(resolve => { host.releaseSavedConnection = resolve; });
        await new Promise(resolve => setTimeout(resolve, 120));
        space.current = { state: "connected", target: { ...t(profile.id, profile.fields.name, profile.fields.database,
          profile.fields.environment, "saved-session-" + ++host.serial), connectionRevision: profile.revision,
          engine: profile.fields.mysql ? "MariaDB" : "PostgreSQL" } };
        return structuredClone(space.current);
      }
      case "connection_databases":
        if (target.connectionId === "quality") return names(["quality", "slow"], true, "This login cannot list every database.");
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
        if (host.holdClose) {
          host.holdClose = false;
          await new Promise(resolve => { host.releaseClose = resolve; });
        }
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
      case "schema_objects": {
        const catalog = window.hostNavigationFixture && args.schema === "sales"
          ? ["items", ...Array.from({length: 94}, (_, i) => "table_" + String(i).padStart(3, "0")), "z_item"] : ["items"];
        return { context: { connectionId: target.connectionId, connectionRevision: 1, sessionId: session, operationId: "catalog" },
          schema: args.schema, objects: catalog.filter(name => !args.search || name.includes(args.search)).map(name => ({ name, kind: "BASE TABLE" })), nextAfter: null };
      }
      case "table_open": return { tabId: args.requestId, connectionId: target.connectionId, connectionRevision: target.connectionRevision,
        schema: args.schema, name: args.name, kind: "table", role: "reader", columns: [{number:1,name:"id",nativeType:"bigint",comparable:true,nullable:false,
          hasDefault:false,generated:false,identity:false,updatable:false,insertable:false}], keyColumns: [1], foreignKeys: [],
        canInsert: false, canUpdate: false, canDelete: false, readOnlyReason: "Read only" };
      case "table_page": return { rows: [], hasMore: false, nextCursor: null };
      case "table_draft": return { version: 0, changes: [] };
      case "table_available": return true;
      case "table_close": case "table_close_request": return null;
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
      case "sqlite_editor_open": return { sessionId: session, requestId: args.requestId, editorId: "sqlite-editor", access: space.current.receipt.access,
        transaction: "idle", autocommit: true, available: true, batch: null };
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
  const splitter = page.getByRole("separator", { name: "Explorer width" });
  const calls = command => page.evaluate(cmd => window.host.calls.filter(call => call.cmd === cmd), command);
  try {
    await page.addInitScript(multiHost);
    await page.goto(origin);
    await dev.getByRole("button", { name: /^Orders dev/ }).waitFor();
    const width = () => explorer.evaluate(element => element.getBoundingClientRect().width);
    const initialWidth = await width();
    assert.equal(await splitter.getAttribute("aria-controls"), "window-explorer");
    await splitter.press("ArrowLeft");
    assert.equal(await width(), initialWidth - 16);
    const handle = await splitter.boundingBox();
    await page.mouse.move(handle.x + handle.width / 2, handle.y + handle.height / 2);
    await page.mouse.down();
    await page.mouse.move(handle.x + handle.width / 2 + 25, handle.y + handle.height / 2);
    await page.mouse.up();
    assert.equal(await width(), initialWidth + 9);
    await page.reload();
    await dev.getByRole("button", { name: /^Orders dev/ }).waitFor();
    assert.equal(await width(), initialWidth + 9);
    for (const [width, height, expectedMax] of [[1100, 760, 363], [760, 500, 200]]) {
      await page.setViewportSize({ width, height });
      await page.waitForFunction(max => document.querySelector('[aria-label="Explorer width"]')?.getAttribute("aria-valuemax") === String(max), expectedMax);
      await splitter.press("End");
      assert.equal(await splitter.getAttribute("aria-valuenow"), await splitter.getAttribute("aria-valuemax"));
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    }
    await splitter.press("Home");
    assert.equal(await splitter.getAttribute("aria-valuenow"), await splitter.getAttribute("aria-valuemin"));
    await page.setViewportSize({ width: 1440, height: 900 });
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
    assert.equal(await query.getAttribute("title"), "New SQL · Orders dev / reporting");
    const editorCount = (await calls("editor_open")).length;
    await page.evaluate(() => {
      const space = window.host.spaces.get(window.host.order.at(-1));
      space.current.target.sessionId += "-reconnected";
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForFunction(() => document.querySelector('[aria-label="New SQL for selected database"]')?.disabled);
    assert.equal((await calls("editor_open")).length, editorCount);
    await dev.getByRole("button", { name: "reporting", exact: true }).click();
    assert.equal(await query.getAttribute("title"), "New SQL · Orders dev / reporting");

    await prod.getByRole("button", { name: "Actions for Orders prod" }).click();
    await page.getByRole("menuitem", { name: "Open in New Window" }).click();
    assert.deepEqual((await calls("workbench_window_open")).at(-1).args, { profileId: "prod" });
    assert.equal((await calls("workbench_window_open")).length, 1);
  } finally {
    await page.close();
  }

  const blank = await browser.newPage();
  watch(blank);
  let releaseSqlite;
  const sqliteLoading = new Promise(resolve => { releaseSqlite = resolve; });
  try {
    await blank.addInitScript({ content: "window.hostBlankFixture = true; (" + multiHost.toString() + ")();" });
    await blank.route(/\/assets\/sqlite-workbench-[^/]+\.js$/, async route => {
      await sqliteLoading;
      await route.continue();
    });
    await blank.goto(origin);
    await blank.getByRole("button", { name: "Create a connection", exact: true }).click();
    const sheet = blank.getByRole("dialog", { name: "New connection" });
    await sheet.getByRole("button", { name: "SQLite", exact: true }).waitFor();
    const commands = await blank.evaluate(() => window.host.calls.map(call => call.cmd));
    assert.ok(!commands.some(cmd => /^(workspace_open|profile_connect|profile_credential|sqlite_file_pick)$/.test(cmd)));
    await sheet.getByRole("button", { name: "SQLite", exact: true }).click();
    const fileSheet = blank.getByRole("dialog", { name: "Open database file" });
    await fileSheet.getByRole("button", { name: "Choose file…", exact: true }).click();
    await fileSheet.getByRole("button", { name: "Open database", exact: true }).click();
    const local = blank.getByRole("complementary", { name: "Explorer" });
    const localBranch = local.getByRole("button", { name: /^local.sqlite3 Open/ });
    const localQuery = local.getByRole("button", { name: "New SQL for selected database" });
    await localBranch.click();
    await localQuery.click();
    assert.equal(await blank.locator(".sqlite-shell").count(), 0, "the original SQL request has no mounted consumer yet");
    const replacement = await blank.evaluate(() => {
      const { receipt } = window.host.spaces.get(window.host.order[0]).current;
      receipt.sessionId += "-replacement";
      window.dispatchEvent(new Event("focus"));
      return receipt.sessionId;
    });
    await blank.waitForFunction(() => document.querySelector('[aria-label="New SQL for selected database"]')?.disabled);
    releaseSqlite();
    await blank.locator(".sqlite-shell").waitFor();
    assert.equal(await blank.evaluate(() => window.host.calls.filter(call => call.cmd === "sqlite_editor_open").length), 0);
    await localBranch.click();
    await localQuery.click();
    await blank.waitForFunction(sessionId => window.host.calls.some(call => call.cmd === "sqlite_editor_open" && call.args.sessionId === sessionId), replacement);
    const editor = blank.getByRole("textbox", { name: "SQL editor Query 1", exact: true });
    const tab = blank.getByRole("tab", { name: /Query 1.*local.sqlite3/ });
    await editor.press("F6");
    assert(await tab.evaluate(el => el === document.activeElement));
    assert.equal(await blank.getByRole("tabpanel", { name: /Query 1.*local.sqlite3/ }).getAttribute("aria-labelledby"), await tab.getAttribute("id"));
    await tab.press("F6");
    assert(await editor.evaluate(el => el === document.activeElement));
  } finally {
    releaseSqlite();
    await blank.close();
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

  const navigation = await browser.newPage({ viewport: { width: 1300, height: 650 }, hasTouch: true });
  watch(navigation);
  try {
    await navigation.addInitScript({ content: "window.hostNavigationFixture = true; (" + multiHost.toString() + ")();" });
    await navigation.addInitScript(() => Object.defineProperty(navigator, "clipboard", { value: { writeText: async value => { window.copied = value; } } }));
    await navigation.goto(origin);
    const tree = navigation.getByRole("complementary", { name: "Explorer" });
    const server = name => tree.locator(":scope > ul > li").filter({ has: navigation.getByRole("button", { name: new RegExp("^" + name) }) });
    const button = (root, name) => root.getByRole("button", { name, exact: true });
    const development = server("Orders dev"), production = server("Orders prod");
    await development.getByRole("button", { name: /^Orders dev/ }).click();
    await button(development, "reporting").click();
    await button(development, "sales").click();
    const sales = button(development, "sales").locator("../..");
    const first = button(sales, "items");
    await first.press("End");
    await navigation.waitForFunction(() => document.activeElement?.textContent === "z_item");
    const late = button(sales, "z_item");
    await late.press("Enter");
    const strip = navigation.getByRole("tablist", { name: "Workspace documents" });
    const lateTab = strip.getByRole("tab", { name: "sales.z_item · Orders dev / reporting", exact: true });
    await lateTab.waitFor();
    const waitFocus = async tab => navigation.waitForFunction(id => document.activeElement?.id === id, await tab.getAttribute("id"));
    await waitFocus(lateTab);
    const latePanel = navigation.getByRole("tabpanel", { name: "sales.z_item · Orders dev / reporting", exact: true });
    assert.equal(await latePanel.getAttribute("aria-labelledby"), await lateTab.getAttribute("id"));
    assert.equal(await late.getAttribute("aria-current"), "true");

    await production.getByRole("button", { name: /^Orders prod/ }).click();
    await button(production, "orders").click();
    await button(production, "public").click();
    const prodItems = button(production, "items");
    await prodItems.click();
    const prodTab = strip.getByRole("tab", { name: "public.items · Orders prod / orders", exact: true });
    await waitFocus(prodTab);
    await button(production, "New table…").click();
    const designerTab = strip.getByRole("tab", { name: /New table.*Orders prod/ });
    await waitFocus(designerTab);
    const designerPanel = navigation.getByRole("tabpanel", { name: /New table.*Orders prod/ });
    assert.equal(await designerPanel.getAttribute("aria-labelledby"), await designerTab.getAttribute("id"));
    await designerTab.press("Delete");
    await designerTab.waitFor({ state: "detached" });
    await navigation.waitForFunction(() => document.activeElement?.id === "workspace-panel" && !!document.activeElement.closest('.connection-pane:not([hidden])'));
    await prodTab.click();
    assert.equal(await prodItems.getAttribute("aria-current"), "true");
    assert.equal(await sales.locator('[aria-current="true"][data-object-row]').count(), 0);
    await lateTab.click();
    const filter = sales.getByRole("searchbox");
    await filter.fill("items");
    await late.waitFor({ state: "detached" });
    await button(development, "sales").click();
    await button(development, "reporting").click();
    await development.getByRole("button", { name: /^Orders dev/ }).click();
    await lateTab.press("Shift+F10");
    await navigation.getByRole("menuitem", { name: "Reveal in Explorer" }).press("Enter");
    await navigation.waitForFunction(() => document.activeElement?.textContent === "z_item");
    assert.equal(await filter.inputValue(), "items");
    assert.equal(await late.getAttribute("aria-current"), "true");
    assert.equal(await prodItems.getAttribute("aria-current"), null);
    assert.equal(await lateTab.getAttribute("aria-selected"), "true");
    const devItems = button(sales, "items");
    await devItems.click();
    const devItemsTab = strip.getByRole("tab", { name: "sales.items · Orders dev / reporting", exact: true });
    await waitFocus(devItemsTab);
    await devItemsTab.press("Delete");
    await devItemsTab.waitFor({ state: "detached" });
    await waitFocus(lateTab);
    const opened = await navigation.evaluate(() => window.host.calls.filter(call => call.cmd === "workspace_open_database"));
    assert.equal(opened.length, 1);

    await late.click({ button: "right" });
    await navigation.getByRole("menuitem", { name: "Copy qualified name" }).click();
    assert.equal(await navigation.evaluate(() => window.copied), '"sales"."z_item"');
    await button(sales, "Actions for sales.z_item").tap();
    await navigation.getByRole("menuitem", { name: "Show in diagram" }).waitFor();
    await navigation.keyboard.press("Escape");
    assert.equal(await navigation.getByRole("menu").count(), 0);
    await button(sales, "Actions for sales.z_item").tap();
    await navigation.getByRole("menuitem", { name: "Transfer data…" }).click();
    const copy = navigation.getByRole("region", { name: "Transfer data" });
    const preselected = copy.getByRole("checkbox", { name: "sales.z_item", exact: true });
    await preselected.waitFor();
    assert.equal(await preselected.isChecked(), true);
    const source = await navigation.evaluate(() => window.host.calls.find(call => call.cmd === "data_movement_objects").args.endpoint);
    const reportingScope = await navigation.evaluate(() => [...window.host.spaces].find(([, space]) => space.current.target.database === "reporting")[0]);
    assert.equal(source.workspaceId, reportingScope);
    assert.match(source.sessionId, /^session-dev-reporting-/);
    const destination = copy.getByLabel("Destination connection");
    await destination.selectOption({ label: "Orders prod · PostgreSQL" });
    await copy.getByLabel("Destination database", { exact: true }).selectOption("orders");
    assert.equal(await copy.getByLabel("Source database", { exact: true }).inputValue(), "reporting");
    const destinationKey = await destination.inputValue();
    await lateTab.click();
    await button(tree, "Transfer data…").click();
    assert.equal(await preselected.isChecked(), true);
    assert.equal(await destination.inputValue(), destinationKey);
    await button(sales, "Actions for sales.z_item").tap();
    await navigation.getByRole("menuitem", { name: "Transfer data…" }).click();
    assert.equal(await preselected.isChecked(), true);
    assert.equal(await navigation.getByRole("dialog", { name: "Switch data movement?" }).count(), 0);
    await button(development, "Actions for reporting").tap();
    await navigation.getByRole("menuitem", { name: "Migrate schema and data…" }).click();
    const switchReview = navigation.getByRole("dialog", { name: "Switch data movement?" });
    await button(switchReview, "Keep current work").click();
    assert.equal(await destination.inputValue(), destinationKey);
    await button(development, "Actions for reporting").tap();
    await navigation.getByRole("menuitem", { name: "Migrate schema and data…" }).click();
    await button(switchReview, "Open new migration").click();
    const newMigration = navigation.getByRole("region", { name: "Migrate schema and data" });
    await newMigration.getByLabel("Add a source object").waitFor();
    assert.equal(await newMigration.getByLabel("Destination connection").inputValue(), "");
    await button(tree, "Transfer data…").click();
    await copy.getByLabel("Source connection").waitFor();
    assert.equal(await switchReview.count(), 0, "an unconfigured handoff can switch immediately");
    await copy.getByRole("button", { name: "Close", exact: true }).click();
    await button(development, "Actions for reporting").tap();
    await navigation.getByRole("menuitem", { name: "Transfer data…" }).click();
    await copy.getByRole("checkbox", { name: "public.items", exact: true }).waitFor();
    assert.equal(await copy.getByRole("checkbox", { checked: true }).count(), 0);
    const databaseSource = await navigation.evaluate(() => window.host.calls.filter(call => call.cmd === "data_movement_objects").at(-1).args.endpoint);
    assert.deepEqual(databaseSource, source);
    await copy.getByRole("button", { name: "Close", exact: true }).click();
    await button(development, "Actions for reporting").tap();
    await navigation.getByRole("menuitem", { name: "Migrate schema and data…" }).click();
    const migration = navigation.getByRole("region", { name: "Migrate schema and data" });
    await migration.getByLabel("Add a source object").waitFor();
    const migrationSource = await navigation.evaluate(() => window.host.calls.filter(call => call.cmd === "data_movement_objects").at(-1).args.endpoint);
    assert.deepEqual(migrationSource, source);
    assert.equal(await navigation.evaluate(() => window.host.calls.filter(call => call.cmd === "data_movement_start").length), 0);
  } finally { await navigation.close(); }

}
