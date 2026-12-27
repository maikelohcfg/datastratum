import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

// Synthetic desktop and bridge. The host validates each proposed scope against
// the live child workspace, which the tested UI must open through its picker.
export function accessHost() {
  const host = window.__TAURI_INTERNALS__;
  const invoke = host.invoke;
  const client = { id: "fixture-assistant", label: "Synthetic SQL assistant", keyFingerprint: "b".repeat(64),
    clientKeyFingerprint: null, connected: true, status: "paired", grant: null };
  const scopes = new Map(), reviews = new Map(), grants = new Map(), sqlGrants = new Map(), preferences = new Map(), persistent = new Map();
  let reviewed = 0, granted = 0;
  const fixture = window.accessFixture = { calls: [], releaseEarlierReview: null, failReplacement: false, holdReplacement: false, restoreError: "",
    afterRevoke: false, failOwn: false, holdNext: false, heldReads: [], forgotten: null };
  fixture.rememberAgain = () => persistent.set(fixture.forgotten.id, fixture.forgotten);
  fixture.snapshot = () => structuredClone([...grants.values()]);
  fixture.verifyRegistration = () => { client.clientKeyFingerprint = "f".repeat(64); };
  fixture.reconnect = () => {
    if (!client.clientKeyFingerprint) throw Error("Only the verified fixture assistant may reconnect.");
    client.connected = true;
    client.status = "paired";
  };
  fixture.disconnect = () => {
    for (const grant of grants.values()) {
      if (grant.options.minutes !== "persistent") continue;
      const { connectionName, database, engine, environment } = grant.scope;
      persistent.set(grant.id, { id: grant.id, clientId: client.id, connectionName, database, engine, environment,
        active: false, paused: false, databases: [], future: false });
    }
    grants.clear();
    sqlGrants.clear();
    client.connected = false;
    client.status = "disconnected";
  };
  const expiry = minutes => typeof minutes === "number" ? new Date(Date.now() + minutes * 60_000).toISOString() : null;
  const validDuration = minutes => [15, 60, 480, "session"].includes(minutes) || minutes === "persistent" && client.clientKeyFingerprint;
  const archive = { namespace: "shop_archive", name: "inventory", kind: "table" };
  const joined = { namespace: "shop_archive", name: "inventory_totals", kind: "view" };
  const dottedNamespace = { namespace: "shop_archive.part", name: "inventory", kind: "table" };
  const dottedName = { namespace: "shop_archive", name: "part.inventory", kind: "table" };
  const dottedView = { ...dottedName, kind: "view" };
  function current(scope, workspace) {
    const target = window.host.spaces.get(workspace)?.current.target;
    if (!scope || workspace !== scope.workspaceId || target?.sessionId !== scope.sessionId || scope.database !== target?.database) {
      throw "The selected database scope is stale.";
    }
    return scope;
  }
  host.invoke = async (command, args = {}, options) => {
    if (command === "mcp_clients_state") {
      const view = structuredClone({ configuration: null, message: "", pending: [], clients: [client],
        activity: [], changeReceipts: [], persistent: [...persistent.values()] });
      // failOwn fails only the read right after a revoke; the next read, the panel's own, is held.
      const own = fixture.afterRevoke; fixture.afterRevoke = false;
      if (own && fixture.failOwn) { fixture.failOwn = false; fixture.holdNext = true; throw Error("Disconnected"); }
      if (fixture.holdNext) { fixture.holdNext = false; await new Promise(resolve => fixture.heldReads.push(resolve)); }
      return view;
    }
    if (command === "mcp_inbox") return { paired: client.connected ? 1 : 0, pending: 0, clients: client.connected ? [{ clientId: client.id, clientLabel: client.label,
      access: fixture.snapshot(), contextRequests: 0, verificationKey:client.keyFingerprint, sessionAllowances: [],
      catalog: null, sets: [], paused:false, queryCount:0, sql: structuredClone([...sqlGrants.values()]), pendingSql: 0, requests: [] }] : [] };
    if (command === "mcp_preferences_list") return structuredClone([...preferences.values()]);
    if (!command.startsWith("mcp_access_") && !command.startsWith("mcp_preferences_")) return invoke(command, args, options);
    const workspace = options?.headers?.["datastratum-workspace"];
    fixture.calls.push({ command, args: structuredClone(args), workspace });
    if (command === "mcp_preferences_remove") {
      if (!preferences.delete(args.profileId)) throw "The saved preference is unavailable.";
      return;
    }
    if (args.clientId !== client.id) throw "The assistant registration does not match.";
    if (command === "mcp_preferences_save") {
      const [grantId] = args.grantIds;
      const grant = grants.get(grantId);
      if (args.grantIds.length !== 1 || args.setIds.length || !grant) throw "Select a live database grant.";
      const {scope,options} = grant;
      const {connectionId,connectionRevision,connectionName,engine,environment,database} = scope;
      const entry = {connectionId,connectionRevision,connectionName,engine,environment,database,options,selection:null};
      const profile = {id:"preference-fixture",name:args.name,entries:[entry]};
      preferences.set(profile.id,profile);
      return structuredClone(profile);
    }
    if (command === "mcp_access_inspect") {
      const target = window.host.spaces.get(workspace)?.current.target;
      if (!target?.database || workspace !== args.workspaceId || target.sessionId !== args.sessionId) throw "The database must be selected.";
      const scope = { id: `scope-${target.sessionId}`, clientId: client.id, workspaceId: workspace, sessionId: target.sessionId,
        connectionName: target.connectionName, connectionId: target.connectionId, connectionRevision: target.connectionRevision,
        database: target.database, engine: "mariadb", environment: "development", role: "fixture_reader", capabilities: ["schema", "sql", "monitoring", "navigate", "propose"],
        warnings: [], productionEnabled: false };
      scopes.set(scope.id, scope);
      if (target.database === "quality") await new Promise(resolve => { fixture.releaseEarlierReview = resolve; });
      return scope;
    }
    if (command === "mcp_access_objects") {
      const scope = current(scopes.get(args.scopeId), workspace);
      if (scope.database !== "shop_archive") throw "The earlier database is no longer selected.";
      return args.after === null ? { objects: [archive], next: "inventory" }
        : { objects: [joined, dottedNamespace, dottedName, dottedView], next: null };
    }
    if (command === "mcp_access_review") {
      const scope = current(scopes.get(args.scopeId), workspace);
      const previous = grants.get(args.replaceGrantId);
      if (!validDuration(args.options.minutes) || args.replaceGrantId && previous?.scope.id !== scope.id) throw "Invalid access review.";
      const sql = args.options.capabilities.includes("sql") ? {
        id: "sql-review", clientId: client.id, connectionId: scope.connectionId, connectionRevision: scope.connectionRevision,
        connectionName: scope.connectionName, environment: scope.environment,
        identity: { engine: "mariadb", serverVersion: "11.8.6", database: scope.database, login: "root@%", role: "root@%",
          canWrite: true, superuser: true, writePrivileges: ["UPDATE"], assumableRoles: [], signalsSessions: true, readsOtherSessions: true },
        warnings: ["The administrator has broader database privileges outside this grant."], grantable: true,
      } : null;
      const review = { id: `review-${++reviewed}`, scope, options: args.options, sql,
        operations: sql ? ["list_objects", "execute_read_query"] : ["list_objects", "describe_object"], warnings: [] };
      reviews.set(review.id, { review, previous });
      return review;
    }
    if (command === "mcp_access_grant") {
      const { review, previous } = reviews.get(args.reviewId) ?? {};
      current(review?.scope, workspace);
      if (!reviews.delete(args.reviewId) || args.consent !== true || review.sql?.identity.canWrite && !args.acknowledgeWrite) throw "Missing approval.";
      if (previous && fixture.holdReplacement) await new Promise(resolve => { fixture.releaseReplacement = resolve; });
      if (previous && (grants.get(previous.id) !== previous || fixture.failReplacement)) throw "The replacement could not be applied.";
      const grant = { id: "access-grant-" + ++granted, clientId: client.id, scope: review.scope, options: review.options, operations: review.operations,
        expiresAt: expiry(review.options.minutes), sqlGrantId: review.sql ? "sql-grant-" + granted : null };
      if (previous) {
        grants.delete(previous.id);
        sqlGrants.delete(previous.sqlGrantId);
      }
      if (review.sql) {
        const { connectionId, connectionRevision, connectionName, environment, database, engine } = grant.scope;
        const { login, role } = review.sql.identity;
        const { caps, automaticRelease, minutes: duration } = grant.options;
        sqlGrants.set(grant.sqlGrantId, { id: grant.sqlGrantId, clientId: client.id, clientLabel: client.label,
          connectionId, connectionRevision, connectionName, environment, database, engine, login, role, caps, automaticRelease,
          duration, expiresAt: grant.expiresAt, status: "active", warnings: review.sql.warnings, failures: 0, failureBudget: 3 });
      }
      grants.set(grant.id, grant);
      return grant;
    }
    if (command === "mcp_access_duration") {
      const grant = grants.get(args.grantId);
      if (!grant || !validDuration(args.minutes)) throw "The duration review is stale.";
      grant.options = { ...grant.options, minutes: args.minutes };
      grant.expiresAt = expiry(args.minutes);
      const sql = sqlGrants.get(grant.sqlGrantId);
      if (sql) Object.assign(sql, { duration: args.minutes, expiresAt: grant.expiresAt });
      return structuredClone(grant);
    }
    if (command === "mcp_access_forget") {
      const item = persistent.get(args.id);
      if (client.connected || !persistent.delete(args.id)) throw "Remembered access is no longer available.";
      fixture.forgotten = item;
      fixture.afterRevoke = true;
      return;
    }
    if (command === "mcp_access_restore") {
      if (!client.connected || !persistent.has(args.id) || !fixture.restoreError) throw Error("Invalid restore fixture.");
      throw fixture.restoreError;
    }
    if (command === "mcp_access_revoke") {
      sqlGrants.delete(grants.get(args.grantId)?.sqlGrantId);
      grants.delete(args.grantId);
      return;
    }
    throw new Error(command);
  };
}

