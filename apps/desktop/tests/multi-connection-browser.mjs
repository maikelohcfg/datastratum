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
  if (window.hostDuplicateProfiles) for (const port of [5432, 5433]) {
    const target = profile("saved-" + port, "localhost", "work");
    target.fields.port = port;
    target.fields.environment = "production";
    saved.set(target.id, target);
  }
  if (window.hostManyProfiles) for (let i=0; i<12; i++) {
    const id = "staging-" + i;
    saved.set(id,profile(id,"Staging " + i,id));
  }
  if (window.hostTransferMariaDb) {
    const connection = profile("quality", "Shop-local", "");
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
  const handlers = new Map();
  let callbackId = 0;
  if (window.hostCloseFixture) {
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    host.triggerClose = payload => handlers.get(host.closeHandler)({ event: "workbench-close-review", payload });
  }
  const names = (names, limited = false, message = null) => ({ names, next: null, limited, message });
  window.__TAURI_INTERNALS__ = {
    ...(window.hostCloseFixture && {
      metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main" } },
      transformCallback(callback) { handlers.set(++callbackId, callback); return callbackId; },
    }),
    async invoke(cmd, args = {}, options) {
    const key = options?.headers?.["datastratum-workspace"] ?? null;
    host.calls.push({ cmd, args: structuredClone(args), key });
    if (window.hostCloseFixture) {
      if (cmd === "plugin:event|listen") {
        if (args.event === "workbench-close-review") host.closeHandler = args.handler;
        return args.handler;
      }
      if (cmd === "workbench_window_decide" && host.workChanged && args.discard) throw "Work changed";
      if (cmd === "plugin:event|unlisten" || cmd === "workbench_window_changes" || cmd === "workbench_window_decide"
        || cmd === "workbench_window_acknowledge") return;
    }
    if (cmd === "sqlserver_launcher") return false;
    if (cmd === "workbench_window_start") return null;
    if (cmd === "workbench_window_open") return;
    if (cmd === "profiles_list") {
      if (host.profileIssue) throw host.profileIssue;
      return structuredClone([...saved.values()]);
    }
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
        const file = entry.current.receipt;
        if (file && !file.sample) return [{ id: { workspaceId, sessionId: file.sessionId }, engine: "sqlite", name: file.name,
          database: "main", environment: "local", writeBlocker: null }];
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
    if (cmd === "data_movement_setups_list") return [];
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
        const path = host.nextFilePath ?? "/fixture/local.sqlite3";
        const file = { selectionId: "grant-" + ++host.serial, intent: args.intent, name: path.split(/[\\/]/u).at(-1), path };
        grants.set(file.selectionId, { file, key });
        return structuredClone(file);
      }
      case "sqlite_file_forget": grants.delete(args.selectionId); return;
      case "sqlite_sample_open": {
        if (host.sampleIssue) throw host.sampleIssue;
        if (space.current.state !== "disconnected") throw { kind: "busy", message: "Workspace occupied" };
        space.current = { state: "sqlite", receipt: { selectionId: "sample-selection", requestId: args.requestId,
          access: "read_write", sessionId: "sample-" + ++host.serial, name: "Sample shop", path: "", created: true,
          sample: true, sqliteVersion: "3.54.1", sizeBytes: "24576" } };
        if (host.loseSampleReply) { host.loseSampleReply = false; throw "Lost reply"; }
        return structuredClone(space.current);
      }
      case "sqlite_file_disconnect":
        space.current = { state: "disconnected" };
        if (host.cleanupFailure) throw { kind: "unavailable", message: "The temporary sample file could not be removed safely." };
        return structuredClone(space.current);
      case "sqlite_catalog_objects": {
        const pageId = "inventory-" + session + "-" + ++host.serial, schemaVersion = space.schemaVersion ?? 1;
        space[args.explorer ? "explorer" : "catalog"] = { pageId, schemaVersion };
        return { sessionId: session, pageId, schemaVersion, offset: 0, hasNext: false,
          objects: host.emptyCatalog ? [] : ["customers", "order_items", space.renamed ?? "orders", "products"].map(name => ({
            name, kind: "table", objectId: pageId + "-" + name, strict: false, withoutRowid: false, columnCount: 1,
          })) };
      }
      case "sqlite_catalog_columns":
        if (args.pageId !== space.catalog?.pageId || args.objectId !== args.pageId + "-orders") throw "Wrong table";
        return { sessionId: session, pageId: args.pageId, columnsPageId: "columns-" + session, objectId: args.objectId,
          schemaVersion: space.schemaVersion ?? 1, offset: 0, hasNext: false, hasPrevious: false,
          columns: [{ cid: 0, name: "id", declaredType: "INTEGER", notNull: true, pkPosition: 1, kind: "ordinary" }] };
      case "sqlite_catalog_validate": {
        if (args.pageId !== space.catalog?.pageId) throw { kind: "stale", message: "Page expired" };
        const changed = space.catalog.schemaVersion !== (space.schemaVersion ?? 1);
        // The native host retires both inventories before returning the error.
        if (changed) { delete space.catalog; delete space.explorer; }
        if (host.holdCatalog === key) {
          host.holdCatalog = null;
          await new Promise(resolve => { host.releaseCatalog = resolve; });
        }
        if (changed) throw { kind: "changed", message: "Reload objects" };
        return space.schemaVersion ?? 1;
      }
      case "sqlite_table_open": {
        if (args.requestId === space.releasedRequest) throw { kind: "closed", message: "Tab already closed" };
        if (![space.catalog?.pageId, space.explorer?.pageId].includes(args.pageId) || args.objectId !== args.pageId + "-orders")
          throw "Wrong grant";
        if (host.holdOpen === key) {
          host.holdOpen = null;
          await new Promise(resolve => { host.releaseOpen = resolve; });
        }
        if (space.data?.requestId === args.requestId) return structuredClone(space.data);
        const order = (id, customer, status, date) => ({ rowId: "row-" + id, readOnlyReason: null,
          values: [{ kind: "int64", value: id }, { kind: "int64", value: customer },
            { kind: "text", value: status }, { kind: "text", value: date }] });
        space.rows = [order("101", "1", "Shipped", "2026-11-25"), order("102", "2", "Processing", "2026-11-27")];
        space.data = { sessionId: session, requestId: args.requestId, dataId: "data-" + session, objectName: "orders",
          objectKind: "table", access: space.current.receipt.access, schemaVersion: 1, version: 1, page: 1,
          columns: ["id", "customer_id", "status", "ordered_on"].map((name, index) => ({
            name, declaredType: index < 2 ? "INTEGER" : "TEXT", editable: index > 0, insertable: true, nullable: false, hasDefault: false,
          })),
          keyColumns: [0], rows: space.rows, batch: { changes: [], version: 0 }, canDelete: true,
          query: { filters: [], order: [], limit: 25 }, batchReview: null, batchReceipt: null, batchVerification: null,
          hasNext: false, hasPrevious: false, limited: false, draft: null, receipt: null, readOnlyReason: null, readError: null };
        if (host.loseOpen) { host.loseOpen = false; throw "Lost opening reply"; }
        return structuredClone(space.data);
      }
      case "sqlite_table_grid": {
        if (args.command.kind !== "query" || args.dataId !== space.data.dataId || args.version !== space.data.version) throw "Unexpected sample change";
        const { query } = args.command;
        space.data.query = query;
        space.data.rows = space.rows.filter(row => query.filters.every(f => row.values[f.column].value === f.value.value));
        space.data.version++;
        return structuredClone(space.data);
      }
      case "sqlite_table_status": return structuredClone(space.data);
      case "sqlite_table_close":
        if (args.dataId !== space.data.dataId) throw "Wrong tab";
        space.releasedRequest = space.data.requestId;
        delete space.data;
        if (host.releaseWarning) {
          host.releaseWarning = false;
          throw { kind: "released", message: "Tab released with warning" };
        }
        return;
      case "sqlite_file_admit": {
        const grant = grants.get(args.selectionId);
        if (!grant || grant.key !== key) throw { kind: "stale", message: "Choose the file again." };
        grants.delete(args.selectionId);
        space.current = { state: "sqlite", receipt: { selectionId: args.selectionId, requestId: args.requestId, access: args.access,
          sessionId: "local-" + ++host.serial, name: grant.file.name, path: grant.file.path, created: false,
          sqliteVersion: "3.54.1", sizeBytes: "8192" } };
        return structuredClone(space.current);
      }
      case "sqlite_editor_open": return { sessionId: session, requestId: args.requestId, editorId: "sqlite-editor-" + ++host.serial, access: space.current.receipt.access,
        transaction: "idle", autocommit: true, available: true, batch: null };
      default: throw "Not available in this synthetic host: " + cmd;
    }
  } };
}

