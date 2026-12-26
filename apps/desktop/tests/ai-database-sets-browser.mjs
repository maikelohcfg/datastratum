import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

function databaseSetHost() {
  const native = window.__TAURI_INTERNALS__, invoke = native.invoke;
  const host = window.host;
  const client = { id: "sets-assistant", label: "Database sets assistant", keyFingerprint: "c".repeat(64),
    clientKeyFingerprint: null, connected: true, status: "paired", grant: null };
  const sets = new Map(), grants = new Map(), sqlGrants = new Map(), scopes = new Map(), reviews = new Map(), pending = new Map();
  const callbacks = new Map(), accepted = new Map();
  const fixture = window.databaseSetsFixture = { calls: [], menu: null, inventoryRevision: 0, inspectError: "", futureDatabase: "", failReplacement: false };
  const expiry = minutes => typeof minutes === "number" ? new Date(Date.now() + minutes * 60_000).toISOString() : null;
  fixture.enableSavedPreference = () => {
    const entry = (connectionId, connectionName, environment, database, schema, navigate, minutes) => ({
      connectionId, connectionName, environment, engine:"postgresql", connectionRevision:1, database:null, options:null,
      selection:{ mode:"selected", databases:[database], overrides:[], defaults:{
        permissions:{ schema, navigate, sql:"block", explain:"block", monitoring:"block", propose:"block" },
        capabilities:navigate==="block" ? ["schema"] : ["schema","navigate"],
        objects:null, minutes, caps:{maxRows:50,maxBytes:16384,timeoutSeconds:10}, automaticRelease:false,
      } },
    });
    fixture.preference = {id:"multi-pref",name:"Two exact server preferences",entries:[
      entry("archive", "Archive", "development", "warehouse_179", "ask", "block", 15),
      entry("prod", "Orders prod", "production", "orders", "allow", "ask", 60),
    ]};
  };
  let serial = 0;
  const id = type => type + "-" + ++serial;
  const systemDatabases = new Set(["postgres", "template1", "information_schema"]);
  function names(connection) {
    if (connection === "archive") return ["archive", "analytics_secondary", ...Array.from({ length: 180 }, (_, i) =>
      "warehouse_" + String(i).padStart(3, "0")), "postgres", "template1"];
    if (connection === "prod") return ["orders", "orders_history", "postgres", ...Array.from({ length: 13 }, (_, i) =>
      "snapshot_" + String(i).padStart(2, "0"))];
    return ["information_schema", ...(fixture.futureDatabase ? [fixture.futureDatabase] : []),
      ...(fixture.includeSqlSibling ? ["quality_sibling"] : [])];
  }
  function targetFor(workspace) {
    return host.spaces.get(workspace)?.current.target;
  }
  function scopeCurrent(scope) {
    const target = targetFor(scope.workspaceId);
    return target?.sessionId === scope.sessionId && target.connectionId === scope.connectionId
      && target.connectionRevision === scope.connectionRevision;
  }
  function member(server, database, options) {
    const elevated = fixture.includeSqlSibling && server.engine === "mariadb";
    const sql = options.capabilities.includes("sql") ? { id: id("sql-review"), clientId: client.id,
      connectionId: server.connectionId, connectionRevision: server.connectionRevision, connectionName: server.connectionName,
      environment: server.environment, warnings: [], grantable: true,
      identity: { engine: server.engine, serverVersion: "11.8.6", database, login: elevated ? "root@%" : "fixture_login",
        role: elevated ? "root@%" : server.role, superuser: elevated, canWrite: elevated,
        writePrivileges: elevated ? ["UPDATE"] : [], assumableRoles: [], signalsSessions: elevated, readsOtherSessions: elevated } } : null;
    return { id: id("member-review"), scope: { ...server, id: id("member-scope"), database },
      options, sql, warnings: [],
      operations: ["list_objects", "describe_object", ...(options.capabilities.includes("navigate") ? ["open_in_editor", "open_table", "open_diagram"] : []),
        ...(sql ? ["execute_read_query", "get_query_result"] : [])] };
  }
  function addMember(set, review) {
    const grant = { id: id("member"), clientId: client.id, scope: review.scope, expiresAt: set.expiresAt,
      options: review.options, operations: review.operations, sqlGrantId: review.sql ? id("sql-grant") : null };
    grants.set(grant.id, grant);
    if (review.sql) {
      const { identity, connectionId, connectionRevision, connectionName, environment } = review.sql;
      sqlGrants.set(grant.sqlGrantId, { id: grant.sqlGrantId, clientId: client.id, clientLabel: client.label,
        connectionId, connectionRevision, connectionName, environment, engine: identity.engine, database: identity.database,
        login: identity.login, role: identity.role, caps: review.options.caps, automaticRelease: review.options.automaticRelease,
        expiresAt: set.expiresAt, duration: review.options.minutes, status: "active", warnings: [], failures: 0, failureBudget: 3 });
    }
    set.grantIds.push(grant.id);
  }
  function removeMember(set, grantId) {
    const grant = grants.get(grantId);
    set.grantIds = set.grantIds.filter(id => id !== grantId);
    set.excluded.push(grant.scope.database);
    set.excluded.sort();
    grants.delete(grantId);
    sqlGrants.delete(grant.sqlGrantId);
    for (const [requestId, review] of pending) if (review.request.grantId === grantId) pending.delete(requestId);
  }
  fixture.addRequest = (connection, database, sql, operation = "open_in_editor", object = null, automatic = false) => {
    const grant = [...grants.values()].find(value => value.scope.connectionId === connection && value.scope.database === database);
    if (!grant?.operations.includes(operation)) throw Error("The selected member cannot request this operation.");
    const { scope } = grant;
    const request = { id: id("request"), clientId: client.id, grantId: grant.id, database, preflight: false, automatic,
      operation, connectionName: scope.connectionName, expiresAt: new Date(Date.now() + 120_000).toISOString() };
    pending.set(request.id, { request, scope, object, sql, reason: "Open the reviewed synthetic request.", digest: "e".repeat(64) });
    return request.id;
  };
  fixture.revokeMember = (connection, database) => {
    const grant = [...grants.values()].find(value => value.scope.connectionId === connection && value.scope.database === database);
    const set = [...sets.values()].find(value => value.grantIds.includes(grant?.id));
    if (!set) throw Error("No matching set member to revoke.");
    removeMember(set, grant.id);
  };
  fixture.snapshot = () => structuredClone({ sets: [...sets.values()], grants: [...grants.values()], sql: [...sqlGrants.values()] });
  fixture.failFutureRefresh = () => {
    const future = [...sets.values()].find(set => set.mode === "future");
    future.notice = "Unable to refresh the database list.";
    window.dispatchEvent(new Event("focus"));
  };
  native.transformCallback = fn => {
    const token = ++serial;
    callbacks.set(token, fn);
    return token;
  };
  native.invoke = async (command, args = {}, options) => {
    const workspace = options?.headers?.["datastratum-workspace"];
    if (command === "plugin:event|listen") {
      if (args.event === "workbench-menu") fixture.menu = payload => callbacks.get(args.handler)?.({ payload });
      return args.handler;
    }
    if (command === "plugin:event|unlisten") return;
    if (command === "mcp_clients_state") return { configuration: null, message: "", pending: [], clients: [client], activity: [], changeReceipts: [] };
    if (command === "mcp_preferences_list") return fixture.preference ? structuredClone([fixture.preference]) : [];
    if (command === "mcp_inbox") return structuredClone({ paired: 1, pending: pending.size,
      clients: [{ clientId: client.id, clientLabel: client.label, sessionAllowances: [], access: [...grants.values()], sets: [...sets.values()], paused:false, queryCount:0, contextRequests: 0,
        verificationKey: client.keyFingerprint, catalog: null, sql: [...sqlGrants.values()], pendingSql: 0,
        requests: [...pending.values()].map(review => review.request) }] });
    if (command === "workspace_open_database" && args.database === fixture.holdDatabase) {
      await new Promise(resolve => { fixture.releaseDatabase = resolve; });
    }
    if (!command.startsWith("mcp_access_") && !command.startsWith("mcp_request_")) return invoke(command, args, options);
    fixture.calls.push({ command, workspace, args: structuredClone(args) });
    if (command.startsWith("mcp_access_") && args.clientId !== client.id) throw "Wrong assistant registration.";
    if (command === "mcp_access_set_inspect") {
      const target = targetFor(workspace);
      if (!target || workspace !== args.workspaceId || args.sessionId !== target.sessionId || host.spaces.get(workspace).parent) throw "Wrong server workspace.";
      if (fixture.inspectError) throw fixture.inspectError;
      if (target.connectionId === fixture.holdInspect) {
        await new Promise(resolve=>{fixture.releaseInspect=resolve;});
      }
      const server = { id: id("server-scope"), clientId: client.id, workspaceId: workspace, sessionId: target.sessionId,
        connectionId: target.connectionId, connectionName: target.connectionName, connectionRevision: target.connectionRevision,
        engine: target.engine === "MariaDB" ? "mariadb" : "postgresql", database: "", role: "fixture_reader", environment: target.environment,
        capabilities: ["schema", "navigate", "propose", ...(target.engine === "MariaDB" ? ["sql"] : [])],
        warnings: [], productionEnabled: false };
      const previous = sets.get(args.replaceSetId);
      if (args.replaceSetId && previous?.server.connectionId !== server.connectionId) throw "Wrong server for the replacement.";
      const databases = names(server.connectionId).sort().map(name => ({ name, system: systemDatabases.has(name),
        shared: [...grants.values()].some(grant => grant.scope.connectionId === server.connectionId && grant.scope.database === name
          && !previous?.grantIds.includes(grant.id)) }));
      scopes.set(server.id, { server, databases, previous, inventoryRevision: fixture.inventoryRevision });
      return structuredClone({ server, databases, remaining: 256 - grants.size });
    }
    if (command === "mcp_access_set_review") {
      const inspected = scopes.get(args.scopeId);
      if (!inspected || workspace !== args.workspaceId || inspected.server.workspaceId !== workspace
        || !scopeCurrent(inspected.server) || inspected.inventoryRevision !== fixture.inventoryRevision
        || (args.replaceSetId ?? null) !== (inspected.previous?.id ?? null)) {
        throw "The database inventory changed. Refresh the database list and review again.";
      }
      const selection = structuredClone(args.selection);
      const databases = inspected.databases.filter(item => selection.mode === "selected" ? selection.databases.includes(item.name) : !item.system);
      if (databases.some(item => item.shared) || selection.mode !== "future" && !databases.length
        || selection.mode !== "selected" && selection.databases.length || selection.mode === "selected" && databases.length !== selection.databases.length) {
        throw "Invalid database set selection.";
      }
      const members = databases.map(item => member(inspected.server, item.name,
        selection.overrides.find(override => override.database === item.name)?.options ?? selection.defaults));
      const review = { id: id("set-review"), server: inspected.server, selection, members, warnings: [] };
      reviews.set(review.id, { review, previous: inspected.previous });
      return structuredClone(review);
    }
    if (command === "mcp_access_set_grant") {
      const { review, previous } = reviews.get(args.reviewId) ?? {};
      if (!review || workspace !== args.workspaceId || review.server.workspaceId !== workspace || !scopeCurrent(review.server)
        || args.consent !== true || args.acknowledgeFuture !== (review.selection.mode === "future")
        || review.members.some(member => member.sql?.identity.superuser) && !args.acknowledgeWrite) throw "Invalid reviewed consent.";
      reviews.delete(review.id);
      if (previous && (sets.get(previous.id) !== previous || fixture.failReplacement)) throw "The replacement could not be applied.";
      const set = { id: id("database-set"), server: review.server, mode: review.selection.mode, defaults: review.selection.defaults,
        expiresAt: expiry(review.selection.defaults.minutes), grantIds: [], excluded: [], notice: null };
      if (previous) {
        for (const grantId of [...previous.grantIds]) removeMember(previous, grantId);
        sets.delete(previous.id);
      }
      sets.set(set.id, set);
      for (const reviewed of review.members) addMember(set, reviewed);
      return structuredClone(set);
    }
    if (command === "mcp_access_set_duration") {
      const set = sets.get(args.setId);
      if (!set || ![15, 60, 480, "session"].includes(args.minutes)) throw "The duration review is stale.";
      set.defaults = { ...set.defaults, minutes: args.minutes };
      set.expiresAt = expiry(args.minutes);
      for (const grantId of set.grantIds) {
        const grant = grants.get(grantId);
        grant.options = { ...grant.options, minutes: args.minutes };
        grant.expiresAt = set.expiresAt;
        const sql = sqlGrants.get(grant.sqlGrantId);
        if (sql) Object.assign(sql, { expiresAt: set.expiresAt, duration: args.minutes });
      }
      return structuredClone(set);
    }
    if (command === "mcp_access_revoke") {
      const set = [...sets.values()].find(candidate => candidate.grantIds.includes(args.grantId));
      if (!set) throw "Unknown database grant.";
      removeMember(set, args.grantId);
      return;
    }
    if (command === "mcp_access_set_refresh" || command === "mcp_access_set_revoke") {
      const set = sets.get(args.setId);
      if (!set) throw "Unknown database set.";
      if (command === "mcp_access_set_revoke") {
        for (const grantId of [...set.grantIds]) removeMember(set, grantId);
        sets.delete(set.id);
        return;
      }
      if (set.mode !== "future") throw "Only future sets can refresh.";
      const existing = new Set(set.grantIds.map(id => grants.get(id).scope.database));
      for (const database of names(set.server.connectionId)) {
        if (!systemDatabases.has(database) && !existing.has(database) && !set.excluded.includes(database)) {
          addMember(set, member(set.server, database, set.defaults));
        }
      }
      return structuredClone(set);
    }
    if (["mcp_request_review", "mcp_request_decide", "mcp_request_auto"].includes(command)) {
      const review = pending.get(args.requestId);
      if (!review || !grants.has(review.request.grantId) || !scopeCurrent(review.scope)) throw "The request is no longer available.";
      if (command === "mcp_request_review") return structuredClone(review);
      if (command === "mcp_request_auto") {
        if (!review.request.automatic) throw "The request still needs review.";
        pending.delete(args.requestId);
        accepted.set(args.requestId, review);
        return structuredClone(review);
      }
      if (review.digest !== args.digest || typeof args.accept !== "boolean") throw "The reviewed request changed.";
      pending.delete(args.requestId);
      if (args.accept) accepted.set(args.requestId, review);
      return args.accept ? structuredClone(review) : null;
    }
    if (command === "mcp_request_handoff") {
      const review = accepted.get(args.requestId), target = targetFor(workspace);
      if (!review || args.digest !== review.digest || !grants.has(review.request.grantId)
        || !scopeCurrent(review.scope) || workspace !== args.workspaceId
        || target?.sessionId !== args.sessionId || target?.database !== review.scope.database
        || target?.connectionId !== review.scope.connectionId
        || (workspace !== review.scope.workspaceId && host.spaces.get(workspace).parent !== review.scope.workspaceId)) {
        throw "The native handoff target changed.";
      }
      accepted.delete(args.requestId);
      if (fixture.denyHandoff) throw "Database identity changed.";
      return null;
    }
    throw Error("Unexpected MCP command " + command);
  };
}