function delayedSqliteUtilityHost() {
  const { order, spaces } = window.host;
  const sqliteWorkspace = order[0];
  spaces.get(sqliteWorkspace).current = { state: "sqlite", receipt: {
    selectionId: "fixture", requestId: "sqlite-admit", sessionId: "sqlite-catalog",
    access: "read_only", name: "assistant.sqlite", path: "/fixture/assistant.sqlite",
    created: false, sqliteVersion: "3.54.1", sizeBytes: "8192",
  } };
  const native = window.__TAURI_INTERNALS__;
  const invoke = native.invoke;
  const fixture = window.sqliteUtilityFixture = {};
  const contextReady = new Promise(resolve => { fixture.releaseContext = resolve; });
  native.invoke = async (command, args, options) => {
    const workspace = options?.headers?.["datastratum-workspace"];
    if (command === "sqlite_catalog_objects" && workspace === sqliteWorkspace && args.sessionId === "sqlite-catalog") {
      return { sessionId: args.sessionId, pageId: "sqlite-explorer-page", schemaVersion: 1, offset: 0, objects: [], hasNext: false };
    }
    if (command === "workspace_open") {
      fixture.workspace = await invoke(command, args, options);
      return fixture.workspace;
    }
    if (command === "workbench_context" && fixture.workspace && workspace === fixture.workspace) {
      fixture.readingContext = true;
      await contextReady;
    }
    return invoke(command, args, options);
  };
}

async function verifyFirstOpenFromSqlite(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1240, height: 820 } });
  watch(page);
  await page.addInitScript({ content: `window.hostBlankFixture = true; (${multiHost.toString()})();(${accessHost.toString()})();(${delayedSqliteUtilityHost.toString()})();` });
  const button = (name, parent = page) => parent.getByRole("button", { name, exact: true });
  const tabs = page.getByRole("tablist", { name: "Workspace documents" });
  const integrations = tabs.getByRole("tab", { name: /^AI integrations/ });
  try {
    await page.goto(origin);
    const receipt = page.getByRole("region", { name: "SQLite connection receipt" });
    await receipt.getByText("Connection details", { exact: true }).click();
    await receipt.getByText("/fixture/assistant.sqlite", { exact: true }).waitFor();
    await button("Find a command").click();
    await button("AI integrations", page.getByRole("dialog", { name: "Command palette" })).click();
    await page.waitForFunction(() => window.sqliteUtilityFixture.readingContext === true);
    const workspace = await page.evaluate(() => {
      window.sqliteUtilityFixture.releaseContext();
      return window.sqliteUtilityFixture.workspace;
    });
    const utilityPane = page.locator(`#workspace-pane-${workspace}`);
    await button("Connect assistant", utilityPane).click();
    await utilityPane.getByRole("heading", { name: "Choose assistant", exact: true }).waitFor();
    assert.equal(await integrations.count(), 1);
    assert.equal(await integrations.getAttribute("aria-controls"), `workspace-pane-${workspace}`);
    assert.equal(await integrations.getAttribute("aria-selected"), "true");
    assert.equal(await page.evaluate(() => window.host.calls.filter(call => call.cmd === "workspace_open").length), 1);
    const explorer = page.getByRole("complementary", { name: "Explorer", exact: true });
    // An open file starts expanded so its tables are one step away.
    assert.equal(await explorer.getByRole("button", { name: /^assistant\.sqlite\s*Open$/ }).getAttribute("aria-expanded"), "true");
    await button("Connection details", explorer).click();
    await receipt.getByText("Read only", { exact: true }).waitFor();
    await integrations.click();
    await utilityPane.getByRole("heading", { name: "Choose assistant", exact: true }).waitFor();
    console.log("AI integrations opened on the first action from SQLite and kept its tab after the new workspace loaded.");
  } finally { await page.close(); }
}