// Same basename, different directories. Both file sessions need a health check,
// but only the foreground document should ask for its catalog or grid again.
async function verifySqliteChecks(files) {
  const branch = name => files.locator("#window-explorer > ul > li").filter({
    has: files.getByRole("button", { name: "Close " + name + "/orders.db", exact: true }),
  });
  const catalog = name => branch(name).getByRole("button", { name: "Database catalog", exact: true });
  const inspect = files.getByRole("button", { name: "Inspect table orders", exact: true });
  const checks = () => files.evaluate(() => window.host.calls.slice(window.host.startChecks)
    .filter(c => c.cmd === "sqlite_catalog_validate" || c.cmd === "sqlite_table_status")
    .map(c => [c.cmd, c.key, c.args.sessionId]));
  const focus = () => files.evaluate(() => {
    window.host.startChecks = window.host.calls.length;
    window.dispatchEvent(new Event("focus"));
  });
  const [dev, prod] = await files.evaluate(() => [...window.host.spaces].filter(([, s]) => s.current.state === "sqlite")
    .map(([key, s]) => [key, s.current.receipt.sessionId]));
  assert.notEqual(dev[1], prod[1]);
  await catalog("development").click();
  await inspect.waitFor();
  await catalog("production").click();
  await inspect.waitFor();
  const startBrowse = async () => {
    await inspect.click();
    await files.evaluate(key => { window.host.holdOpen = key; delete window.host.releaseOpen; }, prod[0]);
    await files.getByRole("button", { name: "Browse data", exact: true }).click();
    await files.waitForFunction(() => typeof window.host.releaseOpen === "function");
  };
  // A pending detail action must not take over a new search after leaving and returning.
  await startBrowse();
  await catalog("development").click();
  await inspect.waitFor();
  await catalog("production").click();
  const search = files.getByRole("searchbox", { name: "Search tables and views", exact: true });
  await search.fill("cust");
  await files.evaluate(() => {
    window.host.startChecks = window.host.calls.length;
    window.host.releaseWarning = true;
    window.host.releaseOpen();
  });
  await files.waitForFunction(() => window.host.calls.slice(window.host.startChecks).some(c =>
    c.cmd === "sqlite_table_close" || c.cmd === "sqlite_table_status"));
  const late = await files.evaluate(() => window.host.calls.slice(window.host.startChecks)
    .filter(c => c.cmd.startsWith("sqlite_table_")).map(c => [c.cmd, c.key, c.args.sessionId]));
  assert.deepEqual(late, [["sqlite_table_close", ...prod]], "retire only the late tab and leave the search alone");
  assert.ok(await search.evaluate(n => document.activeElement === n && n.value === "cust"));
  await files.getByText("Tab released with warning", { exact: true }).waitFor();
  await search.clear();
  await inspect.waitFor();

  const tree = branch("development");
  const filter = tree.getByRole("searchbox", { name: "Search Explorer tables and views" });
  await filter.fill("orders");
  await files.evaluate(([hidden, visible]) => {
    window.host.spaces.get(hidden).schemaVersion = 2;
    window.host.spaces.get(hidden).renamed = "orders_revised";
    window.host.holdCatalog = visible;
  }, [dev[0], prod[0]]);
  await focus();
  await files.locator(".connection-pane:not([hidden])").getByText("Checking catalog…", { exact: true }).waitFor();
  await files.waitForFunction(() => typeof window.host.releaseCatalog === "function");
  assert.deepEqual(await checks(), [["sqlite_catalog_validate", ...prod]], "only validate the visible file");
  await files.evaluate(() => window.host.releaseCatalog());
  await inspect.waitFor();
  assert.deepEqual(await checks(), [["sqlite_catalog_validate", ...prod]]);
  const health = await files.evaluate(() => window.host.calls.slice(window.host.startChecks)
    .filter(c => c.cmd === "workbench_context").map(c => c.key));
  assert.deepEqual(health.sort(), [dev[0], prod[0]].sort());

  await catalog("development").click();
  await files.getByRole("alert").getByText("Schema changed").waitFor();
  assert.equal(await inspect.count(), 0, "a stale catalog must stay hidden");
  assert.deepEqual(await checks(), [["sqlite_catalog_validate", ...prod], ["sqlite_catalog_validate", ...dev]]);
  await files.getByRole("button", { name: "Reload objects" }).click();
  await files.getByRole("button", { name: "Inspect table orders_revised" }).waitFor();
  await tree.getByRole("button", { name: "orders_revised", exact: true }).waitFor();
  assert.equal(await tree.getByRole("button", { name: "orders", exact: true }).count(), 0);
  assert.equal(await filter.inputValue(), "orders");
  const refreshes = await files.evaluate(() => window.host.calls.slice(window.host.startChecks)
    .filter(c => c.cmd === "sqlite_catalog_objects" && c.args.explorer).map(c => c.key));
  assert.deepEqual(refreshes, [dev[0]], "renew only the affected Explorer inventory");
  // A manual refresh may be the first indication of another schema change.
  await files.evaluate(key => {
    const space = window.host.spaces.get(key);
    space.schemaVersion = 3;
    space.renamed = "orders_final";
  }, dev[0]);
  await files.getByRole("button", { name: "Refresh catalog" }).click();
  await files.getByRole("button", { name: "Inspect table orders_final" }).waitFor();
  await tree.getByRole("button", { name: "orders_final", exact: true }).waitFor();
  assert.equal(await filter.inputValue(), "orders");

  // A changed reply can arrive after switching away. The next visit receives
  // stale for this retired page, and must repair Explorer without a manual reload.
  await files.evaluate(key => {
    const space = window.host.spaces.get(key);
    space.schemaVersion = 4;
    space.renamed = "orders_current";
    window.host.holdCatalog = key;
    delete window.host.releaseCatalog;
  }, dev[0]);
  await focus();
  await files.waitForFunction(() => typeof window.host.releaseCatalog === "function");
  await catalog("production").click();
  await inspect.waitFor();
  await files.evaluate(() => window.host.releaseCatalog());
  await catalog("development").click();
  await files.getByRole("alert").getByText("Catalog page expired").waitFor();
  await tree.getByRole("button", { name: "orders_current", exact: true }).waitFor({ timeout: 2400 });
  assert.equal(await tree.getByRole("button", { name: "orders_final", exact: true }).count(), 0);

  await catalog("production").click();
  await inspect.click();
  await files.evaluate(() => { window.host.loseOpen = true; });
  await files.getByRole("button", { name: "Browse data", exact: true }).click();
  await files.getByText("Lost opening reply", { exact: true }).waitFor();

  // Returning focus to an unchanged catalog is not a new visit. Keep the open.
  await startBrowse();
  const requests = await files.evaluate(() => window.host.calls.filter(c => c.cmd === "sqlite_table_open").map(c => c.args.requestId));
  assert.equal(requests.length, 3);
  assert.notEqual(requests[0], requests[1], "a released tab must never reuse its opening request");
  assert.equal(requests[1], requests[2], "recover a lost opening reply by the same ID");
  await files.evaluate(key => {
    window.host.holdCatalog = key;
    delete window.host.releaseCatalog;
  }, prod[0]);
  await focus();
  await files.waitForFunction(() => typeof window.host.releaseCatalog === "function");
  await files.locator(".connection-pane:not([hidden])").getByText("Checking catalog…", { exact: true }).waitFor();
  await files.evaluate(() => window.host.releaseCatalog());
  await inspect.waitFor();
  assert.deepEqual(await checks(), [["sqlite_catalog_validate", ...prod]]);
  await files.evaluate(() => window.host.releaseOpen());
  await files.waitForFunction(() => window.host.calls.slice(window.host.startChecks)
    .some(c => c.cmd === "sqlite_table_close" || c.cmd === "sqlite_table_status"));
  assert.deepEqual(await checks(), [["sqlite_catalog_validate", ...prod], ["sqlite_table_status", ...prod]],
    "a successful passive check must not lose the pending open");
  const cell = files.getByRole("gridcell", { name: /^status, row 1, Shipped/ });
  await cell.waitFor();
  await focus();
  await files.waitForFunction(() => window.host.calls.slice(window.host.startChecks).some(c => c.cmd === "sqlite_table_status"));
  await cell.waitFor();
  assert.deepEqual(await checks(), [["sqlite_table_status", ...prod]]);

  // Renewing grants for the same name must not replay a previous Reveal.
  await files.getByRole("button", { name: "Reveal in Explorer", exact: true }).click();
  const revealed = branch("production").getByRole("button", { name: "orders", exact: true });
  await files.waitForFunction(node => node === document.activeElement, await revealed.elementHandle());
  await catalog("production").click();
  await inspect.waitFor();
  await files.evaluate(key => { window.host.spaces.get(key).schemaVersion = 2; }, prod[0]);
  const refresh = files.getByRole("button", { name: "Refresh catalog", exact: true });
  await refresh.focus();
  await focus();
  await files.getByRole("alert").getByText("Schema changed").waitFor();
  await files.waitForFunction(() => window.host.calls.slice(window.host.startChecks)
    .some(c => c.cmd === "sqlite_catalog_objects" && c.args.explorer));
  await revealed.waitFor();
  await files.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  assert.ok(await refresh.evaluate(node => node === document.activeElement), "renewal preserves keyboard focus");

  // Even a one-field change to a fresh receipt with the same session ID
  // must reach the screen. Only identical health replies can be reused.
  await branch("production").getByRole("button", { name: "Connection details", exact: true }).click();
  const receipt = files.getByRole("region", { name: "SQLite connection receipt" });
  await receipt.getByText("8,192 bytes", { exact: true }).waitFor();
  await files.evaluate(key => { window.host.spaces.get(key).current.receipt.sizeBytes = "16384"; }, prod[0]);
  await focus();
  await receipt.getByText("16,384 bytes", { exact: true }).waitFor();
  assert.deepEqual(await checks(), [], "checking the receipt leaves hidden catalogs and tables idle");
}