export async function verifyAiDatabaseSets(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1240, height: 820 } });
  watch(page);
  await page.addInitScript({ content: [
    "window.hostBlankFixture = true; window.hostSavedFixture = true; window.hostTransferMariaDb = true;",
    ...[multiHost, databaseSetHost].map(fn => `(${fn.toString()})();`),
  ].join("") });
  const button = (name, parent = page) => parent.getByRole("button", { name, exact: typeof name === "string" });
  const wizard = page.getByRole("region", { name: "Share database access" });
  const picker = wizard.getByRole("region", { name: "Server to share" });
  const selection = wizard.getByRole("region", { name: "Databases to share" });
  const review = wizard.getByRole("region", { name: "Review database access" });
  const reviewedMembers = review.getByRole("list", { name: "Database permissions" });
  const receipt = wizard.getByRole("region", { name: "Access granted" });
  const roster = page.getByRole("region", { name: "Assistants", exact: true });
  const catalog = picker.getByRole("combobox", { name: "Connection", exact: true });
  const search = selection.getByRole("textbox", { name: "Search databases" });
  const ready = button("Review access", selection);
  const commit = button(/^Grant access(?: as .+)?$/, review);
  const choose = name => selection.getByRole("checkbox", { name, exact: true }).check();
  const mode = name => selection.getByRole("radio", { name, exact: true }).check();
  const memberRegion = connection => page.getByRole("region", { name: "Database set · " + connection, exact: true });
  const calls = command => page.evaluate(command => window.databaseSetsFixture.calls.filter(call => call.command === command), command);
  const snapshot = () => page.evaluate(() => window.databaseSetsFixture.snapshot());
  const shot = name => process.env.DS_MCP_SET_EVIDENCE_DIR
    ? page.screenshot({ path: process.env.DS_MCP_SET_EVIDENCE_DIR + "/" + name + ".png" }) : Promise.resolve();

  async function openTools() {
    await page.waitForFunction(() => window.databaseSetsFixture?.menu);
    await page.evaluate(() => window.databaseSetsFixture.menu("mcp"));
  }

  async function manageClient() {
    await button(/Database sets assistant.*Manage/, roster).click();
  }

  async function approve(count) {
    await commit.click();
    await receipt.getByText(new RegExp(count + " databases? shared")).waitFor();
  }

  async function confirmAction(action, dialogName, confirm, parent, dialogText) {
    const dialog = page.getByRole("dialog", { name: dialogName, exact: true });
    await button(action, parent).click();
    if (dialogText) await dialog.getByText(dialogText).waitFor();
    await button(confirm, dialog).click();
    await dialog.waitFor({ state: "hidden" });
  }

  try {
    await page.goto(origin);
    await openTools();
    await manageClient();
    await button("Choose database access").click();
    await wizard.getByRole("radio", { name: "Multiple databases", exact: true }).check();
    assert.equal(await page.evaluate(() => window.host.calls.filter(call => call.cmd === "profile_connect_saved").length), 0);
    await catalog.selectOption({ label: "Archive · PostgreSQL" });
    await selection.getByRole("status").getByText(/0 selected · 182 shown/).waitFor();
    assert.equal(await selection.getByRole("checkbox", { name: "postgres", exact: true }).count(), 0);
    assert(await ready.isDisabled());
    await choose("analytics_secondary");
    const override = selection.getByRole("group", { name: "Access for analytics_secondary", exact: true });
    await selection.getByRole("checkbox", { name: "Access for analytics_secondary · Override default" }).check();
    await override.getByRole("radio", { name: "Develop", exact: true }).check();
    const overrideNavigation = override.getByRole("combobox", { name: "Access for analytics_secondary · Open workbench documents" });
    await overrideNavigation.selectOption("ask");
    await search.fill("warehouse_179");
    await selection.getByRole("status").getByText(/1 selected · 1 shown/).waitFor();
    await choose("warehouse_179");
    await search.fill("missing_fixture_database");
    await selection.getByText("No matching databases. Search does not change the selection.").waitFor();
    await button("Clear search", selection).click();
    await selection.getByRole("checkbox", { name: /Show system databases/ }).check();
    await search.fill("postgres");
    await choose("postgres");
    await selection.getByRole("status").getByText(/3 selected · 1 shown/).waitFor();
    const duration = selection.getByRole("combobox", { name: /^Access duration/ });
    await duration.selectOption("60");
    await page.evaluate(() => { window.databaseSetsFixture.inspectError = "Temporary inventory error."; });
    await button("Refresh databases", picker).click();
    await picker.getByRole("alert").getByText(/Temporary inventory error/).waitFor();
    assert(await ready.isDisabled());
    assert.equal(await search.inputValue(), "postgres");
    await page.evaluate(() => { window.databaseSetsFixture.inspectError = ""; });
    await button("Refresh databases", picker).click();
    await picker.getByRole("alert").waitFor({ state: "hidden" });
    assert.equal(await search.inputValue(), "postgres");
    assert.equal(await duration.inputValue(), "60");
    assert(await selection.getByRole("checkbox", { name: "postgres", exact: true }).isChecked());
    await search.fill("analytics_secondary");
    assert.equal(await overrideNavigation.inputValue(), "ask");
    assert(await override.getByRole("radio", { name: "Custom", exact: true }).isChecked());
    await search.fill("postgres");
    await selection.getByRole("status").getByText(/3 selected · 1 shown/).waitFor();
    await page.setViewportSize({ width: 760, height: 700 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    await search.scrollIntoViewIfNeeded();
    await shot("database-set-search-narrow");
    await ready.click();
    await reviewedMembers.getByRole("heading", { name: /postgres.*System database/ }).waitFor();
    assert.match(await reviewedMembers.getByRole("listitem").filter({ hasText: "analytics_secondary" }).innerText(), /Overridden[\s\S]*Propose changes/);
    const inherited = await reviewedMembers.getByRole("listitem").filter({ hasText: "warehouse_179" }).innerText();
    assert.match(inherited, /Inherited/);
    assert.doesNotMatch(inherited, /Propose changes/);
    const overrideFilter = review.getByRole("checkbox", { name: /Show overrides only/ });
    await overrideFilter.check();
    assert.equal(await reviewedMembers.getByRole("listitem").count(), 1);
    await reviewedMembers.getByRole("heading", { name: "analytics_secondary", exact: true }).waitFor();
    await review.getByRole("status").getByText(/Filtering the review does not change which databases will be shared/).waitFor();
    assert(await commit.isEnabled());
    await shot("database-set-selected-review");
    await approve(3);
    const selected = (await calls("mcp_access_set_review")).at(-1);
    assert.equal(selected.workspace, selected.args.workspaceId);
    assert.deepEqual(selected.args.selection.databases, ["analytics_secondary", "postgres", "warehouse_179"]);
    assert.deepEqual(selected.args.selection.defaults.capabilities, ["schema"]);
    assert.equal(selected.args.selection.defaults.minutes, 60);
    assert.deepEqual(selected.args.selection.overrides.map(item => [item.database, item.options.capabilities]),
      [["analytics_secondary", ["schema", "navigate", "propose"]]]);
    assert.equal(selected.args.selection.overrides[0].options.permissions.navigate, "ask");
    assert.equal(selected.args.selection.overrides[0].options.permissions.propose, "allow");
    assert.equal(await page.evaluate(() => window.host.calls.filter(call => call.cmd === "workspace_open_database").length), 0,
      "set creation does not create a UI workspace per database");

    await page.setViewportSize({ width: 1240, height: 820 });
    await button("Add another connection", receipt).click();
    await catalog.selectOption({ label: "Orders prod · PostgreSQL" });
    await mode("All current user databases");
    await page.evaluate(() => window.databaseSetsFixture.inventoryRevision++);
    await ready.click();
    await selection.getByRole("alert").getByText(/The database inventory changed/).waitFor();
    assert.equal((await calls("mcp_access_set_grant")).length, 1);
    await button("Refresh databases", picker).click();
    await mode("All current user databases");
    assert.equal(await selection.getByRole("checkbox", { name: "postgres", exact: true }).count(), 0);
    await ready.click();
    await reviewedMembers.getByRole("heading", { name: "orders_history", exact: true }).waitFor();
    assert.equal(await reviewedMembers.getByRole("listitem").count(), 15);
    assert.equal(await reviewedMembers.getByRole("heading", { name: "postgres", exact: true }).count(), 0);
    const current = (await calls("mcp_access_set_review")).at(-1).args.selection;
    assert.equal(current.mode, "current");
    assert.deepEqual(current.databases, []);
    await approve(15);

    await button("Add another connection", receipt).click();
    await page.evaluate(() => { window.databaseSetsFixture.inspectError = "Database discovery was denied."; });
    await catalog.selectOption({ label: "Shop-local · MariaDB" });
    await page.waitForFunction(() => typeof window.host.releaseSavedConnection === "function");
    await page.evaluate(() => window.host.releaseSavedConnection());
    await picker.getByRole("alert").getByText("Database discovery was denied.").waitFor();
    assert.equal(await ready.count(), 0);
    await page.evaluate(() => { window.databaseSetsFixture.inspectError = ""; });
    await button("Retry connection", picker).click();
    await mode("All current and future user databases");
    const defaults = selection.getByRole("group", { name: "Default access", exact: true });
    const defaultPreset = name => defaults.getByRole("radio", { name, exact: true }).check();
    await defaultPreset("Analyze");
    await selection.getByText(/SQL access requires a current user database/).waitFor();
    assert(await ready.isDisabled());
    await defaultPreset("Explore");
    await selection.getByText(/No databases will be shared now/).waitFor();
    await ready.click();
    await review.getByText("No current user databases. Only future access is included.").waitFor();
    const metadataBreadth = /Schema access includes all eligible objects in each shared database, including objects that become visible later/;
    await review.getByText(metadataBreadth).waitFor();
    assert(await commit.isDisabled());
    assert.equal((await calls("mcp_access_set_grant")).length, 2);
    const futureConsent = parent => parent.getByRole("checkbox", {
      name: /Allow future user databases on this connection.*metadata for all eligible objects, even those that become visible later/,
    });
    await futureConsent(review).check();
    await shot("database-set-future-consent");
    await commit.click();
    await receipt.getByText(/0 databases shared/).waitFor();
    await receipt.getByText(metadataBreadth).waitFor();
    await receipt.getByText(/No current user databases. Only future access is included/).waitFor();
    assert.equal((await calls("mcp_access_set_grant")).at(-1).args.acknowledgeFuture, true);
    assert.equal((await snapshot()).sets.length, 3);

    await button("Back to client", receipt).click();
    const archive = memberRegion("Archive"), production = memberRegion("Orders prod"), future = memberRegion("Shop-local");
    await archive.getByText("3 databases shared", { exact: true }).waitFor();
    await production.getByText("15 databases shared", { exact: true }).waitFor();
    await future.getByText("0 databases shared", { exact: true }).waitFor();
    const archiveStart = (await snapshot()).sets.find(set => set.server.connectionId === "archive");
    await button("Change duration…", archive).click();
    const manageDuration = page.getByRole("combobox", { name: /^Access duration/ });
    assert.equal(await manageDuration.locator('option[value="persistent"]').count(), 0);
    await manageDuration.selectOption("session");
    await button("Save duration").click();
    await button("Change duration…", archive).waitFor();
    const { sets: untimedSets, grants: untimedMembers } = await snapshot();
    const untimedArchive = untimedSets.find(set => set.id === archiveStart.id);
    assert.deepEqual(untimedArchive.grantIds, archiveStart.grantIds);
    assert.equal(untimedArchive.expiresAt, null);
    for (const member of untimedMembers.filter(member => untimedArchive.grantIds.includes(member.id))) {
      assert.equal(member.options.minutes, "session");
      assert.equal(member.expiresAt, null);
    }
    await future.getByText(/Future access active/).waitFor();
    await production.getByText("Databases and exclusions", { exact: true }).click();
    await button("Next page", production).click();
    await production.getByRole("status").getByText("Showing 13–15 of 15").waitFor();
    await production.getByRole("textbox", { name: "Search databases" }).fill("snapshot_12");
    const found = production.getByRole("list", { name: "Databases in this set" }).getByRole("listitem");
    assert.equal(await found.count(), 1);
    await button("Revoke snapshot_12 from database set", found).waitFor();
    const hostCalls = command => page.evaluate(command => window.host.calls.filter(call => call.cmd === command), command);
    const enqueueAutomatic = marker => page.evaluate(marker => {
      const id = window.databaseSetsFixture.addRequest("archive", "analytics_secondary", "SELECT '" + marker + "';", "open_in_editor", null, true);
      window.dispatchEvent(new Event("focus"));
      return id;
    }, marker);
    const automaticWithoutChild = await enqueueAutomatic("automatic_without_live_sibling");
    const unavailable = page.getByRole("status").filter({ hasText: "The database closed before the assistant request could open." });
    await button("Dismiss", unavailable).click();
    assert.deepEqual((await calls("mcp_request_auto")).map(call => call.args), [{ requestId: automaticWithoutChild }]);
    assert.equal((await hostCalls("workspace_open_database")).length, 0, "automatic navigation cannot acquire a sibling database session");
    assert.equal((await calls("mcp_request_handoff")).length, 0);
    const tabs = page.getByRole("tablist", { name: "Workspace documents" });
    assert.equal(await tabs.getByRole("tab", { name: /assistant-draft/ }).count(), 0);
    const marker = "set_member_unsent_fixture";
    const requestId = await page.evaluate(marker => {
      const requestId = window.databaseSetsFixture.addRequest("archive", "analytics_secondary", "SELECT '" + marker + "';");
      window.dispatchEvent(new Event("focus"));
      return requestId;
    }, marker);
    await openTools();
    const approvals = page.getByRole("region", { name: "Approvals inbox" });
    await button("Review", approvals).click();
    const request = page.getByRole("dialog", { name: "Review assistant request" });
    await request.getByText(new RegExp(marker)).waitFor();
    await button("Open draft", request).click();
    const editor = page.locator(".sql-document:visible .view-lines").filter({ hasText: marker });
    await editor.waitFor();
    const expectedChild = await page.evaluate(() => [...window.host.spaces].find(([, space]) =>
      space.current.target?.database === "analytics_secondary" && space.parent)?.[0]);
    assert(expectedChild);
    assert.equal(await tabs.getByRole("tab", { name: /assistant-draft.*Archive.*analytics_secondary/, selected: true }).getAttribute("aria-controls"),
      "workspace-pane-" + expectedChild);
    assert.deepEqual((await calls("mcp_request_decide")).at(-1).args, { requestId, digest: "e".repeat(64), accept: true });
    assert.deepEqual((await calls("mcp_request_handoff")).at(-1).args, {
      requestId, digest: "e".repeat(64), workspaceId: expectedChild,
      sessionId: await page.evaluate(key => window.host.spaces.get(key).current.target.sessionId, expectedChild),
    });
    const childSession = await page.evaluate(key => window.host.spaces.get(key).current.target.sessionId, expectedChild);
    const childOpens = (await hostCalls("workspace_open_database")).length;
    const automaticWithChild = await enqueueAutomatic("automatic_on_exact_live_sibling");
    await page.locator(".sql-document:visible .view-lines").filter({ hasText: "automatic_on_exact_live_sibling" }).waitFor();
    const automaticHandoff = (await calls("mcp_request_handoff")).filter(call => call.args.requestId === automaticWithChild);
    assert.deepEqual(automaticHandoff.map(call => [call.workspace, call.args]), [[expectedChild, {
      requestId: automaticWithChild, digest: "e".repeat(64), workspaceId: expectedChild, sessionId: childSession,
    }]]);
    assert.equal((await hostCalls("workspace_open_database")).length, childOpens);
    assert.equal(await page.evaluate(() => window.host.calls.filter(call => call.cmd === "editor_start").length), 0);
    // The inbox can remain apparently current while the server identity changes.
    // A refusal from the final native check must leave the unsent editor alone.
    const previousDrafts = await tabs.getByRole("tab", { name: /assistant-draft/ }).count();
    await page.evaluate(() => {
      const fixture = window.databaseSetsFixture;
      fixture.denyHandoff = true;
      fixture.addRequest("archive", "analytics_secondary", "SELECT 'native_handoff_refused';");
      window.dispatchEvent(new Event("focus"));
    });
    await openTools();
    await button("Review", approvals).click();
    await request.getByText(/native_handoff_refused/).waitFor();
    await button("Open draft", request).click();
    const refused = page.getByRole("status").filter({ hasText: "DataStratum could not verify the approved database" });
    await button("Dismiss", refused).click();
    assert.equal((await calls("mcp_request_handoff")).length, 3);
    assert.equal(await tabs.getByRole("tab", { name: /assistant-draft/ }).count(), previousDrafts);
    assert.equal(await page.getByText("native_handoff_refused", { exact: false }).count(), 0);
    await page.evaluate(() => { window.databaseSetsFixture.denyHandoff = false; });
    for (const [operation, name, object] of [
      ["open_table", "Open table", {namespace:"public",name:"items",kind:"table"}],
      ["open_diagram", "Open diagram", null],
    ]) {
      const navigation = await page.evaluate(({operation,object})=>{
        const id = window.databaseSetsFixture.addRequest("archive","analytics_secondary",null,operation,object);
        window.dispatchEvent(new Event("focus"));
        return id;
      },{operation,object});
      await openTools();
      await button("Review", approvals).click();
      await button(name,request).click();
      await page.waitForFunction(id=>window.databaseSetsFixture.calls.some(call=>
        call.command==="mcp_request_handoff" && call.args.requestId===id),navigation);
      const call = (await calls("mcp_request_handoff")).find(item=>item.args.requestId===navigation);
      assert.equal(call.workspace,expectedChild);
      assert.deepEqual(call.args,{requestId:navigation,digest:"e".repeat(64),workspaceId:expectedChild,sessionId:childSession});
    }
    await openTools();
    const findGrants = page.getByRole("searchbox", { name: "Find database grants" });
    const visibleGrantCount = (await snapshot()).grants.length;
    const deskGrants = page.getByRole("region", { name: /Database grants ·/ }).getByRole("listitem");
    await findGrants.fill("snapshot_12");
    assert.equal(await deskGrants.count(), 1);
    await findGrants.press("Escape");
    assert.equal(await deskGrants.count(), visibleGrantCount);
    await manageClient();

    await page.evaluate(() => { window.databaseSetsFixture.futureDatabase = "new_user_database"; });
    await confirmAction("Refresh database set…", "Refresh database set?", "Refresh database set", future);
    await future.getByText("1 database shared", { exact: true }).waitFor();
    await future.getByText("Databases and exclusions", { exact: true }).click();
    await confirmAction("Revoke new_user_database from database set", "Revoke database from set?", "Revoke database access", future);
    await future.getByText("0 databases shared", { exact: true }).waitFor();
    await future.getByText("Excluded from future sharing by this set.", { exact: true }).waitFor();
    await page.getByText(/Revoked the new_user_database database grant on Shop-local and excluded it from future sharing by this set/).waitFor();
    assert.deepEqual((await snapshot()).sets.find(set => set.mode === "future").excluded, ["new_user_database"]);
    await confirmAction("Refresh database set…", "Refresh database set?", "Refresh database set", future);
    await future.getByText("0 databases shared", { exact: true }).waitFor();

    await archive.getByText("Databases and exclusions", { exact: true }).click();
    const archiveSearch = archive.getByRole("textbox", { name: "Search databases" });
    await archiveSearch.fill("warehouse_179");
    await confirmAction("Revoke warehouse_179 from database set", "Revoke database from set?", "Revoke database access", archive);
    await archive.getByText("2 databases shared", { exact: true }).waitFor();
    await archive.getByText("1 database with restricted or ended access in this set.", { exact: true }).waitFor();
    await archive.getByText("This set has no active grant for this database.", { exact: true }).waitFor();
    await page.getByText("Revoked the warehouse_179 database grant on Archive from this set.", { exact: true }).waitFor();
    assert.equal((await snapshot()).grants.some(grant => grant.scope.database === "warehouse_179"), false);
    const heldMarker = "revoked_while_opening_database";
    await page.evaluate(marker => {
      const fixture = window.databaseSetsFixture;
      fixture.holdDatabase = "analytics_secondary";
      fixture.addRequest("archive", "analytics_secondary", "SELECT '" + marker + "';");
      window.dispatchEvent(new Event("focus"));
    }, heldMarker);
    await openTools();
    await button("Review", approvals).click();
    await request.getByText(new RegExp(heldMarker)).waitFor();
    await button("Open draft", request).click();
    await page.waitForFunction(() => typeof window.databaseSetsFixture.releaseDatabase === "function");
    const drafts = await tabs.getByRole("tab", { name: /assistant-draft/ }).count();
    await page.evaluate(() => {
      window.databaseSetsFixture.revokeMember("archive", "analytics_secondary");
      window.dispatchEvent(new Event("focus"));
    });
    await manageClient();
    await archive.getByText("1 database shared", { exact: true }).waitFor();
    await page.evaluate(() => window.databaseSetsFixture.releaseDatabase());
    const changed = page.getByRole("status").filter({ hasText: "Database access changed while opening the approved request." });
    await button("Dismiss", changed).click();
    await changed.waitFor({ state: "hidden" });
    assert.equal(await tabs.getByRole("tab", { name: /assistant-draft/ }).count(), drafts);
    assert.equal(await page.locator(".sql-document:visible .view-lines").filter({ hasText: heldMarker }).count(), 0);
    const previousSet = (await snapshot()).sets.find(set => set.server.connectionId === "archive");
    const grantCount = (await calls("mcp_access_set_grant")).length;
    async function reviewSetReplacement() {
      await button("Change permissions…", archive).click();
      await catalog.selectOption({ label: "Archive · PostgreSQL" });
      const postgres = selection.getByRole("checkbox", { name: "postgres", exact: true });
      await postgres.waitFor();
      assert(await postgres.isChecked());
      assert.equal(await duration.inputValue(), "session");
      await ready.click();
      await reviewedMembers.getByRole("heading", { name: /postgres.*System database/ }).waitFor();
      const { args } = (await calls("mcp_access_set_review")).at(-1);
      assert.deepEqual(args.selection.databases, ["postgres"]);
      assert.equal(args.replaceSetId, previousSet.id);
      assert.deepEqual((await snapshot()).sets.find(set => set.id === previousSet.id), previousSet);
    }
    await reviewSetReplacement();
    assert(await commit.isEnabled());
    assert.equal((await calls("mcp_access_set_grant")).length, grantCount);
    await button("Edit access", review).click();
    await button("Back to client", wizard).click();
    await archive.getByText("1 database shared", { exact: true }).waitFor();
    assert.deepEqual((await snapshot()).sets.find(set => set.id === previousSet.id), previousSet);
    await page.evaluate(() => { window.databaseSetsFixture.failReplacement = true; });
    await reviewSetReplacement();
    await commit.click();
    await wizard.getByRole("alert").first().waitFor();
    assert.deepEqual((await snapshot()).sets.find(set => set.id === previousSet.id), previousSet);
    await button("Back to client", wizard).click();
    await page.evaluate(() => { window.databaseSetsFixture.failReplacement = false; });
    await reviewSetReplacement();
    await approve(1);
    assert.equal((await snapshot()).sets.some(set => set.id === previousSet.id), false);
    assert.equal((await calls("mcp_access_set_revoke")).length, 0);
    await button("Back to client", receipt).click();
    await confirmAction("Revoke database set…", "Revoke database set?", "Revoke database set", archive);
    await archive.waitFor({ state: "hidden" });
    await production.getByText("15 databases shared", { exact: true }).waitFor();
    await future.getByText(/Future access active/).waitFor();
    assert.equal((await snapshot()).grants.some(grant => grant.scope.connectionId === "archive"), false);
    await shot("database-sets-after-revocation");

    await page.evaluate(() => window.databaseSetsFixture.failFutureRefresh());
    await future.getByText(/Check future access/).waitFor();
    await future.getByText("Unable to refresh the database list.", { exact: true }).waitFor();
    assert.equal(await future.getByText(/Future access active/).count(), 0);
    await confirmAction("Revoke database set…", "Revoke database set?", "Revoke database set", future);
    await future.waitFor({ state: "hidden" });
    await page.evaluate(() => { window.databaseSetsFixture.includeSqlSibling = true; });
    await button("Choose database access").click();
    await wizard.getByRole("radio", { name: "Multiple databases", exact: true }).check();
    await catalog.selectOption({ label: "Shop-local · MariaDB" });
    await mode("All current user databases");
    await defaultPreset("Analyze");
    const sqlMode=defaults.getByRole("combobox",{name:"Default access · Run read-only SQL"});
    const explainMode=defaults.getByRole("combobox",{name:"Default access · Explain a query plan"});
    await sqlMode.selectOption("ask");
    assert.equal(await explainMode.inputValue(),"allow");
    const automatic = selection.getByRole("radio", { name: "Release within the selected limits automatically" });
    await automatic.check();
    await mode("All current and future user databases");
    await automatic.check();
    await ready.click();
    const boundary = review.getByText(/SELECT on ordinary application tables in the reviewed database/);
    await boundary.waitFor();
    assert.match(await boundary.innerText(), /Views, system objects and arbitrary functions are excluded/);
    await review.getByText(/results.*automatically|automatically.*results/i).first().waitFor();
    for (const name of ["new_user_database", "quality_sibling"]) {
      const row = reviewedMembers.getByRole("listitem").filter({ has: page.getByRole("heading", { name, exact: true }) });
      await row.getByText("root@%", { exact: true }).first().waitFor();
    }
    assert.equal((await calls("mcp_access_set_review")).at(-1).args.selection.defaults.automaticRelease, true);
    assert.equal((await calls("mcp_access_set_review")).at(-1).args.selection.defaults.permissions.sql, "ask");
    assert.equal((await calls("mcp_access_set_review")).at(-1).args.selection.defaults.permissions.explain, "allow");
    assert(await commit.isDisabled());
    await button("Grant access as root@%", review).waitFor();
    await futureConsent(review).check();
    await shot("mariadb-future-sql-review");
    await approve(2);
    const { acknowledgeWrite, acknowledgeFuture } = (await calls("mcp_access_set_grant")).at(-1).args;
    assert.deepEqual({ acknowledgeWrite, acknowledgeFuture }, { acknowledgeWrite: true, acknowledgeFuture: true });
    const { sql } = await snapshot();
    assert.deepEqual(sql.map(grant => [grant.database, grant.automaticRelease]),
      [["new_user_database", true], ["quality_sibling", true]]);
    await button("Back to client", receipt).click();
    await future.getByText("Databases and exclusions", { exact: true }).click();
    const reachWarning = /A separate SQL grant using a regular read-only login can still read this database if its privileges allow cross-database access/;
    await confirmAction("Revoke new_user_database from database set", "Revoke database from set?", "Revoke database access", future, reachWarning);
    await future.getByText("1 database shared", { exact: true }).waitFor();
    const revocation = page.getByText(/Revoked the new_user_database database grant on Shop-local.*A separate SQL grant/);
    await revocation.waitFor();
    assert.match(await revocation.innerText(), reachWarning);
    assert.deepEqual((await snapshot()).sql.map(grant => grant.database), ["quality_sibling"]);
    await confirmAction("Revoke database set…", "Revoke database set?", "Revoke database set", future, reachWarning);
    await future.waitFor({ state: "hidden" });
    assert.deepEqual((await snapshot()).sql, []);
  } finally { await page.close(); }
  await verifySavedSets(browser, origin, watch);
  console.log("AI database sets passed · distinct saved connections and fresh multi-connection confirmation, preserved draft, current/future policies, MariaDB SQL review and reach warnings, exact and revoked sibling handoffs.");
}

async function verifySavedSets(browser, origin, watch) {
  const page=await browser.newPage({viewport:{width:1240,height:820}});
  watch(page);
  await page.addInitScript({content:`window.hostBlankFixture=true;window.hostSavedFixture=true;(${multiHost.toString()})();(${databaseSetHost.toString()})();window.databaseSetsFixture.enableSavedPreference();`});
  const button=(name,parent=page)=>parent.getByRole("button",{name,exact:typeof name==="string"});
  const calls=command=>page.evaluate(cmd=>window.databaseSetsFixture.calls.filter(call=>call.command===cmd),command);
  try {
    await page.goto(origin);
    await page.waitForFunction(()=>window.databaseSetsFixture?.menu);
    await page.evaluate(()=>window.databaseSetsFixture.menu("mcp"));
    await button(/Database sets assistant.*Manage/, page.getByRole("region", { name: "Assistants", exact: true })).click();
    await button("Review saved preferences").click();
    const saved=page.getByRole("region",{name:"Review saved preferences"});
    await saved.getByText("Two exact server preferences",{exact:true}).waitFor();
    assert.equal(await page.evaluate(()=>window.host.calls.filter(call=>call.cmd==="profile_connect_saved").length),0);
    assert.equal((await calls("mcp_access_set_grant")).length,0);
    await page.evaluate(()=>{window.databaseSetsFixture.holdInspect="prod";});
    await button("Connect and review",saved).click();
    await page.waitForFunction(()=>typeof window.databaseSetsFixture.releaseInspect==="function");
    assert.equal((await calls("mcp_access_set_review")).length,1);
    assert.equal(await button("Grant reviewed access",saved).count(),0);
    assert.equal((await calls("mcp_access_set_grant")).length,0);
    await page.evaluate(()=>window.databaseSetsFixture.releaseInspect());
    await saved.getByRole("heading",{name:"warehouse_179",exact:true}).waitFor();
    await saved.getByRole("heading",{name:"orders",exact:true}).waitFor();
    const checked=await calls("mcp_access_set_review");
    assert.equal(checked.length,2);
    assert.notEqual(checked[0].workspace,checked[1].workspace);
    const fingerprints=checked.map(call=>({
      database:call.args.selection.databases[0],
      schema:call.args.selection.defaults.permissions.schema,
      navigate:call.args.selection.defaults.permissions.navigate,
      minutes:call.args.selection.defaults.minutes,
    }));
    assert.deepEqual(fingerprints,[
      {database:"warehouse_179",schema:"ask",navigate:"block",minutes:15},
      {database:"orders",schema:"allow",navigate:"ask",minutes:60},
    ]);
    assert.equal((await calls("mcp_access_set_grant")).length,0);
    if(process.env.DS_MCP_SET_EVIDENCE_DIR) {
      await page.screenshot({path:process.env.DS_MCP_SET_EVIDENCE_DIR+"/saved-multi-connection-review.png"});
    }
    await button("Grant reviewed access",saved).click();
    await page.getByRole("region",{name:"Database set · Archive",exact:true}).waitFor();
    await page.getByRole("region",{name:"Database set · Orders prod",exact:true}).waitFor();
    const issued=await calls("mcp_access_set_grant");
    assert.equal(issued.length,2);
    assert.deepEqual(issued.map(({workspace,args})=>[workspace,args.workspaceId,args.consent]),
      checked.map(({workspace})=>[workspace,workspace,true]));
    assert.notEqual(issued[0].args.reviewId,issued[1].args.reviewId);
  } finally {await page.close();}
}