export async function verifyAiAccess(browser, origin, watch) {
  await verifyFirstOpenFromSqlite(browser, origin, watch);
  const page = await browser.newPage({ viewport: { width: 1240, height: 820 } });
  watch(page);
  await page.addInitScript({ content: `window.hostBlankFixture = true; window.hostTransferMariaDb = true; (${multiHost.toString()})();(${accessHost.toString()})();` });
  const button = (name, within = page) => within.getByRole("button", { name, exact: typeof name === "string" });
  const calls = command => page.evaluate(command => window.accessFixture.calls.filter(call => call.command === command), command);
  const snapshot = () => page.evaluate(() => window.accessFixture.snapshot());
  const shot = name => process.env.DS_MCP_SET_EVIDENCE_DIR
    ? page.screenshot({ path: process.env.DS_MCP_SET_EVIDENCE_DIR + "/" + name + ".png" }) : Promise.resolve();
  try {
    await page.goto(origin);
    await button("Find a command").click();
    await button("AI integrations", page.getByRole("dialog", { name: "Command palette" })).click();
    const roster = page.getByRole("region", { name: "Assistants", exact: true });
    await button(/Synthetic SQL assistant/, roster).click();
    await button("Choose database access").click();
    const wizard = page.getByRole("region", { name: "Share database access", exact: true });
    const picker = wizard.getByRole("region", { name: "Database to share" });
    const connection = picker.getByRole("combobox", { name: /^Connection/ });
    const database = picker.getByRole("combobox", { name: /^Database/ });
    assert.equal(await database.isDisabled(), true);
    assert.equal((await calls("mcp_access_inspect")).length, 0);
    await connection.selectOption({ label: "Shop-local · MariaDB" });
    await page.waitForFunction(() => typeof window.host.releaseSavedConnection === "function");
    await page.evaluate(() => window.host.releaseSavedConnection());
    await database.locator("option[value=quality]").waitFor({ state: "attached" });
    assert.equal(await database.inputValue(), "");
    assert.equal((await calls("mcp_access_inspect")).length, 0, "the server-only session cannot be reviewed");
    await database.selectOption("quality");
    await page.waitForFunction(() => typeof window.accessFixture.releaseEarlierReview === "function");
    await button("Enter database name…", wizard).click();
    await wizard.getByLabel("Database name", { exact: true }).fill("shop_archive");
    await button("Use database", wizard).click();
    const choice = wizard.getByRole("checkbox", { name: /^shop_archive\.inventory(?!_)/ });
    await choice.waitFor();
    await page.evaluate(() => window.accessFixture.releaseEarlierReview());
    await button("More objects", wizard).click();
    await wizard.getByRole("checkbox", { name: /^shop_archive\.inventory_totals/ }).waitFor();
    const dottedNamespace = wizard.getByRole("checkbox", { name: /^"shop_archive\.part"\.inventory\s*table$/ });
    const dottedName = wizard.getByRole("checkbox", { name: /^shop_archive\."part\.inventory"\s*table$/ });
    const dottedView = wizard.getByRole("checkbox", { name: /^shop_archive\."part\.inventory"\s*view$/ });
    await dottedNamespace.waitFor();
    await dottedName.waitFor();
    assert.equal(await database.inputValue(), "shop_archive");
    assert.equal(await connection.locator("option", { hasText: "Shop-local · MariaDB" }).count(), 1);
    const inspect = await calls("mcp_access_inspect");
    const child = await page.evaluate(() => [...window.host.spaces].find(([, item]) => item.current.target?.database === "shop_archive")?.[0]);
    assert.equal(inspect.length, 2);
    assert.equal(inspect[1].workspace, child);
    assert.equal(inspect[1].args.workspaceId, child);
    assert.match(inspect[1].args.sessionId, /-shop_archive-/);
    const configure = wizard.getByRole("region", { name: "Configure database access", exact: true });
    assert.equal(await configure.getByRole("heading", { name: "Approved execution", exact: true }).count(), 0);
    assert.equal(await button("Review staging change", configure).count(), 0);
    assert.equal(await button("Review access", wizard).isDisabled(), true);
    const review = wizard.getByRole("region", { name: "Review database access", exact: true });
    const preset = name => wizard.getByRole("radio", { name, exact: true });
    const decision = name => wizard.getByRole("combobox", { name: "Access preset · " + name, exact: true });
    const limitObjects = wizard.getByRole("radio", { name: "Select eligible objects", exact: true });
    const allObjects = wizard.getByRole("radio", { name: "All eligible objects in this database", exact: true });
    await preset("Analyze").check();
    await button("Review access", wizard).click();
    await review.getByText("Administrator login · Restricted SQL", { exact: true }).waitFor();
    assert.equal(await review.getByText(/The owner of a table or its schema can run code/).count(), 0, "the table owner note is for PostgreSQL only");
    assert.equal((await calls("mcp_access_review")).at(-1).args.options.objects, null);
    await button("Use schema only", review).click();
    await button("Grant access", review).waitFor();
    await review.getByText(/All eligible objects in shop_archive/).waitFor();
    const broadSchemaReview = (await calls("mcp_access_review")).at(-1).args.options;
    assert.deepEqual(broadSchemaReview.capabilities, ["schema"]);
    assert.equal(broadSchemaReview.objects, null);
    assert.equal(broadSchemaReview.automaticRelease, false);
    await button("Edit access", review).click();
    assert(await allObjects.isChecked());
    assert(await button("Review access", configure).isEnabled());
    await limitObjects.check();
    await choice.check();
    await button("More objects", wizard).click();
    await dottedView.check();
    assert.equal(await dottedNamespace.isChecked(), false);
    assert.equal(await dottedName.isChecked(), false);
    const duration = wizard.getByRole("combobox", { name: /^Access duration/ });
    await duration.selectOption("60");
    await wizard.getByText("Ends at the time limit, on assistant or database disconnect, or on revocation. Until revoked is offered only for an assistant with its own security key, and not for SQLite files.", { exact: true }).waitFor();
    assert.equal(await duration.locator('option[value="persistent"]').count(), 0);
    assert.equal(await duration.getByRole("option", { name: "8 hours", exact: true }).count(), 1);
    assert.equal(await duration.getByRole("option", { name: "No time limit for this session", exact: true }).count(), 1);
    await button("Review access", wizard).click();
    await review.getByText("2 selected objects", { exact: true }).click();
    await review.getByText("shop_archive.inventory", { exact: true }).waitFor();
    assert.equal(await review.getByText("shop_archive.inventory_totals", { exact: true }).count(), 0);
    const selectedDotted = review.getByRole("listitem").filter({hasText:'shop_archive."part.inventory"'});
    await selectedDotted.getByText("view", {exact:true}).waitFor();
    assert.equal(await review.getByText('"shop_archive.part".inventory', {exact:true}).count(), 0);
    assert.equal(await review.getByRole("checkbox").count(), 0);
    await button("Edit access", review).click();
    await preset("Develop").check();
    assert.equal(await decision("Open workbench documents").inputValue(), "allow");
    assert.equal(await decision("Open a proposed change as a draft").inputValue(), "allow");
    await preset("Analyze").check();
    assert.equal(await decision("Open workbench documents").inputValue(), "block");
    assert.equal(await decision("Explain a query plan").inputValue(), "allow");
    await decision("Run read-only SQL").selectOption("ask");
    assert(await preset("Custom").isChecked());
    assert.equal(await decision("Explain a query plan").inputValue(), "allow");
    const limit = wizard.getByRole("spinbutton", { name: "Maximum rows" });
    await limit.focus();
    assert.equal(await limit.inputValue(), "50");
    assert.equal(await wizard.getByRole("spinbutton", { name: "Time limit (seconds)" }).inputValue(), "10");
    await wizard.getByRole("radio", { name: "Review each result before release" }).check();
    await button("Review access", wizard).click();
    await review.getByText("Administrator login · Restricted SQL", { exact: true }).waitFor();
    const boundary = review.getByText(/SELECT on ordinary application tables in the reviewed database/);
    await boundary.waitFor();
    assert.match(await boundary.innerText(), /Views, system objects and arbitrary functions are excluded/);
    assert.equal(await review.getByText(/Read-only SQL can also reach other databases/).count(), 0);
    assert.equal(await review.getByRole("checkbox").count(), 0);
    assert(await button("Grant access as root@%", review).isEnabled());
    await review.getByText("DataStratum asks before sending each SQL result.", { exact: true }).waitFor();
    const sqlReview = (await calls("mcp_access_review")).at(-1).args.options;
    assert.equal(sqlReview.permissions.sql, "ask");
    assert.equal(sqlReview.permissions.explain, "allow");
    assert.equal(sqlReview.automaticRelease, false);
    const reviewedRelease = review.getByRole("combobox", { name: "SQL results", exact: true });
    const precedingReview = (await calls("mcp_access_review")).length;
    await reviewedRelease.selectOption("share");
    await page.waitForFunction(count => window.accessFixture.calls.filter(c => c.command === "mcp_access_review").length > count, precedingReview);
    await review.getByText(/bounded SQL results automatically/).waitFor();
    assert.equal((await calls("mcp_access_review")).at(-1).args.options.permissions.sql, "ask");
    await reviewedRelease.selectOption("review");
    await review.getByText("DataStratum asks before sending each SQL result.", { exact: true }).waitFor();
    await shot("administrator-sql-review");
    assert.equal((await calls("mcp_access_grant")).length, 0);
    await button("Use schema only", review).click();
    await review.getByText("2 selected objects", { exact: true }).click();
    await review.getByText("shop_archive.inventory", { exact: true }).waitFor();
    await review.getByText('shop_archive."part.inventory"', { exact: true }).waitFor();
    const selectedSchemaReview = (await calls("mcp_access_review")).at(-1).args.options;
    const selectedObjects = [
      { namespace: "shop_archive", name: "inventory", kind: "table" },
      { namespace: "shop_archive", name: "part.inventory", kind: "view" },
    ];
    assert.deepEqual(selectedSchemaReview.capabilities, ["schema"]);
    assert.deepEqual(selectedSchemaReview.objects, selectedObjects);
    await button("Edit access", review).click();
    assert.equal(await decision("Run read-only SQL").inputValue(), "block");
    assert.equal(await decision("Explain a query plan").inputValue(), "block");
    assert(await limitObjects.isChecked());
    assert(await choice.isChecked());
    await button("More objects", wizard).click();
    await dottedView.waitFor();
    assert(await dottedView.isChecked());
    await button("Review access", wizard).click();
    assert(await button("Grant access", review).isEnabled());
    await button("Grant access", review).click();
    await wizard.getByRole("heading", { name: "Access granted", exact: true }).waitFor();
    const receipt = wizard.getByRole("region", { name: "Access granted" });
    await receipt.getByText("Synthetic SQL assistant", { exact: true }).waitFor();
    await receipt.getByText(/Schema and statistics/).waitFor();
    await receipt.getByText("MariaDB", { exact: true }).waitFor();
    await receipt.getByText("2 selected objects", { exact: true }).click();
    await receipt.getByText("shop_archive.inventory", { exact: true }).waitFor();
    await receipt.getByText('shop_archive."part.inventory"', { exact: true }).waitFor();
    assert.equal(await receipt.getByText("shop_archive.inventory_totals", { exact: true }).count(), 0);
    assert.equal(await receipt.getByText("SQL reach and release", { exact: true }).count(), 0);
    await receipt.getByText("Permitted operations", { exact: true }).click();
    await receipt.getByText("describe_object", { exact: true }).waitFor();
    const requests = await calls("mcp_access_review");
    assert.deepEqual(requests.at(-1).args.options.objects, selectedObjects);
    assert.deepEqual(requests.at(-1).args.options.capabilities, ["schema"]);
    assert.equal(requests.at(-1).args.options.minutes, 60);
    const grants = await calls("mcp_access_grant");
    assert.deepEqual(grants, [{ command: "mcp_access_grant", workspace: child,
      args: { clientId: "fixture-assistant", reviewId: `review-${requests.length}`, consent: true, acknowledgeWrite: false } }]);
    await button("Back to client",receipt).click();
    await page.getByLabel("Preference name",{exact:true}).fill("Archive schema review");
    await button("Save current database preferences").click();
    await page.getByRole("status").getByText("Preferences saved.").waitFor();
    assert.deepEqual((await calls("mcp_preferences_save")).at(-1).args,
      {clientId:"fixture-assistant",name:"Archive schema review",grantIds:["access-grant-1"],setIds:[]});
    const original = (await snapshot())[0];
    await button("Change duration…").click();
    const editDuration = page.getByRole("combobox", { name: /^Access duration/ });
    await editDuration.selectOption("480");
    await button("Cancel").click();
    await button("Change duration…").click();
    assert.equal((await calls("mcp_access_duration")).length, 0);
    assert.deepEqual(await snapshot(), [original]);
    await editDuration.selectOption("480");
    await button("Save duration").click();
    await button("Change duration…").click();
    const extended = (await snapshot())[0];
    assert.equal(extended.options.minutes, 480);
    assert(Date.parse(extended.expiresAt) - Date.now() > 7 * 60 * 60_000);
    assert.deepEqual({ ...extended, options: original.options, expiresAt: original.expiresAt }, original);
    await editDuration.selectOption("session");
    await button("Save duration").click();
    await button("Change permissions…").waitFor();
    const untimed = (await snapshot())[0];
    assert.equal(untimed.id, original.id);
    assert.equal(untimed.options.minutes, "session");
    assert.equal(untimed.expiresAt, null);
    assert.deepEqual((await calls("mcp_access_duration")).map(call => call.args), [
      { clientId: "fixture-assistant", grantId: original.id, minutes: 480 },
      { clientId: "fixture-assistant", grantId: original.id, minutes: "session" },
    ]);

    async function reviewReplacement(minutes = "session") {
      await button("Change permissions…").click();
      await connection.selectOption({ label: "Shop-local · MariaDB" });
      await database.selectOption("shop_archive");
      await decision("Run read-only SQL").selectOption("ask");
      await wizard.getByRole("radio", { name: "Review each result before release" }).check();
      await duration.selectOption(minutes);
      await button("Review access", wizard).click();
      await button("Grant access as root@%", review).waitFor();
      assert.deepEqual(await snapshot(), [untimed]);
      assert.equal((await calls("mcp_access_review")).at(-1).args.replaceGrantId, original.id);
    }
    await reviewReplacement();
    await button("Back to client", wizard).click();
    await button("Revoke database access…").waitFor();
    assert.equal((await calls("mcp_access_grant")).length, 1);
    assert.deepEqual(await snapshot(), [untimed]);

    await page.evaluate(() => { window.accessFixture.failReplacement = true; });
    await reviewReplacement();
    await button("Grant access as root@%", review).click();
    await wizard.getByRole("alert").first().waitFor();
    assert.deepEqual(await snapshot(), [untimed]);
    await button("Back to client", wizard).click();
    await button("Revoke database access…").waitFor();

    await page.evaluate(() => {
      window.accessFixture.failReplacement = false;
      window.accessFixture.holdReplacement = true;
    });
    await reviewReplacement("60");
    const administratorGrant = button("Grant access as root@%", review);
    const sqlChoice = review.getByRole("combobox", { name: "Read-only SQL", exact: true });
    await sqlChoice.selectOption({ label: "Allow" });
    await reviewedRelease.selectOption({ label: "Share automatically" });
    await review.getByRole("combobox", { name: "Access duration", exact: true }).selectOption({ label: "No time limit for this session" });
    await review.getByText("Ends on assistant or database disconnect, or revocation. Approve access again after reconnecting. Until revoked is offered only for an assistant with its own security key, and not for SQLite files.", { exact: true }).waitFor();
    await review.getByText(/bounded SQL results automatically/).waitFor();
    await review.getByText("Administrator login · Restricted SQL", { exact: true }).waitFor();
    assert(await administratorGrant.isEnabled());
    const approvedReviews = await calls("mcp_access_review");
    const approvedReview = approvedReviews.at(-1);
    assert.equal(approvedReview.workspace, child);
    assert.equal(approvedReview.args.replaceGrantId, original.id);
    assert.equal(approvedReview.args.options.minutes, "session");
    assert.equal(approvedReview.args.options.permissions.sql, "allow");
    assert.equal(approvedReview.args.options.automaticRelease, true);
    assert.deepEqual(approvedReview.args.options.caps, { maxRows: 50, maxBytes: 16_384, timeoutSeconds: 10 });
    await administratorGrant.scrollIntoViewIfNeeded();
    await shot("administrator-session-access");
    await administratorGrant.click();
    await page.waitForFunction(() => typeof window.accessFixture.releaseReplacement === "function");
    assert.deepEqual(await snapshot(), [untimed]);
    assert.equal((await calls("mcp_access_revoke")).length, 0);
    await page.evaluate(() => window.accessFixture.releaseReplacement());
    await receipt.getByRole("heading", { name: "Access granted", exact: true }).waitFor();
    const [replaced] = await snapshot();
    assert.notEqual(replaced.id, original.id);
    assert.equal(replaced.options.permissions.sql, "allow");
    assert.equal(replaced.options.automaticRelease, true);
    assert.equal(replaced.options.minutes, "session");
    assert.equal(replaced.expiresAt, null);
    assert.equal(replaced.scope.database, "shop_archive");
    assert.deepEqual((await calls("mcp_access_grant")).at(-1), { command: "mcp_access_grant", workspace: child,
      args: { clientId: "fixture-assistant", reviewId: `review-${approvedReviews.length}`, consent: true, acknowledgeWrite: true } });
    await button("Back to client", receipt).click();
    const managed = page.locator(".ai-grant").filter({ has: page.getByRole("heading", { name: "Shop-local / shop_archive", exact: true }) });
    await managed.getByText(/No time limit for this session/).waitFor();
    await managed.getByText(/Active permissions.*Read-only SQL/).waitFor();
    await managed.getByText("Scope and operations", { exact: true }).click();
    await managed.getByText("Run read-only SQL", { exact: true }).locator("..").getByText("Allow", { exact: true }).waitFor();
    await managed.getByText(/bounded SQL results automatically/).waitFor();
    await button("Revoke database access…").click();
    await button("Revoke database access", page.getByRole("dialog", { name: "Revoke database access?" })).click();
    await page.getByText("Database access revoked.", { exact: true }).waitFor();

    const before = (await calls("mcp_access_inspect")).length;
    const beforeGrant = (await calls("mcp_access_grant")).length;
    await button("Review saved preferences").click();
    await button("Connect and review").waitFor();
    assert.equal((await calls("mcp_access_inspect")).length,before,"preference preview alone must not acquire a fresh session");
    assert.equal((await calls("mcp_access_grant")).length, beforeGrant);
    await button("Connect and review").click();
    const fresh = button("Grant reviewed access");
    await fresh.waitFor();
    assert.equal((await calls("mcp_access_grant")).length, beforeGrant, "review must wait for a fresh explicit decision");
    if (process.env.DS_MCP_SET_EVIDENCE_DIR) {
      await page.screenshot({path:process.env.DS_MCP_SET_EVIDENCE_DIR+"/saved-preference-fresh-review.png"});
    }
    await fresh.click();
    await page.waitForFunction(count => window.accessFixture.calls.filter(c => c.command === "mcp_access_grant").length === count, beforeGrant + 1);
    assert.notEqual((await calls("mcp_access_grant")).at(-1).args.reviewId, grants[0].args.reviewId);
    await page.evaluate(() => {
      window.accessFixture.verifyRegistration();
      window.dispatchEvent(new Event("focus"));
    });
    await button("Change duration…").click();
    await editDuration.locator('option[value="persistent"]').waitFor({ state: "attached" });
    await editDuration.selectOption("persistent");
    await page.getByText(/Only this assistant, reconnecting with its saved key, can resume with the same database open.*DataStratum never reopens the connection or retrieves credentials automatically/).waitFor();
    await button("Save duration").click();
    await button("Change duration…").waitFor();
    const remembered = (await snapshot())[0];
    assert.equal(remembered.options.minutes, "persistent");
    assert.equal(remembered.expiresAt, null);
    await button("Remove preferences Archive schema review").click();
    await button("Confirm removal").click();
    await page.getByRole("status").getByText("Preferences removed.").waitFor();
    assert.equal(await button("Review saved preferences").count(),0);
    await page.evaluate(() => {
      window.accessFixture.disconnect();
      window.dispatchEvent(new Event("focus"));
    });
    const rememberedSection = page.getByRole("heading", { name: "Remembered access", exact: true }).locator("..");
    await page.getByRole("heading", { name: "Bridge disconnected", exact: true }).waitFor();
    await rememberedSection.getByText(/Until revoked · Waiting for this assistant to reconnect with its saved key/).waitFor();
    await shot("remembered-access-offline");
    const restore = button("Restore access", rememberedSection);
    assert.equal(await restore.count(), 0);
    await rememberedSection.getByText("It returns without asking you when this assistant reconnects with its saved key.", { exact: true }).waitFor();
    assert.equal((await calls("mcp_access_restore")).length, 0);
    await page.evaluate(() => {
      window.accessFixture.reconnect();
      window.dispatchEvent(new Event("focus"));
    });
    const knownRestoreError = "Open the original saved connection in its workbench window, then try restoring access again.";
    const privateDiagnostic = "fixture_private_restore_diagnostic";
    for (const [nativeError, visibleNotice] of [
      [knownRestoreError, "Open the original saved connection and sign in before restoring access."],
      [`${knownRestoreError} ${privateDiagnostic}`, "Restore was not confirmed. Verify the assistant is connected and open the original saved database before retrying."],
    ]) {
      await page.evaluate(message => { window.accessFixture.restoreError = message; }, nativeError);
      await restore.click();
      await page.getByRole("status").getByText(visibleNotice, { exact: true }).waitFor();
      assert.equal(await page.getByText(privateDiagnostic, { exact: false }).count(), 0);
      assert.deepEqual(await snapshot(), []);
    }
    assert.deepEqual((await calls("mcp_access_restore")).map(call => call.args), [
      { clientId: "fixture-assistant", id: remembered.id }, { clientId: "fixture-assistant", id: remembered.id },
    ]);
    await page.evaluate(() => {
      window.accessFixture.disconnect();
      window.dispatchEvent(new Event("focus"));
    });
    await restore.waitFor({ state: "hidden" });
    const forget = page.getByRole("dialog", { name: "Revoke remembered access?", exact: true });
    // The revoke is carried out, the read after it fails, and the panel's next read is held:
    // while that read is out the list is cleared, so the revoked approval is never shown as remembered.
    await page.evaluate(() => { window.accessFixture.failOwn = true; });
    await button("Revoke remembered access…", rememberedSection).click();
    await forget.getByText("Shop-local / shop_archive", { exact: true }).waitFor();
    await button("Revoke remembered access", forget).click();
    await page.waitForFunction(() => window.accessFixture.heldReads.length === 1);
    await page.getByText("Checking local bridge…", { exact: true }).waitFor();
    assert.equal(await page.getByRole("heading", { name: "Remembered access", exact: true }).count(), 0);
    await page.evaluate(() => window.accessFixture.heldReads.shift()());
    await page.getByRole("status").getByText("The revoke was carried out.", { exact: true }).waitFor();
    await rememberedSection.waitFor({ state: "hidden" });
    assert.equal(await page.getByText("The action was not confirmed", { exact: false }).count(), 0);
    // The same approval again, revoked with every read working.
    await page.evaluate(() => { window.accessFixture.rememberAgain(); window.dispatchEvent(new Event("focus")); });
    await button("Revoke remembered access…", rememberedSection).click();
    await forget.getByText("Shop-local / shop_archive", { exact: true }).waitFor();
    await button("Revoke remembered access", forget).click();
    await page.getByRole("status").getByText("Remembered access revoked.").waitFor();
    await rememberedSection.waitFor({ state: "hidden" });
    assert.deepEqual((await calls("mcp_access_forget")).map(call => call.args), [
      { clientId: "fixture-assistant", id: remembered.id }, { clientId: "fixture-assistant", id: remembered.id }]);
    console.log("AI access passed · presets, exact MariaDB scope, administrator SQL, in-place duration updates, atomic replacement, and fresh saved-preference consent.");
  } finally { await page.close(); }
}