export async function verifyMultiConnection(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  const explorer = page.getByRole("complementary", { name: "Explorer" });
  const strip = page.getByRole("navigation", { name: "Open documents" }).getByRole("tablist", { name: "Workspace documents" });
  const tabs = strip.getByRole("tab");
  const selected = strip.getByRole("tab", { selected: true });
  const dev = explorer.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) });
  const prod = explorer.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({ has: page.getByRole("button", { name: /^Orders prod/ }) });
  const visible = page.locator(".connection-pane:not([hidden])");
  const query = explorer.getByRole("button", { name: "New SQL for selected database" });
  const splitter = explorer.getByRole("separator", { name: "Explorer width" });
  const calls = command => page.evaluate(cmd => window.host.calls.filter(call => call.cmd === cmd), command);
  try {
    await page.addInitScript({ content: "window.hostCloseFixture = true; (" + multiHost.toString() + ")();" });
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
    await page.waitForFunction(() => window.host.calls.some(c => c.cmd === "workbench_window_changes" && c.args.pending));
    const activeTransaction = (await calls("workbench_window_changes")).length;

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
      await explorer.locator("#window-explorer").evaluate(element => { element.scrollTop = 0; });
      await page.screenshot({ path: process.env.DATASTRATUM_EXPLORER_SCREENSHOT });
    }

    await query.click();
    const production = strip.getByRole("tab", { name: /query-1.sql.*Orders prod.*orders/ });
    await production.waitFor();
    assert.equal(await selected.getAttribute("aria-controls"), "workspace-pane-" + prodKey);
    const sqlPanel = visible.getByRole("tabpanel", { name: /query-1.sql.*Orders prod.*orders/ });
    assert.equal(await sqlPanel.getAttribute("aria-labelledby"), await production.getAttribute("id"));
    assert.ok(await sqlPanel.evaluate(node => !node.parentElement.closest('[role="tabpanel"]')),
      "only the document is announced as a panel, with the correct connection");
    assert.equal(await tabs.count(), 2);
    assert.equal((await calls("workbench_window_changes")).length, activeTransaction,
      "a clean editor must not clear the transaction in a hidden workspace");
    await page.evaluate(() => {
      window.host.workChanged = true;
      window.host.triggerClose({ ticket: "stale", quit: false, windows: 1 });
    });
    await page.getByRole("button", { name: "Discard and close" }).click();
    await page.getByText("The window stayed open.", { exact: false }).waitFor();
    await page.locator(".window-work-warning").getByRole("button", { name: "Dismiss" }).click();
    assert.equal((await calls("workspace_close")).length, 0);
    assert.equal((await calls("editor_start")).length, 1);
    assert.equal(await selected.getAttribute("aria-controls"), "workspace-pane-" + prodKey);
    await dev.getByRole("button", { name: "orders", exact: true }).click();
    assert.equal(await query.getAttribute("title"), "New SQL · Orders dev / orders");
    const runOn = visible.getByRole("group", { name: /^Run on Orders prod \/ orders/ });
    await runOn.locator('[data-environment="production"]').waitFor();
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
    assert.equal((await calls("workbench_window_changes")).length, activeTransaction,
      "disconnecting the first workspace must leave the other unsaved query protected");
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

  const savedHome = await browser.newPage({viewport: {width: 760, height: 500}});
  watch(savedHome);
  try {
    await savedHome.addInitScript({ content: "window.hostBlankFixture = window.hostSavedFixture = window.hostManyProfiles = true; (" + multiHost.toString() + ")();" });
    await savedHome.goto(origin);
    const log = () => savedHome.evaluate(() => window.host.calls.map(call => call.cmd));
    const search = savedHome.getByRole("searchbox",{name:"Find a saved connection"});
    await search.fill("production");
    const archive = savedHome.getByRole("button",{name:"Connect Archive",exact:true});
    assert.equal(await archive.count(),0);
    await savedHome.getByRole("button",{name:"Connect Orders prod",exact:true}).waitFor();
    await search.fill("archive");
    assert(!(await log()).includes("profile_connect"));
    await archive.click();
    const results = savedHome.getByRole("region",{name:"Connected Home"});
    await results.getByRole("button",{name:"Open data for items",exact:true}).waitFor();
    assert.equal((await log()).filter(cmd => cmd === "schema_objects").length, 1);
    assert(!(await log()).includes("table_open"), "connecting must not read row data");
    const find = results.getByRole("searchbox");
    await find.fill("absent");
    await find.press("Enter");
    assert(!(await log()).includes("table_open"));
    await find.fill("ite");
    await find.press("Enter");
    await savedHome.waitForFunction(() => window.host.calls.some(call => call.cmd === "table_page"));
    assert.equal((await log()).filter(cmd => cmd === "table_open").length, 1);
    assert.equal((await log()).filter(cmd => cmd === "table_page").length, 1);
  } finally {
    await savedHome.close();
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
    await blank.getByRole("region", { name: "Home", exact: true }).getByRole("heading", { name: "Set up your first connection" }).waitFor();
    assert.equal(await blank.getByRole("region", { name: "Output" }).count(), 0);
    for (const engine of ["PostgreSQL","MySQL","MariaDB","SQL Server","MongoDB","Redis","Valkey"]) {
      assert(await blank.getByRole("button",{name:"Set up " + engine,exact:true}).isVisible());
    }
    assert.equal(await blank.evaluate(() => window.host.calls.filter(c => c.cmd === "sqlite_sample_open").length), 0);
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

  const files = await browser.newPage({ viewport: { width: 1200, height: 720 } });
  watch(files);
  try {
    await files.addInitScript({ content: "window.hostBlankFixture = true; (" + multiHost.toString() + ")();" });
    await files.goto(origin);
    const button = name => files.getByRole("button", { name, exact: true });
    for (const directory of ["development", "production"]) {
      await files.evaluate(dir => { window.host.nextFilePath = "/fixture/" + dir + "/orders.db"; }, directory);
      await button(directory === "development" ? "Create a connection" : "New connection").click();
      await button("SQLite").click();
      await button("Choose file…").click();
      await files.getByRole("radio", { name: /Read and write/ }).check();
      await button("Open database").click();
      const branch = files.locator("#window-explorer > ul > li").filter({
        has: button("Close " + (directory === "production" ? "production/" : "") + "orders.db"),
      });
      await branch.getByRole("button", { name: "New SQL editor", exact: true }).click();
      await files.getByRole("group", { name: directory === "production" ? /Run on production\/orders.db/ : /Run on orders.db/ }).waitFor();
    }
    const tab = name => files.getByRole("tab", { name: "Query 1 · " + name, exact: true });
    const run = name => files.getByRole("group", { name: "Run on " + name + " / main", exact: false });
    await run("production/orders.db").waitFor();
    for (const name of ["development/orders.db", "production/orders.db"]) {
      await button("Close " + name).waitFor();
      await tab(name).click();
      await run(name).waitFor();
    }
    await verifySqliteChecks(files);
    await button("Close development/orders.db").click();
    await files.getByRole("dialog", { name: "Disconnect development/orders.db?" }).waitFor();
    await button("Keep editing").click();
    await button("Transfer data…").click();
    for (const side of ["Source", "Destination"]) {
      const select = files.getByRole("combobox", { name: side + " connection", exact: true });
      await select.locator("option", { hasText: "production/orders.db" }).waitFor({ state: "attached" });
      assert.equal(await select.locator("option", { hasText: "development/orders.db" }).count(), 1);
    }
    assert.ok(!(await files.locator("body").innerText()).includes("/fixture/"), "no full path in the transfer chooser");
  } finally {
    await files.close();
  }

  const storage = await browser.newPage({ viewport: { width: 900, height: 620 } });
  watch(storage);
  try {
    await storage.addInitScript({ content: "window.hostBlankFixture = true; (" + multiHost.toString() + ")();" +
      "window.host.profileIssue = 'local profile storage is unavailable';" +
      "window.host.sampleIssue = { kind: 'permission', message: 'The sample needs a private temporary folder.' };" });
    await storage.goto(origin);
    const home = storage.getByRole("region", { name: "Home", exact: true });
    const explorer = storage.getByRole("complementary", { name: "Explorer" });
    for (const view of [home, explorer]) await view.getByText(/Can’t access saved profiles/).waitFor();
    const open = home.getByRole("button", { name: "Try a sample database" });
    await open.click();
    await storage.getByText(/sample needs a private temporary folder/).waitFor();
    await storage.evaluate(() => {
      window.host.profileIssue = "/fixture/private/path";
      window.host.sampleIssue = "lost reply";
    });
    await explorer.getByRole("button", { name: "Reload profiles" }).click();
    await home.getByText(/Couldn’t load saved profiles/).waitFor();
    assert.ok(!(await storage.locator("body").innerText()).includes("/fixture/private"));
    await open.click();
    await storage.getByText(/Check Explorer before trying again/).waitFor();
    assert.equal(await storage.evaluate(() => window.host.calls.filter(c => c.cmd === "sqlite_sample_open").length), 2);
    await storage.evaluate(() => { window.host.profileIssue = null; });
    await home.getByRole("button", { name: "Reload profiles" }).click();
    await home.getByRole("heading", { name: "Set up your first connection" }).waitFor();
    assert.equal(await storage.getByRole("button", { name: "Reload profiles" }).count(), 0);
    await storage.evaluate(() => { window.host.emptyCatalog = true; });
    await home.getByRole("button", { name: "SQLite file", exact: true }).click();
    const localFile = storage.getByRole("dialog", { name: "Open database file" });
    await localFile.getByRole("button", { name: "Choose file…" }).click();
    await localFile.getByRole("radio", { name: "Read and write" }).check();
    await localFile.getByRole("button", { name: "Open database" }).click();
    await explorer.getByText(/Use New SQL editor to run CREATE TABLE/).waitFor();
    await explorer.getByRole("button", { name: "New SQL editor", exact: true }).click();
    await storage.getByRole("textbox", { name: "SQL editor Query 1", exact: true }).waitFor();
    assert.equal(await storage.evaluate(() => window.host.calls.filter(c => c.cmd === "sqlite_editor_run").length), 0);
  } finally {
    await storage.close();
  }

  const sample = await browser.newPage({ viewport: { width: 760, height: 500 } });
  watch(sample);
  try {
    await sample.addInitScript({ content: "window.hostBlankFixture = window.hostCloseFixture = true; (" + multiHost.toString() + ")();window.host.loseSampleReply = true;" });
    await sample.goto(origin);
    const button = name => sample.getByRole("button", { name, exact: true });
    const focused = target => target.evaluate(node => node === document.activeElement);
    await button("Try a sample database").waitFor();
    await sample.keyboard.press("Tab");
    const skip = button("Skip to workspace");
    assert.ok(await focused(skip));
    assert.equal(await sample.getByRole("tabpanel").count(), 0, "no document panel before a document opens");
    assert.ok(await skip.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.top >= 0 && r.left >= 0 && r.bottom <= innerHeight && r.right <= innerWidth;
    }), "the first Tab reveals the workspace shortcut");
    await sample.keyboard.press("Enter");
    for (const engine of ["PostgreSQL", "MySQL", "MariaDB", "SQL Server", "MongoDB", "Redis", "Valkey"]) {
      assert.ok(await focused(button("Set up " + engine)), "keyboard setup for " + engine);
      await sample.keyboard.press("Tab");
    }
    assert.ok(await focused(button("Try a sample database")));
    assert.ok(!await sample.evaluate(() => window.host.calls.some(c => c.cmd === "sqlite_sample_open")),
      "the shortcut only moves focus");
    await sample.getByRole("group", { name: "Open a local file" }).waitFor();
    await button("SQLite file").click();
    await sample.getByRole("dialog", { name: "Open database file" }).waitFor();
    await sample.keyboard.press("Escape");
    await button("Try a sample database").click();
    await button("View orders").waitFor();
    const calls = () => sample.evaluate(() => window.host.calls);
    const opens = (await calls()).filter(c => c.cmd === "sqlite_sample_open");
    assert.equal(opens.length, 1, "reconcile the missing reply without opening another sample");
    assert.deepEqual(Object.keys(opens[0].args), ["requestId"]);
    assert.ok(!(await calls()).some(c => /^(profile_credential|profile_connect|sqlite_file_pick|sqlite_file_admit)$/.test(c.cmd)));
    await button("View orders").press("Enter");
    await sample.getByRole("gridcell", { name: /Shipped/ }).waitFor();
    assert.equal(await sample.getByRole("tabpanel").count(), 1, "one table document");
    assert.equal(await sample.getByRole("tabpanel").getAttribute("aria-labelledby"),
      await sample.getByRole("tab", { selected: true }).getAttribute("id"));
    assert.equal((await calls()).filter(c => c.cmd === "sqlite_table_open").length, 1);
    await sample.waitForFunction(() => document.activeElement?.matches('[role="gridcell"][data-cell="0-0"]'));
    const first = sample.getByRole("gridcell", { name: /^id, row 1,/ });
    assert.ok(await first.evaluate(cell => {
      const row = cell.getBoundingClientRect(), clip = cell.closest(".mt-grid-clip").getBoundingClientRect();
      const header = cell.closest("table").querySelector("th").getBoundingClientRect();
      return row.top >= Math.max(header.bottom, clip.top) - 1 && row.bottom <= Math.min(innerHeight, clip.bottom) + 1;
    }), "at least the first complete row fits below the sticky header");
    await sample.keyboard.press("ArrowRight");
    await sample.keyboard.press("ArrowRight");
    const status = sample.getByRole("gridcell", { name: /^status, row 1, Shipped/ });
    assert.ok(await focused(status));
    await sample.keyboard.press("Shift+F10");
    const byValue = sample.getByRole("menuitem", { name: "Filter by this value…" });
    await byValue.waitFor();
    const itemCount = await sample.getByRole("menuitem").count();
    for (let i = 0; i < itemCount && !await focused(byValue); i++) await sample.keyboard.press("ArrowDown");
    assert.ok(await focused(byValue));
    await sample.keyboard.press("Enter");
    const dialog = sample.getByRole("dialog", { name: "Filter status" });
    await dialog.waitFor();
    const valueInput = sample.getByRole("textbox", { name: "Filter value 1" });
    assert.equal(await valueInput.inputValue(), "Shipped");
    assert.ok(await focused(valueInput), "a cell filter opens on the value");
    await sample.keyboard.press("Escape");
    await dialog.waitFor({ state: "hidden" });
    await sample.waitForFunction(() => document.activeElement?.getAttribute("aria-label")?.startsWith("status, row 1,"));
    assert.ok(await focused(status));
    await sample.setViewportSize({ width: 1200, height: 740 });
    await button("Sort rows").click();
    const sortColumn = n => sample.getByLabel("Sort column " + n, { exact: true });
    // Focus moves after the next frame once a row is added or removed.
    const focusedSoon = async target => {
      for (let attempt = 0; attempt < 20 && !await focused(target); attempt++) await sample.waitForTimeout(25);
      return focused(target);
    };
    assert.ok(await focusedSoon(sortColumn(1)), "the sort form opens on its first column");
    await button("Remove sort 1").press("Enter");
    assert.ok(await focusedSoon(button("Add sort column")));
    await button("Add sort column").press("Enter");
    assert.ok(await focusedSoon(sortColumn(1)));
    await button("Add sort column").press("Enter");
    assert.ok(await focusedSoon(sortColumn(2)));
    await button("Remove sort 2").press("Enter");
    assert.ok(await focusedSoon(sortColumn(1)));
    await button("Cancel").click();
    await button("Filter rows").click();
    assert.ok(await focused(sample.getByLabel("Filter column 1", { exact: true })), "the filter form opens on its first column");
    await sample.keyboard.press("Tab");
    assert.ok(await focused(sample.getByRole("combobox", { name: "Filter operator 1" })));
    await sample.keyboard.press("Tab");
    await sample.keyboard.type("not a number");
    await button("Apply filter").click();
    assert.ok(await focused(valueInput), "return to an invalid number");
    assert.equal(await valueInput.getAttribute("aria-invalid"), "true");
    await valueInput.fill("101");
    await sample.getByRole("combobox", { name: "Filter operator 1" }).selectOption("between");
    await button("Apply filter").click();
    const upper = sample.getByRole("textbox", { name: "Filter upper bound 1" });
    assert.ok(await focused(upper), "return to the missing upper bound");
    assert.equal(await upper.getAttribute("aria-describedby"), await sample.getByRole("alert").getAttribute("id"));
    // The page-size preference may reload rows. No filter may reach native code yet.
    const filteredGrid = c => c.cmd === "sqlite_table_grid" && c.args.command.query.filters.length > 0;
    assert.ok(!(await calls()).some(filteredGrid));
    await sample.getByLabel("Filter column 1", { exact: true }).click();
    await sample.getByRole("combobox", { name: "Search filter column 1", exact: true }).fill("status");
    await sample.getByRole("option", { name: /^status / }).click();
    await sample.getByRole("combobox", { name: "Filter operator 1" }).selectOption("eq");
    await sample.getByRole("textbox", { name: "Filter value 1" }).fill("Shipped");
    await button("Apply filter").click();
    await button("Filter rows (1)").waitFor();
    const filtered = (await calls()).find(filteredGrid);
    assert.deepEqual(filtered.args.command.query.filters, [{ column: 2, operator: "eq", value: { kind: "text", value: "Shipped" } }]);
    assert.equal(await sample.getByRole("gridcell", { name: /Processing/ }).count(), 0);
    const shipped = sample.getByRole("gridcell", { name: /Shipped/ });
    const protections = async () => (await calls()).filter(c => c.cmd === "workbench_window_changes").map(c => c.args);
    // Closing the window removes the temporary sample, so the open sample is unfinished work.
    const beforeEdit = await protections();
    assert.deepEqual(beforeEdit.at(-1), { pending: true });
    await shipped.press("F2");
    const entry = sample.getByRole("textbox", { name: "Value for status", exact: true });
    await entry.fill("");
    await entry.pressSequentially("Pending");
    assert.deepEqual((await protections()).slice(beforeEdit.length), []);
    const requestClose = payload => sample.evaluate(p => window.host.triggerClose(p), payload);
    const single = { ticket: "first", quit: false, windows: 1 };
    await requestClose(single);
    // Two questions that arrive before the page renders need only one confirmation, so wait for the first.
    await sample.waitForFunction(() => window.host.calls.some(c => c.cmd === "workbench_window_acknowledge"));
    await requestClose(single);
    const closeWindow = sample.getByRole("dialog", { name: "Close this window?" });
    assert.equal(await closeWindow.getAttribute("aria-describedby"), await closeWindow.locator("p").getAttribute("id"));
    assert.match(await closeWindow.locator("p").innerText(), /unfinished work in this window/);
    assert.ok(await focused(closeWindow.getByRole("button", { name: "Keep editing" })));
    await sample.keyboard.press("Escape");
    await closeWindow.waitFor({ state: "hidden" });
    assert.equal(await entry.inputValue(), "Pending");
    assert.ok(await focused(entry));
    await requestClose({ ticket: "second", quit: true, windows: 2 });
    const quit = sample.getByRole("dialog", { name: "Quit DataStratum?" });
    assert.match(await quit.innerText(), /2 windows/);
    await quit.getByRole("button", { name: "Discard and quit" }).click();
    await quit.waitFor({ state: "hidden" });
    // The page confirms each question it shows, so native code never asks a second time.
    assert.deepEqual((await calls()).filter(c => c.cmd === "workbench_window_acknowledge").map(c => c.args.ticket),
      ["first", "first", "second"]);
    assert.deepEqual((await calls()).filter(c => c.cmd === "workbench_window_decide").map(c => c.args),
      [{ ticket: "first", discard: false }, { ticket: "second", discard: true }]);
    assert.equal(await entry.inputValue(), "Pending", "native close can still be canceled by the job review");
    await entry.press("Escape");
    await entry.waitFor({ state: "hidden" });
    await shipped.waitFor();
    assert.deepEqual((await protections()).at(-1), { pending: true }, "the sample itself stays unfinished");
    assert.equal((await calls()).filter(filteredGrid).length, 1, "Cancel only discarded the edit");
    assert.ok((await calls()).filter(c => c.cmd.startsWith("sqlite_")).every(c => c.key === opens[0].key));
    await button("Close Table Data").click();
    await button("View orders").waitFor();
    await button("Disconnect").click();
    const review = sample.getByRole("dialog", { name: "Discard this sample?" });
    await review.getByRole("button", { name: "Keep editing" }).click();
    assert.ok(!(await calls()).some(c => c.cmd === "sqlite_file_disconnect"));
    await button("Disconnect").click();
    await review.getByRole("button", { name: "Disconnect" }).click();
    await button("Try a sample database").waitFor();
    assert.deepEqual((await protections()).at(-1), { pending: false }, "a removed sample leaves nothing to protect");
    assert.ok(!(await calls()).some(c => c.cmd === "sqlite_table_apply" || c.cmd === "sqlite_editor_run"));
    await sample.evaluate(() => { window.host.cleanupFailure = true; });
    await button("Try a sample database").click();
    await button("Disconnect").click();
    await review.getByRole("button", { name: "Disconnect" }).click();
    await sample.getByText(/temporary sample file could not be removed safely/).waitFor();
    await button("Try a sample database").waitFor();
  } finally {
    await sample.close();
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
    const server = name => tree.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({ has: navigation.getByRole("button", { name: new RegExp("^" + name) }) });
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
    const lateTab = strip.getByRole("tab", { name: "z_item · sales · Orders dev / reporting", exact: true });
    await lateTab.waitFor();
    const waitFocus = async tab => navigation.waitForFunction(id => document.activeElement?.id === id, await tab.getAttribute("id"));
    await waitFocus(lateTab);
    const latePanel = navigation.getByRole("tabpanel", { name: "z_item · sales · Orders dev / reporting", exact: true });
    assert.equal(await latePanel.getAttribute("aria-labelledby"), await lateTab.getAttribute("id"));
    assert.equal(await late.getAttribute("aria-current"), "true");

    await production.getByRole("button", { name: /^Orders prod/ }).click();
    await button(production, "orders").click();
    await button(production, "public").click();
    const prodItems = button(production, "items");
    await prodItems.click();
    const prodTab = strip.getByRole("tab", { name: "items · public · Orders prod / orders", exact: true });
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
    const devItemsTab = strip.getByRole("tab", { name: "items · sales · Orders dev / reporting", exact: true });
    await waitFocus(devItemsTab);
    const actions = navigation.getByRole("group", { name: "Document actions" });
    for (const tab of [devItemsTab, prodTab]) {
      const id = await tab.getAttribute("id");
      assert.equal(await actions.locator(`button[aria-describedby="${id}"]`).count(), 1);
    }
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