function requestHost() {
  const host = window.__TAURI_INTERNALS__, invoke = host.invoke;
  const client = { id: "fixture-inbox-client", label: "Fixture assistant", keyFingerprint: "b".repeat(64),
    clientKeyFingerprint: null, connected: true, status: "paired", grant: null };
  const pending = new Map(), grants = new Map(), accepted = new Map();
  const sessionAllowances = [];
  const fixture = window.assistantRequests = { calls: [], loseReply: false };
  fixture.remove = id => pending.delete(id);
  fixture.revoke = id => {
    const review = pending.get(id);
    if (review) grants.delete(review.request.grantId);
    pending.delete(id);
  };
  fixture.add = (id, database, sql, { operation = "open_in_editor", preflight = false, automatic = false, object = null, untimed = false } = {}) => {
    const [workspaceId, space] = [...window.host.spaces].find(([, item]) => item.current.target?.database === database
      || database === "main" && item.current.state === "sqlite");
    const target = space.current.target ?? { sessionId:space.current.receipt.sessionId, connectionId:space.current.receipt.sessionId,
      connectionRevision:0, connectionName:space.current.receipt.name, engine:"SQLite", environment:"local" };
    const engine = target.engine.toLowerCase().replace(/[^a-z]/g,"");
    const request = { id, clientId: client.id, grantId: "fixture-grant-" + id, operation, preflight, automatic, connectionName: target.connectionName,
      database, expiresAt: new Date(Date.now() + 60_000).toISOString() };
    const scope = { id: "fixture-scope-" + id, clientId: client.id, workspaceId, sessionId: target.sessionId, connectionName: target.connectionName,
      connectionId: target.connectionId, connectionRevision: target.connectionRevision, database, engine,
      environment: target.environment, role: "fixture_reader", capabilities: ["navigate", "propose"], warnings: [], productionEnabled: false };
    grants.set(request.grantId, { id: request.grantId, clientId: client.id, scope, expiresAt: untimed ? null : new Date(Date.now() + 900_000).toISOString(),
      options: { capabilities: ["navigate", "propose"], objects: null, minutes: untimed ? "session" : 15,
        caps: { maxRows: 50, maxBytes: 16 * 1024, timeoutSeconds: 10 }, automaticRelease: false },
      operations: [operation], sqlGrantId: null });
    const review = { request, scope, object, sql, reason:"Review a synthetic assistant request.", digest:(id==="first"?"a":"b").repeat(64) };
    pending.set(id,review);
  };
  host.invoke = async (cmd, args = {}, options) => {
    if (cmd === "mcp_clients_state") return { configuration:null, message:"", pending:[], clients:[client], activity:[], changeReceipts:[] };
    if (cmd === "mcp_inbox") return { paired:1, pending:pending.size,
      clients:[{ clientId:client.id, clientLabel:"Inbox assistant identity", paused:false, queryCount:0, contextRequests:0,
        verificationKey:client.keyFingerprint, catalog:null, access:[...grants.values()], sets:[], sql:[], pendingSql:0, sessionAllowances:[...sessionAllowances],
        requests:[...pending.values()].map(review=>review.request) }] };
    if (!["mcp_request_review", "mcp_request_decide", "mcp_request_handoff", "mcp_request_auto"].includes(cmd)) return invoke(cmd,args,options);
    const workspace = options?.headers?.["datastratum-workspace"];
    fixture.calls.push({cmd,args:structuredClone(args),workspace});
    if (cmd === "mcp_request_handoff") {
      const review = accepted.get(args.requestId);
      if (!review || !grants.has(review.request.grantId) || args.digest !== review.digest
        || args.workspaceId !== review.scope.workspaceId || args.sessionId !== review.scope.sessionId || workspace !== args.workspaceId) {
        throw "The approved handoff no longer matches its exact workspace and session.";
      }
      accepted.delete(args.requestId);
      return;
    }
    const review = pending.get(args.requestId);
    if (!review || !grants.has(review.request.grantId)) throw "The request is no longer available.";
    if (cmd === "mcp_request_review") return structuredClone(review);
    if (cmd === "mcp_request_auto") {
      if (!review.request.automatic || review.request.preflight) throw "This request still needs review.";
      pending.delete(args.requestId);
      accepted.set(args.requestId, review);
      return structuredClone(review);
    }
    if (typeof args.accept !== "boolean" || args.digest !== review.digest) throw "The reviewed request changed.";
    const current = window.host.spaces.get(review.scope.workspaceId)?.current;
    const session = current?.target?.sessionId ?? current?.receipt?.sessionId;
    if (session !== review.scope.sessionId || fixture.loseReply) throw "The request is no longer available.";
    pending.delete(args.requestId);
    if (args.accept && args.forSession) sessionAllowances.push({ grantIds:[review.request.grantId], operation:review.request.operation });
    if (!args.accept || review.request.preflight) return null;
    accepted.set(args.requestId, review);
    return structuredClone(review);
  };
}

export async function verifyAssistantInbox(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1240, height: 820 } });
  watch(page);
  await page.addInitScript({content:`(${multiHost.toString()})();(${requestHost.toString()})();`});
  const button=(parent,name)=>parent.getByRole("button",{name,exact:typeof name==="string"});
  const explorer=page.getByRole("complementary",{name:"Explorer"});
  const rail=page.getByRole("navigation",{name:"Workbench areas"});
  const documents=page.getByRole("tablist",{name:"Workspace documents"});
  const dialog=page.getByRole("dialog",{name:"Review assistant request"});
  const inbox=page.getByRole("region",{name:"Approvals inbox"});
  const draftSql="SELECT 'reviewed_fixture_text';";
  const reviewCount=(cmd)=>page.evaluate(cmd=>window.assistantRequests.calls.filter(call=>call.cmd===cmd).length,cmd);
  const nativeCalls=(cmd)=>page.evaluate(cmd=>window.host.calls.filter(call=>call.cmd===cmd),cmd);
  try {
    await page.goto(origin);
    await button(explorer,/^Orders dev/).click();
    await button(explorer,"reporting").click();
    await button(explorer,"sales").waitFor();
    const child = (await nativeCalls("workspace_open_database")).find(call=>call.args.database==="reporting");
    assert.ok(child);
    await button(explorer,/^Orders prod/).click();
    await button(explorer,"orders").last().click();
    await button(explorer,"New SQL for selected database").click();
    await documents.getByRole("tab",{name:/query-1\.sql.*Orders prod.*orders/,selected:true}).waitFor();
    await page.evaluate(sql=>{
      window.assistantRequests.add("first","reporting","SELECT 'denied_fixture_text';");
      window.assistantRequests.add("second","reporting",sql);
      window.dispatchEvent(new Event("focus"));
    },draftSql);

    const status=button(rail,"AI integrations");
    await page.waitForFunction(()=>Array.from(document.querySelectorAll('button[aria-label="AI integrations"]')).some(el=>/2 awaiting review/i.test(el.getAttribute("aria-description")??"")));
    assert.match(await status.getAttribute("aria-description"),/2 awaiting review/i);
    for (const width of [1240, 760]) {
      await page.setViewportSize({ width, height: 820 });
      assert(await status.evaluate(element => {
        const label = [...(element.querySelector("span")?.childNodes ?? [])].find(node => node.nodeType === Node.TEXT_NODE && node.textContent.trim() === "AI");
        if (!label) return false;
        const range = document.createRange();
        range.selectNodeContents(label);
        const text = range.getBoundingClientRect();
        const button = element.getBoundingClientRect();
        const rail = element.closest("nav").getBoundingClientRect();
        return text.width > 0 && text.left >= button.left && text.right <= button.right
          && text.left >= rail.left && text.right <= rail.right;
      }), `The AI integrations rail label fits at ${width}px with pending requests.`);
    }
    await page.setViewportSize({ width: 1240, height: 820 });
    await button(rail,"Activity").click();
    const activity=page.getByRole("complementary",{name:"Activity navigation"});
    await button(activity,"Review assistant requests").click();
    await inbox.getByText("Open SQL draft · Orders dev / reporting",{exact:true}).first().waitFor();
    const pendingButtons=inbox.getByRole("button",{name:"Review",exact:true});
    assert.equal(await pendingButtons.count(),2);
    assert.equal(await reviewCount("mcp_request_review"),0);
    assert.equal(await page.getByText(/reviewed_fixture_text|denied_fixture_text/).count(),0);
    await pendingButtons.first().click();
    await dialog.getByText(/denied_fixture_text/).waitFor();
    await dialog.getByText("Inbox assistant identity", { exact: true }).waitFor();
    assert.equal(await dialog.getByText("Fixture assistant", { exact: true }).count(), 0);
    await button(dialog,"Close review").click();
    assert.equal(await reviewCount("mcp_request_decide"),0);
    assert.equal(await pendingButtons.count(),2);
    await pendingButtons.first().click();
    await button(dialog,"Decline request").click();
    await dialog.waitFor({state:"hidden"});
    await page.waitForFunction(()=>window.assistantRequests.calls.some(c=>c.cmd==="mcp_request_decide"&&c.args.accept===false));
    assert.equal((await nativeCalls("editor_start")).length,0);
    assert.equal(await documents.getByRole("tab",{name:/query-.*\.sql/}).count(),1);
    await page.waitForFunction(()=>document.querySelectorAll('[aria-label="Approvals inbox"] button').length===1);
    await pendingButtons.first().click();
    await dialog.getByText(/reviewed_fixture_text/).waitFor();
    await button(dialog,"Open draft").click();
    await dialog.waitFor({state:"hidden"});
    await documents.getByRole("tab",{name:/Orders dev.*reporting/,selected:true}).waitFor();
    await page.locator(".sql-document:visible .view-lines").filter({hasText:"reviewed_fixture_text"}).waitFor();
    const reporting = await page.evaluate(()=>[...window.host.spaces].find(([,item])=>item.current.target?.database==="reporting")[0]);
    assert.notEqual(reporting,child.key);
    const selected = documents.getByRole("tab",{name:/Orders dev.*reporting/,selected:true});
    assert.equal(await selected.getAttribute("aria-controls"),"workspace-pane-"+reporting);
    const scopeSession = await page.evaluate(key=>window.host.spaces.get(key).current.target.sessionId, reporting);
    assert.deepEqual(await page.evaluate(()=>window.assistantRequests.calls.find(call=>call.cmd==="mcp_request_handoff")), {
      cmd:"mcp_request_handoff", workspace:reporting,
      args:{requestId:"second",digest:"b".repeat(64),workspaceId:reporting,sessionId:scopeSession},
    });
    const opensBeforeRetry=(await nativeCalls("editor_open")).length;
    assert.equal((await nativeCalls("editor_start")).length,0);
    assert.equal((await nativeCalls("editor_estimate")).length,0);
    assert.deepEqual(await page.evaluate(()=>window.assistantRequests.calls.filter(c=>c.cmd==="mcp_request_decide").map(c=>c.args)),[
      {requestId:"first",digest:"a".repeat(64),accept:false},
      {requestId:"second",digest:"b".repeat(64),accept:true},
    ]);
    await page.evaluate(()=>{
      window.assistantRequests.add("stale","reporting","SELECT 'unconfirmed_fixture_text';");
      window.assistantRequests.loseReply=true;
      window.dispatchEvent(new Event("focus"));
    });
    await status.click();
    await button(inbox,"Review").click();
    await dialog.getByText(/unconfirmed_fixture_text/).waitFor();
    await button(dialog,"Open draft").click();
    await dialog.getByRole("alert").getByText("The request is no longer available.").waitFor();
    assert.equal(await button(dialog,"Open draft").count(),0);
    assert.equal((await nativeCalls("editor_open")).length,opensBeforeRetry);
    assert.equal(await reviewCount("mcp_request_decide"),3);
    await button(dialog,"Close review").click();

    await page.evaluate(()=>{
      const fixture = window.assistantRequests;
      fixture.remove("stale");
      fixture.loseReply = false;
      fixture.add("revoked", "reporting", "SELECT 'revoked_fixture_text';");
      fixture.add("retained", "reporting", "SELECT 'retained_fixture_text';");
      window.dispatchEvent(new Event("focus"));
    });
    await pendingButtons.nth(1).waitFor();
    await pendingButtons.first().click();
    await dialog.getByText(/revoked_fixture_text/).waitFor();
    assert(await button(dialog,"Open draft").isEnabled());
    await page.evaluate(()=>{
      window.assistantRequests.revoke("revoked");
      window.dispatchEvent(new Event("focus"));
    });
    await dialog.getByRole("status").getByText("This request is no longer pending.").waitFor();
    assert.equal(await button(dialog,"Open draft").count(),0);
    assert.equal(await button(dialog,"Decline request").count(),0);
    assert.equal(await dialog.getByText(/revoked_fixture_text/).count(),0);
    assert.equal(await reviewCount("mcp_request_decide"),3);
    await button(dialog,"Close review").click();
    await button(inbox,"Review").waitFor();
    assert.equal(await pendingButtons.count(),1);
    await page.evaluate(()=>{
      window.assistantRequests.remove("retained");
      window.assistantRequests.add("read-once", "reporting", null, { operation:"list_objects", preflight:true });
      window.assistantRequests.add("read-session", "reporting", "SELECT 1", { operation:"explain_query", preflight:true });
      window.assistantRequests.add("read-denied", "reporting", "SELECT 2", { operation:"execute_read_query", preflight:true });
      window.dispatchEvent(new Event("focus"));
    });
    for (const [action, choice] of [["List database objects","Allow once"], ["Explain a query plan","Allow for session"],
      ["Run a read-only query","Deny"]]) {
      const row = inbox.locator(".ai-request").filter({hasText:"Ask first · " + action});
      await button(row,"Review").click();
      await dialog.getByRole("heading",{name:"Requested action",exact:true}).waitFor();
      assert.equal(await button(dialog,"Open draft").count(),0);
      if (choice === "Deny" && process.env.DS_MCP_SET_EVIDENCE_DIR) {
        await page.screenshot({path:process.env.DS_MCP_SET_EVIDENCE_DIR+"/assistant-ask-sql.png"});
      }
      await button(dialog,choice).click();
      await dialog.waitFor({state:"hidden"});
    }
    assert.deepEqual(await page.evaluate(()=>window.assistantRequests.calls.filter(c=>c.cmd==="mcp_request_decide").slice(-3).map(c=>c.args)), [
      {requestId:"read-once",digest:"b".repeat(64),accept:true},
      {requestId:"read-session",digest:"b".repeat(64),accept:true,forSession:true},
      {requestId:"read-denied",digest:"b".repeat(64),accept:false},
    ]);
    assert.equal(await reviewCount("mcp_request_handoff"),1, "approving preflight reads must not authorize editor handoff");
    await page.evaluate(()=>{
      window.assistantRequests.add("auto", "reporting", "SELECT 'automatic_unsent_fixture';", {automatic:true,untimed:true});
      window.dispatchEvent(new Event("focus"));
    });
    await page.locator(".sql-document:visible .view-lines").filter({hasText:"automatic_unsent_fixture"}).waitFor();
    assert.equal(await reviewCount("mcp_request_auto"),1);
    assert.equal(await reviewCount("mcp_request_handoff"),2);
    assert.equal(await reviewCount("mcp_request_decide"),6);
    const auto = await page.evaluate(()=>window.assistantRequests.calls.find(c=>c.cmd==="mcp_request_handoff" && c.args.requestId==="auto"));
    assert.deepEqual(auto?.args,{requestId:"auto",digest:"b".repeat(64),workspaceId:reporting,sessionId:scopeSession});
    for (const [id, operation, name, object] of [
      ["table", "open_table", "Open table", {namespace:"public",name:"items",kind:"table"}],
      ["diagram", "open_diagram", "Open diagram", null],
    ]) {
      await page.evaluate(({id,operation,object})=>{
        window.assistantRequests.add(id,"reporting",null,{operation,object});
        window.dispatchEvent(new Event("focus"));
      },{id,operation,object});
      await status.click();
      await button(inbox,"Review").click();
      await button(dialog,name).click();
      await page.waitForFunction(id=>window.assistantRequests.calls.some(c=>c.cmd==="mcp_request_handoff" && c.args.requestId===id),id);
      const handoff = await page.evaluate(id=>window.assistantRequests.calls.find(c=>c.cmd==="mcp_request_handoff" && c.args.requestId===id),id);
      assert.deepEqual(handoff.args,{requestId:id,digest:"b".repeat(64),workspaceId:reporting,sessionId:scopeSession});
    }
    assert.equal((await nativeCalls("editor_start")).length,0);
    await status.click();
    const roster = page.getByRole("region", { name: "Assistants", exact: true });
    await button(roster, /Fixture assistant.*Manage/).click();
    const allowances = page.getByRole("heading", { name: "Allowed for this session", exact: true }).locator("..");
    const allowed = allowances.getByRole("listitem").filter({ hasText: "Explain a query plan" });
    await allowed.getByText("Orders dev / reporting", { exact: true }).waitFor();
    assert.equal(await allowances.getByText("List database objects", { exact: true }).count(), 0);
    assert.equal(await allowances.getByText("Run a read-only query", { exact: true }).count(), 0);
    assert.equal(await allowances.getByText(/fixture-grant-/).count(), 0);
    console.log("Assistant inbox passed · exact approval text, Allow once/session and Deny, unsent automatic draft, exact table and diagram handoffs, and stale/revoked requests.");
  } finally { await page.close(); }
}

function assistantEngineHost() {
  const host=window.host;
  const fixtures=window.assistantEngineFixture={ calls:[], scopes:new Map(), snapshots:new Map() };
  const native=window.__TAURI_INTERNALS__, invoke=native.invoke;
  const [example]=host.spaces.values();
  const seed=(key,current)=>{
    host.order.push(key);
    host.spaces.set(key,{current});
  };
  const mysql=(family,version)=>{
    const database=family+"_fixture";
    return {state:"connected",target:{...example.current.target,connectionName:family+" fixture",connectionId:family+"-profile",
      sessionId:family+"-catalog",engine:(family==="mysql"?"MySQL":"MariaDB")+" "+version,
      database,schema:"",mysqlUsername:"fixture_reader",mysqlIdentity:{state:"reported",family,version,comment:"Fixture",database}}};
  };
  seed("mysql-workspace",mysql("mysql","8.4.13"));
  seed("maria-workspace",mysql("mariadb","11.4.8"));
  seed("sqlite-workspace",{state:"sqlite",receipt:{selectionId:"fixture",requestId:"fixture-admit",sessionId:"sqlite-catalog",access:"read_only",
    name:"assistant.sqlite",path:"/fixture/assistant.sqlite",created:false,sqliteVersion:"3.54.1",sizeBytes:"8192"}});
  const network=(engine,name,database)=>({state:"connected",target:{...example.current.target,engine,connectionName:name,
    connectionId:database+"-"+engine,sessionId:engine+"-catalog",database,schema:""}});
  seed("sqlserver-workspace",network("SQL Server 16","SQL Server fixture","finance"));
  seed("mongodb-workspace",network("MongoDB","Mongo fixture","admin"));
  seed("redis-workspace",network("Redis","Redis fixture","0"));
  native.invoke=async(cmd,args={},options)=>{
    const key=options?.headers?.["datastratum-workspace"];
    const entry=host.spaces.get(key)?.current;
    fixtures.calls.push({cmd,args:structuredClone(args),key});
    if(cmd==="mysql_editor_open") {
      const target=entry?.target,{source}=args;
      if(source.sessionId!==target?.sessionId || source.database!==target.database || source.connectionId!==target.connectionId) throw "Wrong MySQL authority.";
      const snapshot={source,editorId:"editor-"+target.sessionId,available:true,sqlMode:"",autocommit:true,transaction:"idle",batch:null};
      fixtures.snapshots.set(snapshot.editorId,snapshot);
      return snapshot;
    }
    if(cmd==="mysql_editor_status")return fixtures.snapshots.get(args.editorId);
    if(cmd==="mysql_editor_close" || cmd==="sqlite_editor_close" || cmd==="sqlserver_close")return;
    if(cmd==="sqlite_editor_open")return invoke(cmd,args,options);
    if(cmd==="sqlserver_open") {
      const {target}=host.spaces.get(args.workspaceKey)?.current ?? {};
      if(!target || target.sessionId!==args.catalogSession) throw "Wrong SQL Server authority.";
      return {sessionId:"tds-editor-"+fixtures.calls.filter(call=>call.cmd==="sqlserver_open").length,identity:{spid:62,database:fixtures.returnDifferentDatabase?"wrong_fixture":target.database,
        login:"fixture_reader",databaseUser:"fixture_reader",version:"16",edition:"Developer Edition"}};
    }
    if(cmd==="connection_databases" && ["MongoDB","Redis"].includes(entry?.target?.engine)) {
      return {names:entry.target.engine==="MongoDB"?["admin","shop"]:["0","3"],next:null,limited:false,message:null};
    }
    if(cmd==="data_movement_endpoints") return [...host.spaces].flatMap(([workspaceId,scope])=>{
      const target=scope.current.target;
      if(!target)return [];
      const engine=target.engine==="PostgreSQL"?"postgres":target.engine.toLowerCase().replace(/[^a-z]/g,"");
      return [{id:{workspaceId,sessionId:target.sessionId},engine,name:target.connectionName,database:target.database,environment:target.environment,writeBlocker:null}];
    });
    if(cmd==="mcp_access_inspect") {
      const target=entry?.target;
      const developmentPostgres=target?.connectionId==="dev" && target.database==="orders";
      if(!target || key!==args.workspaceId || target.sessionId!==args.sessionId || !developmentPostgres && !["shop","3"].includes(target.database)) throw "Wrong reviewed database.";
      const scope={id:"access-"+target.sessionId,clientId:args.clientId,workspaceId:key,sessionId:target.sessionId,connectionId:target.connectionId,
        connectionRevision:target.connectionRevision,connectionName:target.connectionName,database:target.database,engine:target.engine.toLowerCase(),
        environment:target.environment,role:"fixture_reader",capabilities:["schema","navigate"],warnings:[],productionEnabled:false};
      fixtures.scopes.set(scope.id,scope);
      return scope;
    }
    if(cmd==="mcp_access_objects") {
      const scope=fixtures.scopes.get(args.scopeId);
      if(!scope || scope.workspaceId!==key)throw "Wrong discovery scope.";
      const kind=scope.engine==="postgresql"?"table":scope.engine==="mongodb"?"collection":"keyspace";
      return {objects:[{namespace:kind==="table"?"public":scope.database,name:"fixture_"+kind,kind}],next:null};
    }
    if(cmd==="mcp_access_review") {
      const scope=fixtures.scopes.get(args.scopeId);
      if(!scope || scope.workspaceId!==key)throw "Wrong review scope.";
      return {id:"review-"+scope.sessionId,scope,options:args.options,sql:null,warnings:[],
        operations:scope.engine==="mongodb"?["list_objects","describe_object"]:["list_objects"]};
    }
    return invoke(cmd,args,options);
  };
}

export async function verifyAssistantEngines(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1240,height:820}});
  watch(page);
  await page.addInitScript({content:[multiHost,assistantEngineHost,requestHost].map(fn=>`(${fn.toString()})();`).join("")});
  const button=(parent,name)=>parent.getByRole("button",{name,exact:true});
  const rail=page.getByRole("navigation",{name:"Workbench areas"});
  const docs=page.getByRole("tablist",{name:"Workspace documents"});
  const inbox=page.getByRole("region",{name:"Approvals inbox"});
  const dialog=page.getByRole("dialog",{name:"Review assistant request"});
  const status=button(rail,"AI integrations");
  const calls=cmd=>page.evaluate(cmd=>window.assistantEngineFixture.calls.filter(call=>call.cmd===cmd),cmd);
  try {
    await page.goto(origin);
    const cases=[
      {id:"mysql",database:"mysql_fixture",workspace:"mysql-workspace",command:"mysql_editor_open",owns:(args)=>args.source.sessionId==="mysql-catalog"&&args.source.database==="mysql_fixture"},
      {id:"mariadb",database:"mariadb_fixture",workspace:"maria-workspace",command:"mysql_editor_open",owns:(args)=>args.source.sessionId==="mariadb-catalog"&&args.source.database==="mariadb_fixture"},
      {id:"sqlite",database:"main",workspace:"sqlite-workspace",command:"sqlite_editor_open",owns:(args)=>args.sessionId==="sqlite-catalog"},
      {id:"sqlserver",database:"finance",workspace:"sqlserver-workspace",command:"sqlserver_open",owns:(args)=>args.workspaceKey==="sqlserver-workspace"&&args.catalogSession==="SQL Server 16-catalog"},
    ];
    for(const {id,database,workspace,command,owns} of cases) {
      const marker=id+"_assistant_text";
      await page.evaluate(({id,database,marker})=>{
        window.assistantRequests.add(id,database,"SELECT '"+marker+"';");
        window.dispatchEvent(new Event("focus"));
      },{id,database,marker});
      await status.click();
      await button(inbox,"Review").click();
      await dialog.getByText(new RegExp(marker)).waitFor();
      await button(dialog,"Open draft").click();
      await dialog.waitFor({state:"hidden"});
      const selected=docs.getByRole("tab",{name:/Assistant draft 1/,selected:true});
      await selected.waitFor();
      assert.equal(await selected.getAttribute("aria-controls"),"workspace-pane-"+workspace);
      await page.locator(".connection-pane:not([hidden]) .view-lines").filter({hasText:marker}).waitFor();
      assert(await calls(command).then(entries=>entries.some(call=>call.key===workspace&&owns(call.args))));
      const handoff = await page.evaluate(id=>window.assistantRequests.calls.find(call=>
        call.cmd==="mcp_request_handoff" && call.args.requestId===id),id);
      assert.equal(handoff?.workspace,workspace);
      assert.equal(handoff.args.workspaceId,workspace);
    }
    assert.equal(await docs.getByRole("tab",{name:/Assistant draft 1/}).count(),4);
    await page.evaluate(()=>{
      window.assistantEngineFixture.returnDifferentDatabase=true;
      window.assistantRequests.add("different-sqlserver-db","finance","SELECT 'must_stay_out_of_the_editor';");
      window.dispatchEvent(new Event("focus"));
    });
    await status.click();
    await button(inbox,"Review").click();
    await dialog.getByText(/must_stay_out_of_the_editor/).waitFor();
    await button(dialog,"Open draft").click();
    await page.waitForFunction(()=>window.assistantEngineFixture.calls.some(call=>call.cmd==="sqlserver_close"&&call.args.sessionId==="tds-editor-2"));
    assert.equal(await docs.getByRole("tab",{name:/Assistant draft/}).count(),4);
    assert.equal(await page.locator(".connection-pane:not([hidden]) .view-lines").filter({hasText:"must_stay_out_of_the_editor"}).count(),0);
    for(const cmd of ["editor_start","mysql_editor_run","sqlite_editor_run","sqlserver_execute"]) assert.equal((await calls(cmd)).length,0);
    console.log("Assistant drafts passed · MySQL, MariaDB, SQLite and SQL Server opened new, unsent, exact-session editors with no execution.");
  } finally {await page.close();}
}

export async function verifyAiNativeChoices(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1240,height:820}});
  watch(page);
  await page.addInitScript({content:[multiHost,assistantEngineHost,requestHost].map(fn=>`(${fn.toString()})();`).join("")});
  const button=(parent,name)=>parent.getByRole("button",{name,exact:typeof name==="string"});
  const rail=page.getByRole("navigation",{name:"Workbench areas"});
  const roster=page.getByRole("region", { name: "Assistants", exact: true });
  const wizard=page.getByRole("region",{name:"Share database access"});
  const picker=wizard.getByRole("region",{name:"Database to share"});
  const connection=picker.getByRole("combobox",{name:/^Connection/});
  const database=picker.getByRole("combobox",{name:/^Database/});
  try {
    await page.goto(origin);
    await button(rail,"AI integrations").click();
    await button(roster,/Fixture assistant.*Manage/).click();
    await button(page,"Choose database access").click();
    await connection.selectOption({ label: "Orders dev · PostgreSQL" });
    await database.selectOption("orders");
    const configure=wizard.getByRole("region",{name:"Configure database access",exact:true});
    await configure.getByText("development",{exact:true}).waitFor();
    await configure.getByRole("checkbox",{name:/public\.fixture_table/}).waitFor();
    assert.equal(await configure.getByRole("heading",{name:"Approved execution",exact:true}).count(),0);
    assert.equal(await button(configure,"Review staging change").count(),0);
    for(const [label,db,kind] of [["Mongo fixture · MongoDB","shop","collection"],["Redis fixture · Redis","3","keyspace"]]) {
      await connection.selectOption({label});
      await database.selectOption(db);
      await wizard.getByRole("checkbox",{name:new RegExp("fixture_"+kind)}).check();
      assert.equal(await wizard.getByRole("combobox",{name:"Access preset · Run read-only SQL",exact:true}).count(),0);
      await button(wizard,"Review access").click();
      const review=wizard.getByRole("region",{name:"Review database access"});
      await review.getByText("1 selected objects", { exact: true }).click();
      await review.getByText(db+".fixture_"+kind,{exact:true}).waitFor();
      assert(await button(review,"Grant access").isEnabled());
      assert.equal(await review.getByRole("checkbox").count(), 0);
      await button(review,"Edit access").click();
    }
    const inspect=await page.evaluate(()=>window.assistantEngineFixture.calls.filter(c=>c.cmd==="mcp_access_inspect"));
    assert.equal(inspect.length,3);
    assert.equal(new Set(inspect.map(call=>call.args.workspaceId)).size,3);
    assert.match(inspect[1].args.sessionId,/MongoDB-catalog-shop/);
    assert.match(inspect[2].args.sessionId,/Redis-catalog-3/);
    assert.equal(await page.evaluate(()=>window.assistantEngineFixture.calls.filter(c=>c.cmd==="mcp_access_grant").length),0);
    console.log("Guided nonrelational access passed · MongoDB collection and Redis logical database scope with SQL unavailable.");
  } finally {await page.close();}
}
