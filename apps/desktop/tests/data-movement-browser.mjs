import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

async function chooseDatabase(workspace, side, label, database) {
  await workspace.getByLabel(`${side} connection`, { exact: true }).selectOption({ label });
  await workspace.getByLabel(`${side} database`, { exact: true }).selectOption(database);
}

export function movementHost() {
  const original = window.__TAURI_INTERNALS__.invoke;
  const calls = window.movementCalls = [];
  const reviews = new Map();
  const saved = JSON.parse(sessionStorage.getItem("movement-receipts") ?? "{}");
  const setups = JSON.parse(sessionStorage.getItem("movement-setups") ?? "{}");
  const column = (name, nativeType) => ({ name, nativeType, nullable: false, writable: true, required: true });
  const id = column("id", "bigint");
  const sourceColumns = [column("original_id", "bigint"), column("id", "jsonb")];
  const accountId = column("account_id", "bigint");
  const table = name => ({ schema: "public", name });
  const endpoints = window.host.order.map(key => {
    const target = window.host.spaces.get(key).current.target;
    return { id: { workspaceId: key, sessionId: target.sessionId }, engine: "postgres", name: target.connectionName,
      database: target.database, environment: target.environment, writeBlocker: null };
  });
  endpoints.push({ id: { workspaceId: "file-workspace", sessionId: "file-session" }, engine: "parquet",
    name: "readings.parquet", database: "Parquet", environment: "Local", writeBlocker: "Parquet is a read-only source." });
  endpoints.push({ id: { workspaceId: "mysql-workspace", sessionId: "mysql-session" }, engine: "mysql",
    name: "Warehouse", database: "warehouse", environment: "development", writeBlocker: null });
  for (const [engine, prefix, database] of [["mongodb", "Documents", "store"], ["redis", "Cache", "0"]]) {
    for (const environment of ["Development", "Staging"]) {
      endpoints.push({ id: { workspaceId: `${engine}-${environment}`, sessionId: `${engine}-${environment}-session` },
        engine, name: `${prefix} ${environment}`, database, environment, writeBlocker: null });
    }
  }
  if (sessionStorage.getItem("repair-reconnect")) {
    for (const endpoint of endpoints.filter(endpoint => endpoint.engine === "postgres")) {
      endpoint.id = { ...endpoint.id, sessionId: endpoint.id.sessionId + "-reconnected" };
    }
  }
  const endpoint = id => endpoints.find(candidate => candidate.id.workspaceId === id.workspaceId && candidate.id.sessionId === id.sessionId);
  const store = history => {
    saved[history.receipt.id] = history;
    sessionStorage.setItem("movement-receipts", JSON.stringify(saved));
  };
  window.__TAURI_INTERNALS__.invoke = async (command, args = {}, options) => {
    if (!command.startsWith("data_movement_")) return original(command, args, options);
    calls.push({ command, args: structuredClone(args) });
    switch (command) {
      case "data_movement_endpoints": {
        if (window.noMovementConnections) return [];
        if (!window.changedSetupConnections) return endpoints;
        const dev = endpoints.find(endpoint => endpoint.name === "Orders dev");
        return [
          ...endpoints.map(endpoint => endpoint.name === "Orders prod" ? { ...endpoint, name: "Orders renamed" } : endpoint),
          { ...dev, id: { ...dev.id, workspaceId: "second-development-session" } },
        ];
      }
      case "data_movement_objects": {
        const selected = assertEndpoint(args.endpoint);
        if (window.holdMovementCatalog === selected.name) {
          window.holdMovementCatalog = null;
          await new Promise(resolve => { window.releaseMovementCatalog = resolve; });
        }
        if (selected.engine === "mysql") return { objects: [{ schema: "warehouse", name: "quality_01" }], nextAfter: null };
        if (sessionStorage.getItem("twenty-table-fixture") && selected.engine === "postgres")
          return { objects: Array.from({ length: 20 }, (_, i) => table(`quality_${String(i + 1).padStart(2, "0")}`)), nextAfter: null };
        if (selected.engine === "parquet") return { objects: [{ schema: "main", name: "readings" }], nextAfter: null };
        if (selected.engine === "mongodb" || selected.engine === "redis") {
          return { objects: [{ schema: selected.database, name: selected.engine === "mongodb" ? "orders" : "keys" }], nextAfter: null };
        }
        if (!args.after) return { objects: [table("items")], nextAfter: table("items") };
        const objects = selected.name === "Orders dev" ? [table("invoice_archive"), table("invoices"), table("missing")]
          : window.hideInvoicesDestination ? [] : [table("invoices_2026")];
        if (window.draftIntentFixture && selected.name === "Orders prod") objects.push({ schema: "archive", name: "invoice_copy" });
        return { objects, nextAfter: null };
      }
      case "data_movement_review": {
        if (window.reviewFailure) throw window.reviewFailure;
        if (window.holdReview) await new Promise(resolve => { window.finishReview = resolve; });
        const request = args.request;
        const source = assertEndpoint(request.source);
        const destination = assertEndpoint(request.destination);
        const previous = request.resumeFrom && saved[request.resumeFrom];
        const rebound = !previous || (source.name === previous.source && destination.name === previous.destination);
        const tables = request.tables?.map(table => {
          if (source.engine === "mongodb" || source.engine === "redis") {
            return { table, sourceColumns: [], destinationColumns: [], mappings: [], issues: [], steps: [],
              matchColumns: [source.engine === "mongodb" ? "_id" : "native key"] };
          }
          const copy = table.action === "copy";
          const incompatible = window.incompatibleTransferColumns || table.source.name === "items";
          const alternate = ["invoices", "quality_19"].includes(table.source.name);
          const columns = alternate ? [id, accountId] : [id];
          const mappings = table.mappings ?? columns.map(({name}) => ({ source: name, destination: name }));
          const idMapping = mappings.find(mapping => mapping.destination === "id");
          const issue = copy && incompatible && idMapping?.source !== "original_id" ? "There is no verified lossless conversion between these native types." : null;
          const sourceChoices = incompatible ? sourceColumns : table.source.name === "quality_20" ? [id, column("legacy_id", "bigint")] : columns;
          return { table, sourceColumns: copy ? sourceChoices : [], destinationColumns: copy ? columns : [],
            mappings: copy ? mappings.map(mapping => ({ mapping, sourceType: issue ? "jsonb" : "bigint", destinationType: "bigint", issue })) : [],
            matchColumns: copy ? table.matchColumns ?? ["id"] : [], issues: issue ? [issue] : [],
            matchCandidates: alternate && table.writeMode !== "append" ? [["id"], ["account_id"]] : undefined,
            steps: table.action === "create" ? [{ description: `Create table ${table.destination.schema}.${table.destination.name}`, statement: "CREATE TABLE …" }] : [] };
        });
        const review = { id: crypto.randomUUID(), request, source, destination,
          sourceColumns: [], destinationColumns: [], mappings: [],
          steps: request.mode === "migrate" ? [{ description: "Create table archive.items", statement: 'CREATE TABLE "archive"."items" ("id" BIGINT PRIMARY KEY)' }] : [],
          issues: rebound ? [] : ["Open the original source and destination connections to repair this receipt."], tables,
          setupAvailable: source.engine === "postgres" && destination.engine === "postgres" && !request.resumeFrom };
        reviews.set(review.id, review);
        return review;
      }
      case "data_movement_setups_list": return Object.values(setups).map(item => item.setup);
      case "data_movement_setups_save": {
        const review = structuredClone(reviews.get(args.reviewId));
        if (!review?.setupAvailable) throw "Prepare a fresh relational transfer review.";
        const { name } = args;
        const previous = setups[args.setupId]?.setup;
        if (args.setupId && (!previous || args.setupRevision !== previous.revision)) throw "The saved setup changed. Reload it before updating.";
        const setup = { name, id: previous?.id ?? crypto.randomUUID(), revision: (previous?.revision ?? 0) + 1,
          source: review.source, destination: review.destination, tableCount: review.tables.length };
        review.request.tables = review.tables.map(row => ({
          ...row.table, mappings: row.table.action === "copy" ? row.mappings.map(cell => cell.mapping) : null,
          matchColumns: row.table.action === "copy" && row.table.writeMode !== "append" ? row.matchColumns : null,
        }));
        setups[setup.id] = { setup, review };
        sessionStorage.setItem("movement-setups", JSON.stringify(setups));
        return setup;
      }
      case "data_movement_setups_load": {
        const { setup, review } = structuredClone(setups[args.setupId]);
        const source = assertEndpoint(args.source), destination = assertEndpoint(args.destination);
        if (source.name !== setup.source.name || destination.name !== setup.destination.name)
          throw "The open connection does not match the saved destination identity.";
        const changed = review.tables.find(row => row.table.source.name === "invoices");
        if (changed) {
          changed.matchCandidates = [["id"]];
          changed.issues = ["The saved destination match key account_id is no longer available."];
        }
        review.id = crypto.randomUUID();
        review.source = source;
        review.destination = destination;
        review.request.source = source.id;
        review.request.destination = destination.id;
        review.setupAvailable = false;
        return { setup, review, changedTables: changed ? [changed.table.source] : [] };
      }
      case "data_movement_setups_remove": {
        if (setups[args.setupId]?.setup.revision !== args.setupRevision) throw "The setup changed before removal.";
        delete setups[args.setupId];
        sessionStorage.setItem("movement-setups", JSON.stringify(setups));
        return;
      }
      case "data_movement_start": {
        const review = reviews.get(args.reviewId);
        if (!review || review.issues.length || review.tables?.some(table => table.issues.length)) throw "No approved native review.";
        const previous = review.request.resumeFrom && saved[review.request.resumeFrom];
        if (previous && !previous.receipt.resumable) throw "The verified checkpoint expired or is already in use.";
        const tables = review.tables?.map(({ table }, index) => (previous?.receipt.tables[index].phase === "verified"
          ? previous.receipt.tables[index] : { source: table.source, destination: table.destination,
          phase: table.action === "skip" ? "skipped" : "pending", rowsInserted: "0", rowsUpdated: "0",
          rowsSkipped: "0", rowsVerified: "0", message: "" }));
        const receipt = { id: review.id, phase: "running", rowsCommitted: previous?.receipt.rowsCommitted ?? "0", rowsVerified: previous?.receipt.rowsVerified ?? "0",
          stepsCommitted: 0, stepsVerified: 0, message: "Started approved movement.", tables };
        if (previous) store({ ...previous, receipt: { ...previous.receipt, resumable: false } });
        store({ mode: review.request.mode, source: review.source.name, destination: review.destination.name, receipt, request: review.request });
        return receipt;
      }
      case "data_movement_stop": {
        const history = saved[args.reviewId];
        if (history?.receipt.phase !== "running") throw "No running transfer.";
        // Acknowledging a stop request is separate from observing the stop.
        window.stopRequested = true;
        return structuredClone(history.receipt);
      }
      case "data_movement_status": {
        const history = saved[args.reviewId];
        if (!history) return null;
        if (window.delayNextPoll) {
          window.delayNextPoll = false;
          const snapshot = structuredClone(history.receipt);
          return new Promise(resolve => { window.finishOldPoll = () => resolve(snapshot); });
        }
        if (window.stopRequested && !window.holdCopy) {
          store({ ...history, receipt: { ...history.receipt, phase: "stopped", message: "Stopped as requested." } });
          return saved[args.reviewId].receipt;
        }
        // Each IPC poll returns a new object even when the status hasn't changed.
        if (window.holdCopy && history.receipt.phase === "running") return structuredClone(history.receipt);
        if (history.receipt.phase === "running" && window.transferFailure) {
          const message = window.transferFailure;
          const tables = history.receipt.tables.map((table, index) => index ? table : { ...table, phase: "failed", message });
          store({ ...history, receipt: { ...history.receipt, phase: "failed", message, tables, resumable: false } });
        }
        else if (history.receipt.phase === "running" && !history.request.resumeFrom && sessionStorage.getItem("twenty-table-fixture")) {
          const message = "Destination typing changed before this table wrote any rows.";
          const tables = history.receipt.tables.map((table, index) => {
            if (index === 0) return { ...table, phase: "verified", rowsInserted: "3", rowsVerified: "3", message: "Verified." };
            if (table.source.name === "quality_20") return { ...table, phase: "failed", message };
            return table;
          });
          store({ ...history, receipt: { ...history.receipt, phase: "partial", rowsCommitted: "3", rowsVerified: "3", message, tables, resumable: true } });
        }
        else if (history.receipt.phase === "running") {
          const partial = !history.request?.resumeFrom && !!history.receipt.tables;
          const tables = history.receipt.tables?.map(table => ["skipped", "verified"].includes(table.phase) ? table :
            partial && table.source.name === "missing" ? { ...table, phase: "pending", message: "Waiting at a verified table boundary." }
              : { ...table, phase: "verified", rowsInserted: "1", rowsUpdated: "1", rowsSkipped: "2", rowsVerified: "4" });
          store({ ...history, receipt: { ...history.receipt, phase: partial ? "partial" : "verified", rowsCommitted: "2", rowsVerified: "2",
            tables, resumable: partial, message: partial ? "Completed part of the transfer." : "Fresh destination read matched all values." } });
        }
        return saved[args.reviewId].receipt;
      }
      case "data_movement_verify": {
        const history = saved[args.reviewId];
        if (!history?.receipt.verificationTarget || history.receipt.phase !== "outcome_unknown")
          throw "This receipt has no retained destination check.";
        const destination = assertEndpoint(args.destination);
        if (destination.name !== history.destination) throw "The connection does not match the bound destination.";
        store({ ...history, receipt: { ...history.receipt, destinationObservation: {
          matched: 2, different: 1, missing: 3, observedAt: "2026-12-10T12:30:00Z",
        } } });
        return saved[args.reviewId].receipt;
      }
      case "data_movement_history": return Object.values(saved).filter(history => history.mode === args.mode);
      default: throw "Unexpected movement command " + command;
    }
  };

  function assertEndpoint(id) {
    const found = endpoint(id);
    if (!found) throw "Incorrect native endpoint owner.";
    return found;
  }
}

function mappingButton(copy, table) {
  const action = label => copy.getByRole("button", { name: `${table} ${label} mapping`, exact: true });
  return action("Edit").or(action("Hide"));
}

// The panel measures itself after a resize, so give the layout a moment to settle.
const fitsWidth = panel => panel.evaluate(node => new Promise((resolve, reject) => {
  const started = performance.now();
  const check = () => {
    if (node.scrollWidth <= node.clientWidth + 1) resolve();
    else if (performance.now() - started > 3_000) reject(new Error(`The panel is ${node.scrollWidth}px wide in ${node.clientWidth}px`));
    else requestAnimationFrame(check);
  };
  check();
}));

async function checkSavedSetup(page, copy, button) {
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await copy.getByLabel("Saved setup").selectOption({ label: "Refresh orders_staging · 4 tables" });
  const source = copy.getByLabel(/Setup source connection/);
  const destination = copy.getByLabel(/Setup destination connection/);
  const load = button("Load setup", copy);
  assert.match(await source.locator("option:checked").innerText(), /Orders dev/);
  assert.match(await destination.locator("option:checked").innerText(), /Orders prod/);
  assert.equal(await load.isEnabled(), true);
  await page.evaluate(() => { window.changedSetupConnections = true; });
  await button("Refresh connections", copy).click();
  await destination.locator("option", { hasText: "Orders renamed" }).waitFor({ state: "attached" });
  assert.equal(await source.inputValue(), "");
  assert.equal(await destination.inputValue(), "");
  assert.equal(await load.isDisabled(), true);
  await source.selectOption({ index: 3 });
  await page.evaluate(() => { window.changedSetupConnections = false; });
  await button("Refresh connections", copy).click();
  await destination.locator("option", { hasText: "Orders prod" }).waitFor({ state: "attached" });
  assert.equal(await source.inputValue(), "");
  await source.selectOption({ label: "Orders dev · orders · development" });
  await destination.selectOption({ label: "Orders dev · orders · development" });
  await load.click();
  await copy.getByText(/does not match the saved destination identity/).waitFor();
  assert.equal(await button("Approve transfer…", copy).count(), 0);
  await destination.selectOption({ label: "Orders prod · orders · production" });
  await load.click();
  await copy.getByText("1 of 4 tables changed since saving").waitFor();
  await load.click();
  const replace = page.getByRole("dialog", { name: "Load saved setup?" });
  await button("Keep current work", replace).click();
  assert.equal(await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_setups_load").length), 2);
  const transferDestination = copy.getByLabel("Destination connection", { exact: true });
  await transferDestination.selectOption("");
  assert.equal(await button("Approve transfer…", copy).count(), 0);
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  await copy.getByText("1 of 4 tables changed since saving").waitFor();
  const viewport = page.viewportSize();
  await page.setViewportSize({ width: 390, height: 740 });
  await fitsWidth(copy);
  await page.setViewportSize(viewport);
  const pair = name => mappingButton(copy, `public.${name}`);
  assert.equal(await pair("items").count(), 0);
  await button("Show all tables", copy).click();
  await pair("items").waitFor();
  await button("Show changed tables", copy).click();
  await pair("invoices").click();
  const key = copy.getByLabel("Destination match key");
  assert.equal(await key.locator("option:checked").innerText(), "account_id (no longer available)");
  await key.selectOption({ label: "id" });
  assert.equal(await button("Approve transfer…", copy).count(), 0);
  await button("Review transfer", copy).click();
  await button("Approve transfer…", copy).waitFor();
  const { request, saved, starts } = await page.evaluate(() => ({
    request: window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request,
    saved: Object.values(JSON.parse(sessionStorage.getItem("movement-setups")))[0].review.request,
    starts: window.movementCalls.filter(call => call.command === "data_movement_start").length,
  }));
  const invoices = saved.tables.find(row => row.source.name === "invoices");
  invoices.matchColumns = ["id"];
  assert.deepEqual(request.tables, saved.tables);
  assert.equal(starts, 0);
  await button("Update saved setup…", copy).click();
  await button("Save changes", copy).click();
  await copy.getByText("Saved “Refresh orders_staging”.").waitFor();
  assert.equal(await page.evaluate(() => Object.values(JSON.parse(sessionStorage.getItem("movement-setups")))[0].setup.revision), 2);
  await button("Remove setup…", copy).click();
  await button("Keep setup", copy).click();
  await button("Remove setup…", copy).click();
  await button("Remove saved setup", copy).click();
  await copy.getByText("Transfer setup removed.").waitFor();
  await button("Approve transfer…", copy).click();
  await page.getByRole("dialog").getByText("Match key · id", { exact: true }).first().waitFor();
  await page.keyboard.press("Escape");
  assert.equal(await page.evaluate(() => window.movementCalls.some(call => call.command === "data_movement_start")), false);
}

async function checkDraftIntent(page, copy, button, count) {
  await page.evaluate(() => { window.noMovementConnections = true; window.draftIntentFixture = true; });
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  const source = copy.getByLabel("Source connection", { exact: true });
  const destination = copy.getByLabel("Destination connection", { exact: true });
  const chooseSource = (label = "Orders dev · PostgreSQL", database = "orders") => chooseDatabase(copy, "Source", label, database);
  const chooseDestination = (label = "Orders prod · PostgreSQL", database = "orders") => chooseDatabase(copy, "Destination", label, database);
  const pair = name => mappingButton(copy, `public.${name}`);
  const pairText = name => pair(name).locator("..").innerText();
  const review = name => button(name, copy);
  const approve = button("Approve transfer…", copy);
  const defaultMode = copy.getByLabel("Default write mode");
  const action = copy.getByLabel("Destination action");
  const existing = copy.getByLabel("Existing destination table");
  const schema = copy.getByLabel("Destination schema");
  const transferRequest = () => page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request);
  const checkbox = name => copy.getByRole("checkbox", { name: `public.${name}`, exact: true });
  // Open sessions still list their connections while the native endpoint read is empty.
  await page.waitForFunction(() => window.movementCalls.some(call => call.command === "data_movement_endpoints"));
  await source.locator("option", { hasText: "Orders dev · PostgreSQL" }).waitFor({ state: "attached" });
  assert.equal(await copy.getByRole("heading", { name: "No open connections" }).count(), 0);
  await page.evaluate(() => { window.noMovementConnections = false; });
  await button("Refresh connections", copy).click();
  await chooseSource();
  await chooseDestination();
  await copy.getByText("Production · Writes go to production", { exact: true }).waitFor();
  await checkbox("items").check();
  await checkbox("invoices").check();
  await defaultMode.selectOption("upsert");
  await pair("items").click();
  await action.selectOption("skip");
  await pair("invoices").click();
  await action.selectOption("copy");
  await existing.selectOption({ label: "public.invoices_2026" });
  await copy.getByLabel("Write mode for this table").selectOption("insert_missing");
  await review("Review transfer").click();
  await copy.getByLabel("Destination match key").selectOption({ label: "account_id" });
  await review("Update review").click();
  assert.equal(await copy.getByLabel("Source for account_id", { exact: true }).inputValue(), "account_id");
  const original = await transferRequest();
  assert.deepEqual(original.tables.map(table => [table.source.name, table.action, table.writeMode]), [
    ["items", "skip", "upsert"], ["invoices", "copy", "insert_missing"],
  ]);
  await destination.selectOption("");
  assert.equal(await approve.isDisabled(), true);
  await chooseDestination();
  await copy.getByText("Destination restored. Review the plan again before approving.", { exact: true }).waitFor();
  assert.equal(await defaultMode.inputValue(), "upsert");
  assert.match(await pairText("items"), /Skipped/);
  assert.match(await pairText("items"), /Excluded from transfer/);
  assert.doesNotMatch(await pairText("items"), /Ready to review/);
  assert.match(await pairText("invoices"), /Insert missing/);
  assert.equal(await approve.isDisabled(), true);
  await review("Update review").click();
  assert.deepEqual(await transferRequest(), original);
  await defaultMode.selectOption("insert_missing");
  await source.selectOption("");
  await chooseSource();
  await copy.getByText("Source restored. Review the plan again before approving.", { exact: true }).waitFor();
  await button("Remove public.items", copy).click();
  await checkbox("items").check();
  await button("Clear selection", copy).click();
  await checkbox("invoices").check();
  await checkbox("items").check();
  assert.match(await pairText("items"), /Skipped/);
  assert.equal(await defaultMode.inputValue(), "insert_missing");
  await review("Update review").click();
  assert.deepEqual((await transferRequest()).tables[0], original.tables[1]);
  await schema.fill("");
  assert.equal(await review("Review transfer").isDisabled(), true);
  await schema.fill("public");
  assert.equal(await approve.count(), 0);
  assert.match(await pairText("invoices"), /public\.invoices_2026/);
  await review("Review transfer").click();
  assert.deepEqual((await transferRequest()).tables[0], original.tables[1]);
  await page.evaluate(() => { window.hideInvoicesDestination = true; });
  await button("Refresh connections", copy).click();
  await copy.getByText(/selected destination table is no longer available/).filter({ visible: true }).waitFor();
  assert.equal(await review("Update review").isDisabled(), true);
  assert.equal(await approve.isDisabled(), true);
  await schema.fill("archive");
  await copy.getByText(/Destination schema changed\. Exclusions and write modes were kept/).waitFor();
  assert.match(await pairText("items"), /Skipped/);
  assert.match(await pairText("invoices"), /Choose a table in the new destination/);
  assert.equal(await review("Review transfer").isDisabled(), true);
  await pair("invoices").click();
  assert.equal(await copy.getByLabel("Destination match key").count(), 0);
  await existing.selectOption({ label: "archive.invoice_copy" });
  await checkbox("missing").check();
  await pair("missing").click();
  await action.selectOption("create");
  await copy.getByLabel("New table name").fill("invoice_copy");
  await copy.getByText(/That table already exists/).filter({ visible: true }).waitFor();
  assert.equal(await review("Review transfer").isDisabled(), true);
  await copy.getByLabel("New table name").fill("new_missing");
  await review("Review transfer").click();
  const archive = await transferRequest();
  assert.deepEqual(archive.tables.map(table => [table.source.name, table.action, table.destination?.schema, table.writeMode, table.matchColumns]), [
    ["invoices", "copy", "archive", "insert_missing", null], ["items", "skip", undefined, "insert_missing", null],
    ["missing", "create", "archive", "append", null],
  ]);

  await destination.selectOption("");
  await page.evaluate(() => { window.holdMovementCatalog = "Orders prod"; });
  await chooseDestination();
  await page.waitForFunction(() => typeof window.releaseMovementCatalog === "function");
  await chooseDestination("Warehouse · MySQL", "warehouse");
  await page.evaluate(() => window.releaseMovementCatalog());
  await pair("invoices").click();
  await existing.locator("option", { hasText: "warehouse.quality_01" }).waitFor({ state: "attached" });
  assert.equal(await existing.locator("option", { hasText: "archive.invoice_copy" }).count(), 0);
  assert.equal(await existing.inputValue(), "");
  assert.match(await pairText("items"), /Skipped/);
  assert.equal(await defaultMode.inputValue(), "insert_missing");
  assert.equal(await review("Review transfer").isDisabled(), true);
  const initialSource = await source.inputValue();
  await chooseSource("Warehouse · MySQL", "warehouse");
  const change = page.getByRole("dialog", { name: "Change source connection?" });
  await checkInView(button("Keep current work", change), true);
  await page.keyboard.press("Escape");
  assert.equal(await source.inputValue(), initialSource);
  assert.equal(await defaultMode.inputValue(), "insert_missing");
  assert.match(await pairText("items"), /Skipped/);
  await chooseSource("Warehouse · MySQL", "warehouse");
  await button("Change source", change).click();
  await copy.getByText("0 selected", { exact: true }).waitFor();
  assert.equal(await pair("items").count(), 0);
  await copy.getByRole("checkbox", { name: "warehouse.quality_01", exact: true }).check();
  assert.equal(await defaultMode.inputValue(), "append", "a new source starts with the safest write mode");
  assert.equal(await count("data_movement_start"), 0);
  await page.reload();
}

// Locator.click() normally scrolls the control into view, which can hide a
// broken handoff between the table list and the result of the review.
async function checkInView(locator, focused = false) {
  await locator.waitFor();
  assert.ok(await locator.evaluate((node, focus) => {
    const box = node.getBoundingClientRect();
    const hit = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    return box.top >= 0 && box.bottom <= innerHeight && box.left >= 0 && box.right <= innerWidth
      && node.contains(hit) && (!focus || document.activeElement === node);
  }, focused), `Expected ${locator} in view${focused ? " with focus" : ""}`);
}

async function checkSummary(copy, name) {
  // WebKitGTK screen readers can ignore a focused heading. Keep it for
  // navigation and check the named summary that receives keyboard focus.
  const region = copy.getByRole("region", { name, exact: true });
  const title = region.getByRole("heading", { name, exact: true });
  await checkInView(title);
  assert.ok(await region.evaluate(node => node === document.activeElement), `Expected focus on ${name}`);
  return region;
}

async function checkProgress(copy) {
  const progress = copy.getByRole("status", { name: "Running", exact: true });
  await checkInView(progress, true);
  await checkInView(copy.getByRole("heading", { name: "Running", exact: true }));
}

async function checkTwentyTableSetup(page, copy, button) {
  await page.evaluate(() => sessionStorage.setItem("twenty-table-fixture", "1"));
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  const viewport = page.viewportSize();
  const review = button("Review transfer", copy);
  const mode = copy.getByLabel("Default write mode");
  const match = button("Select matching", copy);
  await match.press("Enter");
  await copy.getByText("20 selected", { exact: true }).waitFor();
  await checkInView(match, true);
  assert.ok(await match.isDisabled());
  await page.keyboard.press("Tab");
  await checkInView(button("Go to write mode", copy), true);
  await page.keyboard.press("Enter");
  await checkInView(mode, true);
  await mode.selectOption("insert_missing");

  for (const size of [{ width: 760, height: 500 }, viewport]) {
    await page.setViewportSize(size);
    await copy.locator(".xf-scroll").evaluate(node => { node.scrollTop = 0; });
    await checkInView(review);
    await copy.locator(".xf-scroll").evaluate(node => { node.scrollTop = node.scrollHeight / 2; });
    await checkInView(review);
    await mode.press("Tab");
    await checkInView(button("Go to review", copy), true);
    await page.keyboard.press("Space");
    await checkInView(review, true);
    assert.equal(await button("Approve transfer…", copy).count(), 0);
  }

  // Find one unresolved destination at the very end of a long list.
  const last = mappingButton(copy, "public.quality_20");
  await last.click();
  const destination = copy.getByLabel("Existing destination table");
  const originalDestination = await destination.inputValue();
  await destination.selectOption("");
  await last.click();
  assert.ok(await review.isDisabled());
  assert.equal(await button("Go to review", copy).count(), 0);
  await button("Find first incomplete mapping", copy).click();
  await checkInView(last, true);
  await page.keyboard.press("Enter");
  await destination.selectOption(originalDestination);
  assert.ok(await review.isEnabled());
  assert.equal(await button("Find first incomplete mapping", copy).count(), 0);
  await last.click();
  for (const name of ["quality_19", "quality_20"]) {
    await mappingButton(copy, `public.${name}`).click();
    await copy.getByLabel("Write mode for this table").selectOption("upsert");
  }
  await review.click();
  const ready = copy.getByRole("heading", { name: "Review ready" });
  const plan = await checkSummary(copy, "Review ready");
  const summary = await plan.evaluate(node => document.getElementById(node.getAttribute("aria-describedby"))?.innerText);
  assert.match(summary, /Orders prod[\s\S]+Production[\s\S]+18 Insert missing · 2 Upsert/);
  await copy.getByText(/20 tables in the reviewed plan · 18 Insert missing · 2 Upsert/).waitFor();
  await checkInView(button("Approve transfer…", copy));
  await mode.press("Tab");
  await checkInView(button("Go to review summary", copy), true);
  await page.keyboard.press("Enter");
  await checkSummary(copy, "Review ready");
  await page.keyboard.press("Tab");
  await checkInView(button("Approve transfer…", copy), true);
  assert.equal(await page.getByRole("dialog").count(), 0);
  const closeTab = button("Close transfer data");
  const closeReview = page.getByRole("dialog", { name: "Close transfer tab?" });
  await page.evaluate(() => { window.holdReview = true; });
  await button("Update review", copy).click();
  await page.waitForFunction(() => typeof window.finishReview === "function");
  await closeTab.focus();
  await page.evaluate(() => { window.holdReview = false; window.finishReview(); });
  await ready.waitFor();
  assert.equal(await closeTab.evaluate(node => document.activeElement === node), true, "A late review stole focus");
  await closeTab.click();
  await checkInView(button("Keep tab open", closeReview), true);
  await page.keyboard.press("Escape");
  assert.equal(await closeTab.evaluate(node => document.activeElement === node), true);
  assert.equal(await button("Approve transfer…", copy).isEnabled(), true);
  await mappingButton(copy, "public.quality_19").click();
  await copy.getByLabel("Destination match key").selectOption({ label: "account_id" });
  assert.equal(await ready.count(), 0);
  await page.setViewportSize({ width: 760, height: 500 });
  await button("Update review", copy).click();
  await checkSummary(copy, "Review ready");
  await checkInView(button("Approve transfer…", copy));
  await page.setViewportSize(viewport);
  await button("Save transfer setup…", copy).click();
  await copy.getByLabel("Setup name").fill("Refresh orders_staging");
  await button("Save setup", copy).click();
  await copy.getByText("Saved “Refresh orders_staging”.").waitFor();
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await copy.getByLabel("Saved setup").selectOption({ label: "Refresh orders_staging · 20 tables" });
  await button("Load setup", copy).click();
  await copy.getByText("20 selected", { exact: true }).waitFor();
  assert.equal(await button("Approve transfer…", copy).count(), 0);
  await button("Review transfer", copy).click();
  await button("Approve transfer…", copy).click();
  assert.match(await page.getByRole("dialog").innerText(), /20 tables in the reviewed plan · 18 Insert missing · 2 Upsert/);
  assert.equal(await page.evaluate(() => window.movementCalls.some(call => call.command === "data_movement_start")), false);
  await page.evaluate(() => { window.holdCopy = true; });
  await button("Start copy", page.getByRole("dialog")).click();
  await checkProgress(copy);
  await checkInView(button("Stop after this write", copy));
  await page.waitForFunction(() => window.movementCalls.filter(call => call.command === "data_movement_status").length >= 2);
  await closeTab.click();
  await closeReview.getByText(/without stopping the write/).waitFor();
  await button("Keep tab open", closeReview).click();
  assert.equal(await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_stop").length), 0);
  await button("Stop after this write", copy).focus();
  await page.evaluate(() => { window.holdCopy = false; });
  const repairName = "Repair mapping for public.quality_20";
  const tableReceipts = copy.getByRole("table", { name: "Table receipts" });
  await button(repairName, tableReceipts).waitFor();
  const summaryAfterCopy = await checkSummary(copy, "Partial");
  const description = await summaryAfterCopy.evaluate(node => document.getElementById(node.getAttribute("aria-describedby"))?.innerText);
  assert.match(description, /Orders dev[\s\S]+Orders prod[\s\S]+Destination typing changed/);
  await page.setViewportSize({ width: 760, height: 500 });
  await tableReceipts.getByRole("columnheader", { name: "Rows", exact: true }).waitFor();
  assert.equal(await tableReceipts.getByRole("columnheader").count(), 3);
  await button("Show issue in public.quality_20", copy).click();
  await checkInView(tableReceipts.getByRole("row").filter({ has: button(repairName) }), true);
  await checkInView(button(repairName, tableReceipts));
  await checkInView(tableReceipts.getByRole("columnheader", { name: "Outcome" }));
  assert.ok(await copy.locator(".xf-scroll").evaluate(node => node.scrollWidth <= node.clientWidth + 1));
  await page.setViewportSize({ width: 1280, height: 800 });
  await tableReceipts.getByRole("columnheader", { name: "Inserted" }).waitFor();
  assert.equal(await tableReceipts.getByRole("columnheader").count(), 6);
  await page.setViewportSize(viewport);
  assert.match(await copy.locator(".movement-receipt-route").innerText(), /Orders dev[\s\S]+Orders prod/);
  assert.equal(await tableReceipts.getByRole("button", { name: /^Repair mapping/ }).count(), 1);
  const original = await page.evaluate(() => Object.values(JSON.parse(sessionStorage.getItem("movement-receipts")))
    .find(item => item.receipt.tables?.length === 20 && item.receipt.phase === "partial"));
  assert.deepEqual(original.request.tables[18].matchColumns, ["account_id"]);

  const repairButton = await button(repairName, tableReceipts).elementHandle();
  await repairButton.click();
  const repair = copy.getByRole("region", { name: "Repair table mapping" });
  const repairHeading = repair.getByRole("heading", { name: repairName, exact: true });
  assert.equal(await repairHeading.evaluate(node => node === document.activeElement), true);
  await repair.getByLabel("Source for id").selectOption("legacy_id");
  await copy.getByRole("region", { name: "Recent operation receipts" }).getByRole("button", { name: /Orders dev → Orders prod.*Partial/ }).last().click();
  await button("Keep current work", page.getByRole("dialog", { name: "Open an earlier receipt?" })).click();
  assert.equal(await repair.getByLabel("Source for id").inputValue(), "legacy_id");
  await button("Review repaired transfer", repair).click();
  const dialog = page.getByRole("dialog");
  await button("Approve repaired transfer…", copy).click();
  assert.match(await dialog.innerText(), /Previously verified · no writes planned/);
  assert.match(await dialog.innerText(), /Match key · account_id/);
  const revised = await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request);
  assert.equal(revised.resumeFrom, original.receipt.id);
  assert.deepEqual(revised.tables.slice(0, 19), original.request.tables.slice(0, 19));
  assert.deepEqual(revised.tables[19].mappings, [{ source: "legacy_id", destination: "id" }]);
  await page.keyboard.press("Escape");
  await button("Cancel repair", repair).click();
  await page.waitForFunction(node => node === document.activeElement, repairButton, { timeout: 2000 });
  assert.equal(await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_start").length), 1);

  // A repaired pair that created its table keeps the create choice and an editable new name.
  await page.evaluate(() => {
    const saved = JSON.parse(sessionStorage.getItem("movement-receipts"));
    const item = Object.values(saved).find(item => item.receipt.tables?.length === 20 && item.receipt.phase === "partial");
    item.request.tables[19] = { ...item.request.tables[19], action: "create", mappings: null, matchColumns: null };
    sessionStorage.setItem("movement-receipts", JSON.stringify(saved));
  });
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await copy.getByRole("region", { name: "Recent operation receipts" }).getByRole("button", { name: /Orders dev → Orders prod.*Partial/ }).last().click();
  await button(repairName, tableReceipts).click();
  await repair.getByLabel("Resume source connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
  await repair.getByLabel("Resume destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
  assert.equal(await repair.getByLabel("Destination action").inputValue(), "create");
  assert.equal(await repair.locator('option[value="create"]').getAttribute("disabled"), null);
  assert.equal(await button("Review repaired transfer", repair).isDisabled(), true);
  await repair.getByLabel("New table name").fill("quality_20_fixed");
  assert.equal(await button("Review repaired transfer", repair).isEnabled(), true);
  await button("Cancel repair", repair).click();

  await page.evaluate(() => sessionStorage.setItem("repair-reconnect", "1"));
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await copy.getByRole("region", { name: "Recent operation receipts" }).getByRole("button", { name: /Orders dev → Orders prod.*Partial/ }).last().click();
  await button(repairName, tableReceipts).click();
  await repair.getByLabel("Resume source connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
  await repair.getByLabel("Resume destination connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
  await repair.getByLabel("Destination action").selectOption({ label: "Skip this table" });
  await button("Review repaired transfer", repair).click();
  await copy.getByText("Open the original source and destination connections to repair this receipt.", { exact: true }).waitFor();
  assert.equal(await button("Approve repaired transfer…", copy).isDisabled(), true);
  await repair.getByLabel("Resume destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
  await button("Review repaired transfer", repair).click();
  await button("Approve repaired transfer…", copy).click();
  await dialog.getByText("Skip public.quality_20 in this transfer.").waitFor();
  const continued = await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request);
  assert.equal(continued.resumeFrom, original.receipt.id);
  assert.notEqual(continued.source.sessionId, original.request.source.sessionId);
  assert.notEqual(continued.destination.sessionId, original.request.destination.sessionId);
  assert.deepEqual(continued.tables.slice(0, 19), original.request.tables.slice(0, 19));
  assert.equal(continued.tables[19].action, "skip");
  assert.equal(await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_start").length), 0);
  await button("Continue transfer", dialog).click();
  await copy.getByRole("heading", { name: "Verified", exact: true }).waitFor();
  const result = await page.evaluate(() => Object.values(JSON.parse(sessionStorage.getItem("movement-receipts")))
    .find(item => item.request?.resumeFrom && item.request.tables?.length === 20));
  assert.deepEqual(result.receipt.tables[0], original.receipt.tables[0]);
  assert.equal(result.receipt.tables[19].phase, "skipped");
  assert.equal(await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_start").length), 1);
  await page.evaluate(() => sessionStorage.removeItem("repair-reconnect"));
}

async function checkLongReview(page, copy, button, count) {
  await page.evaluate(() => sessionStorage.setItem("twenty-table-fixture", "1"));
  await page.reload();
  await page.setViewportSize({ width: 760, height: 500 });
  await page.evaluate(() => { window.incompatibleTransferColumns = true; });
  await button("Transfer data…", page.getByRole("complementary", { name: "Explorer" })).click();
  await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  await button("Select matching", copy).press("Enter");
  await button("Review transfer", copy).press("Enter");
  const region = await checkSummary(copy, "Review needs attention");
  assert.equal(await region.getByRole("listitem").count(), 20);
  assert.ok(await region.evaluate(node => node.clientHeight > node.closest(".xf-scroll").clientHeight));
  await copy.getByLabel("Default write mode").press("Tab");
  await checkInView(button("Go to review summary", copy), true);
  await page.keyboard.press("Enter");
  await checkSummary(copy, "Review needs attention");
  assert.ok(await button("Approve transfer…", copy).isDisabled());
  assert.equal(await count("data_movement_review"), 1);
  assert.equal(await count("data_movement_start"), 0);
}

async function checkStopDuringPoll(page, copy, button, count) {
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  await button("Select matching", copy).click();
  await button("Review transfer", copy).click();
  await button("Approve transfer…", copy).click();
  await page.evaluate(() => { window.delayNextPoll = true; window.holdCopy = true; });
  await button("Start copy", page.getByRole("dialog")).click();
  const stop = button("Stop after this write", copy);
  await stop.focus();
  const position = await stop.boundingBox();
  await page.waitForFunction(() => typeof window.finishOldPoll === "function");
  await checkInView(stop, true);
  assert.deepEqual(await stop.boundingBox(), position, "A status check moved Stop");
  assert.equal(await stop.isEnabled(), true);
  await page.keyboard.press("Enter");
  await button("Stop requested", copy).waitFor();
  await checkProgress(copy);
  await page.evaluate(() => { window.holdCopy = false; });
  const stopped = copy.getByRole("heading", { name: "Stopped", exact: true });
  await stopped.waitFor();
  await page.evaluate(() => window.finishOldPoll());
  await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  await checkSummary(copy, "Stopped");
  const history = copy.getByRole("region", { name: "Recent operation receipts" });
  await history.getByRole("button", { name: /Orders dev.*Orders prod.*Stopped/ }).waitFor();
  await page.keyboard.press("Tab");
  const tab = await history.getByRole("button").first().evaluate(first => ({
    reachedHistory: document.activeElement === first, actual: document.activeElement?.innerText?.slice(0, 90),
  }));
  assert.ok(tab.reachedHistory, `Tab should reach the first recent receipt, reached ${tab.actual}`);
  assert.equal(await count("data_movement_start"), 1);
  assert.equal(await count("data_movement_stop"), 1);
}

async function checkTransferWarnings(page, copy, button) {
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await chooseDatabase(copy, "Source", "Warehouse · MySQL", "warehouse");
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  await copy.getByRole("checkbox", { name: "warehouse.quality_01", exact: true }).check();
  await button("Review transfer", copy).click();
  const reviewFailure = `Source table metadata exceeds the review limit for ${["database", "schema", "table", "constraint"].map(name => name.padEnd(128, "_")).join(".")}. Review a narrower source table.`;
  await page.evaluate(message => { window.reviewFailure = message; }, reviewFailure);
  await button("Update review", copy).click();
  await copy.getByRole("alert").getByText(reviewFailure, { exact: true }).waitFor();
  await checkInView(copy.getByRole("alert").filter({ hasText: reviewFailure }), true);
  assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
  await page.evaluate(() => { window.reviewFailure = null; });
  await button("Update review", copy).click();
  await button("Approve transfer…", copy).click();
  const message = 'A source value in column "payload" of "warehouse"."quality_01" exceeds the 16 KiB per-value transfer limit. Prepare a source table with smaller values in this column before reviewing a new transfer.';
  await page.evaluate(value => { window.transferFailure = value; window.holdCopy = true; }, message);
  await button("Start copy", page.getByRole("dialog")).click();
  await button("Stop after this write", copy).focus();
  const elsewhere = button("Close transfer data");
  await elsewhere.focus();
  await page.evaluate(() => { window.holdCopy = false; });
  await copy.getByRole("heading", { name: "Failed", exact: true }).waitFor();
  assert.ok(await elsewhere.evaluate(button => button === document.activeElement), "Finishing a transfer stole focus");
  await copy.getByRole("table", { name: "Table receipts" }).getByText(message, { exact: true }).waitFor();
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await copy.getByRole("button", { name: /Warehouse → Orders prod.*Failed/ }).click();
  await copy.getByRole("heading", { name: "Failed", exact: true }).waitFor();
  await copy.locator("p").filter({ hasText: message }).waitFor();
  await copy.getByRole("table", { name: "Table receipts" }).getByText(message, { exact: true }).waitFor();
  assert.equal(await page.evaluate(() => window.movementCalls.some(call => call.command === "data_movement_start")), false);
}

export async function verifyDataMovement(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript({ content: `window.hostCloseFixture = true;(${multiHost.toString()})();(${movementHost.toString()})();` });
  const button = (name, within = page) => within.getByRole("button", { name, exact: true });
  const copy = page.getByRole("region", { name: "Transfer data", exact: true });
  const count = command => page.evaluate(command => window.movementCalls.filter(call => call.command === command).length, command);
  const openCopy = () => page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  try {
    await page.goto(origin);
    await checkDraftIntent(page, copy, button, count);
    await openCopy();
    await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
    const search = copy.getByLabel("Search source tables");
    assert.ok(await search.evaluate(input => {
      const field = input.getBoundingClientRect();
      const label = input.parentElement.getBoundingClientRect();
      return field.top > label.top && Math.abs(field.width - label.width) < 1;
    }), "Place the search field below its label at the full available width");
    const checkbox = name => copy.getByRole("checkbox", { name, exact: true });
    const pair = name => mappingButton(copy, name);
    await search.fill("invoice");
    await checkbox("public.invoices").waitFor();
    await button("Select matching", copy).click();
    await search.fill("items");
    await checkbox("public.items").check();
    await search.fill("missing");
    await checkbox("public.missing").check();
    await search.fill("");
    assert.equal(await checkbox("public.invoice_archive").isChecked(), true);
    assert.equal(await checkbox("public.invoices").isChecked(), true);
    assert.equal(await copy.getByText("4 selected", { exact: true }).count(), 1);
    const parquet = copy.getByLabel("Destination connection").locator("option").filter({ hasText: "Parquet is a read-only source." });
    assert.equal(await parquet.evaluate(option => option.disabled), true);
    await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
    await copy.getByLabel("Default write mode").selectOption("upsert");
    await pair("public.invoices").click();
    await copy.getByLabel("Destination action").selectOption("copy");
    await copy.getByLabel("Existing destination table").selectOption({ label: "public.invoices_2026" });
    await copy.getByLabel("Write mode for this table").selectOption("insert_missing");
    await pair("public.invoice_archive").click();
    await copy.getByLabel("Destination action").selectOption("skip");
    await pair("public.missing").click();
    await copy.getByLabel("Destination action").selectOption("create");
    await copy.getByLabel("New table name").fill("new_missing");
    await button("Review transfer", copy).click();
    await checkSummary(copy, "Review needs attention");
    assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
    await copy.getByText("Create table public.new_missing", { exact: true }).click();
    await copy.getByText("CREATE TABLE …", { exact: true }).waitFor();
    await pair("public.items").click();
    await copy.getByLabel("Source for id").selectOption("original_id");
    await button("Update review", copy).click();
    await copy.getByLabel("Default write mode").selectOption("update_only");
    assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
    await button("Update review", copy).click();
    await pair("public.invoices").click();
    await copy.getByLabel("Destination match key").selectOption({ label: "account_id" });
    assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
    await button("Update review", copy).click();
    const description = await pair("public.invoices").evaluate(button => document.getElementById(button.getAttribute("aria-describedby")).textContent);
    assert.match(description, /Destination public\.invoices_2026\. Write mode Insert missing\.\s+Match key account_id\./);
    const reviews = await count("data_movement_review");
    await openCopy();
    assert.equal(await pair("public.invoices").evaluate(button => document.getElementById(button.getAttribute("aria-describedby")).textContent), description);
    assert.equal(await button("Approve transfer…", copy).isEnabled(), true);
    assert.equal(await count("data_movement_review"), reviews);
    await button("Save transfer setup…", copy).click();
    assert.equal(await copy.getByLabel("Setup name").evaluate(node => node === document.activeElement), true);
    await copy.getByLabel("Setup name").fill("Refresh orders_staging");
    await button("Save setup", copy).click();
    await copy.getByText("Saved “Refresh orders_staging”.").waitFor();
    assert.equal(await button("Update saved setup…", copy).evaluate(node => node === document.activeElement), true);
    assert.equal(await count("data_movement_start"), 0);
    await page.setViewportSize({ width: 795, height: 600 });
    await page.emulateMedia({ colorScheme: "dark" });
    await page.waitForFunction(() => document.documentElement.dataset.appearance === "dark");
    await fitsWidth(copy);
    await button("Approve transfer…", copy).click();
    const dialog = page.getByRole("dialog");
    assert.equal(await button("Back to review", dialog).evaluate(node => node === document.activeElement), true);
    assert.match(await dialog.innerText(), /Orders prod/);
    assert.match(await dialog.innerText(), /public\.invoices → public\.invoices_2026/);
    assert.match(await dialog.innerText(), /Create table · Append/);
    await page.keyboard.press("Escape");
    assert.equal(await button("Approve transfer…", copy).evaluate(node => node === document.activeElement), true);
    assert.equal(await count("data_movement_start"), 0);
    await button("Approve transfer…", copy).click();
    await button("Start copy", dialog).click();
    await copy.getByRole("heading", { name: "Partial", exact: true }).waitFor();
    await copy.getByRole("table", { name: "Table receipts" }).getByText("Waiting at a verified table boundary.").waitFor();
    await openCopy();
    await copy.getByRole("table", { name: "Table receipts" }).getByText("Waiting at a verified table boundary.").waitFor();
    assert.equal(await count("data_movement_start"), 1);
    const attempt = await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request);
    assert.deepEqual(attempt.tables.map(table => [table.source.name, table.action, table.destination?.name, table.writeMode]), [
      ["invoice_archive", "skip", undefined, "update_only"], ["invoices", "copy", "invoices_2026", "insert_missing"],
      ["items", "copy", "items", "update_only"], ["missing", "create", "new_missing", "append"],
    ]);
    assert.deepEqual(attempt.tables.find(table => table.source.name === "items").mappings, [{ source: "original_id", destination: "id" }]);
    assert.deepEqual(attempt.tables.find(table => table.source.name === "invoices").matchColumns, ["account_id"]);
    assert.notEqual(attempt.source.workspaceId, attempt.destination.workspaceId);
    await page.setViewportSize({ width: 795, height: 600 });
    await fitsWidth(copy);

    await checkSavedSetup(page, copy, button);
    await page.reload();
    await openCopy();
    await copy.getByRole("button", { name: /Orders dev → Orders prod.*Partial/ }).click();
    const resume = button("Resume remaining tables…", copy);
    await resume.click();
    await checkInView(copy.getByRole("heading", { name: "Resume remaining tables", exact: true }), true);
    await button("Cancel resume", copy).click();
    await page.waitForFunction(() => document.activeElement?.textContent === "Resume remaining tables…");
    await checkInView(resume, true);
    await resume.click();
    await copy.getByLabel("Resume source connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
    await copy.getByLabel("Resume destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
    await button("Review remaining tables", copy).click();
    await copy.getByRole("heading", { name: "Reviewed table outcomes" }).waitFor();
    await checkSummary(copy, "Review ready");
    assert.equal(await count("data_movement_start"), 0);
    await button("Approve resume…", copy).click();
    await button("Resume transfer", dialog).click();
    await copy.getByRole("heading", { name: "Verified" }).waitFor();
    await checkSummary(copy, "Verified");
    assert.equal(await count("data_movement_start"), 1);
    await page.evaluate(() => {
      const saved = JSON.parse(sessionStorage.getItem("movement-receipts"));
      const original = Object.values(saved)[0];
      const id = crypto.randomUUID();
      saved[id] = { ...original, receipt: { ...original.receipt, id, phase: "outcome_unknown", resumable: false,
        message: "The last write acknowledgement was lost.",
        verificationTarget: { engine: "postgres", database: "orders", object: { schema: "public", name: "invoices_2026" } },
      } };
      const legacyId = crypto.randomUUID();
      saved[legacyId] = { ...original, source: "Older transfer", receipt: { ...original.receipt,
        id: legacyId, phase: "outcome_unknown", resumable: false, message: "The last write acknowledgement was lost.",
      } };
      sessionStorage.setItem("movement-receipts", JSON.stringify(saved));
    });
    await page.reload();
    await openCopy();
    await copy.getByRole("heading", { name: "A previous write needs verification" }).waitFor();
    await button("Read previous receipt", copy).click();
    await copy.getByRole("heading", { name: "Outcome unknown" }).waitFor();
    assert.equal(await button("Resume remaining tables…", copy).count(), 0);
    assert.equal(await count("data_movement_start"), 0);
    assert.equal(await count("data_movement_verify"), 0);
    await copy.getByText("orders · public.invoices_2026", { exact: true }).waitFor();
    const verifyDestination = copy.getByLabel("Verification destination connection");
    await verifyDestination.selectOption({ label: "Orders dev · orders · PostgreSQL" });
    await button("Verify destination", copy).click();
    await copy.getByText("The connection does not match the bound destination.").waitFor();
    await verifyDestination.selectOption({ label: "Orders prod · orders · PostgreSQL" });
    await button("Verify destination", copy).click();
    await copy.getByRole("heading", { name: "Last observed destination values" }).waitFor();
    const checks = copy.getByRole("region", { name: "Verify destination", exact: true });
    assert.deepEqual(await checks.locator("dd").allTextContents(), ["2", "1", "3"]);
    assert.equal(await count("data_movement_verify"), 2);
    assert.equal(await count("data_movement_start"), 0);
    assert.equal(await button("Resume remaining tables…", copy).count(), 0);
    await page.reload();
    await openCopy();
    await button("Read previous receipt", copy).click();
    await copy.getByRole("heading", { name: "Last observed destination values" }).waitFor();
    assert.equal(await count("data_movement_verify"), 0);
    await copy.getByRole("button", { name: /Older transfer.*Outcome unknown/ }).click();
    await copy.getByRole("heading", { name: "Destination verification unavailable" }).waitFor();
    assert.equal(await button("Verify destination", copy).count(), 0);
    await button("Close", copy).click();

    for (const fixture of [
      { label: "Documents", database: "store", engine: "MongoDB", object: "store.orders", wording: /retain destination-only top-level fields/ },
      { label: "Cache", database: "0", engine: "Redis", object: "0.keys", wording: /Replace the entire value and absolute expiry/ },
    ]) {
      await openCopy();
      await chooseDatabase(copy, "Source", `${fixture.label} Development · ${fixture.engine}`, fixture.database);
      await chooseDatabase(copy, "Destination", `${fixture.label} Staging · ${fixture.engine}`, fixture.database);
      await checkbox(fixture.object).check();
      await copy.getByLabel("Default write mode").selectOption("upsert");
      await button("Review transfer", copy).click();
      await button("Approve transfer…", copy).click();
      assert.match(await dialog.innerText(), fixture.wording);
      await page.keyboard.press("Escape");
      assert.equal(await count("data_movement_start"), 0);
      await button("Close", copy).click();
      await button("Discard and close", page.getByRole("dialog", { name: "Close transfer tab?" })).click();
      await copy.waitFor({ state: "hidden" });
    }

    const development = page.locator(".explorer-tree > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) }).first();
    const databaseMenu = development.getByRole("button", { name: "Actions for orders", exact: true });
    if (!await databaseMenu.isVisible()) await development.getByRole("button", { name: /^Orders dev/ }).click();
    if (!await databaseMenu.isVisible()) await button("orders", development).click();
    await databaseMenu.click();
    await page.getByRole("menuitem", { name: "Migrate schema and data…" }).click();
    const migration = page.getByRole("region", { name: "Migrate schema and data", exact: true });
    const pendingWork = () => page.evaluate(() => window.host.calls.filter(call => call.cmd === "workbench_window_changes").at(-1)?.args.pending);
    await migration.getByLabel("Add a source object").waitFor();
    assert.equal(await pendingWork(), false);
    await migration.getByLabel("Add a source object").selectOption({ label: "public.items" });
    assert.equal(await pendingWork(), true, "Protect a migration selection before a destination is chosen");
    await page.getByRole("tab", { name: "Migrate schema and data", exact: true }).press("Delete");
    const closing = page.getByRole("dialog", { name: "Close migration tab?" });
    await button("Keep tab open", closing).click();
    await button("Remove public.items", migration).waitFor();
    assert.match(await migration.getByLabel("Source connection").locator("option:checked").innerText(), /Orders dev/);
    await chooseDatabase(migration, "Destination", "Orders prod · PostgreSQL", "orders");
    await migration.getByLabel("Destination namespace").fill("archive");
    await button("Review migration", migration).click();
    await migration.getByText("Create table archive.items", { exact: true }).click();
    await migration.getByText(/CREATE TABLE "archive"\."items"/).waitFor();
    assert.equal(await count("data_movement_start"), 0);
    await checkTwentyTableSetup(page, copy, button);
    await checkTransferWarnings(page, copy, button);
    await checkStopDuringPoll(page, copy, button, count);
    await checkLongReview(page, copy, button, count);
  } finally { await page.close(); }
  await verifyLiveTransferConnections(browser, origin, watch);
  await verifyDatabasePicker(browser, origin, watch);
  console.log("Data movement renderer passed · catalog search, write policies, alternative match keys, approval focus, dark layout, native effects, partial receipts, resume and schema migration.");
}

async function verifyDatabasePicker(browser, origin, watch) {
  const page = await browser.newPage();
  watch(page);
  await page.addInitScript({ content: `window.hostBlankFixture = true; window.hostTransferMariaDb = true; (${multiHost.toString()})();` });
  try {
    await page.goto(origin);
    const explorer = page.getByRole("complementary", { name: "Explorer", exact: true });
    await explorer.getByRole("button", { name: "Transfer data…", exact: true }).click();
    const copy = page.getByRole("region", { name: "Transfer data", exact: true });
    const source = copy.getByLabel("Source connection", { exact: true });
    const destination = copy.getByLabel("Destination connection", { exact: true });
    const sourceDatabase = copy.getByLabel("Source database", { exact: true });
    const destinationDatabase = copy.getByLabel("Destination database", { exact: true });
    const calls = command => page.evaluate(command => window.host.calls.filter(call => call.cmd === command), command);
    const saved = { label: "Shop-local · MariaDB" };
    await source.locator("option", { hasText: saved.label }).waitFor({ state: "attached" });
    assert.equal((await calls("profile_connect_saved")).length, 0);
    assert.equal(await sourceDatabase.isDisabled(), true);
    assert.equal(await destinationDatabase.isDisabled(), true);
    await source.selectOption(saved);
    await destination.selectOption(saved);
    await page.waitForFunction(() => typeof window.host.releaseSavedConnection === "function");
    await copy.getByText("Opening connection…", { exact: true }).nth(1).waitFor();
    assert.equal((await calls("profile_connect_saved")).length, 1);
    await page.evaluate(() => window.host.releaseSavedConnection());
    await sourceDatabase.locator("option[value=quality]").waitFor({ state: "attached" });
    assert.equal(await sourceDatabase.inputValue(), "");
    assert.equal((await calls("workspace_open_database")).length, 0);
    assert.equal((await calls("data_movement_objects")).length, 0, "the server-only receipt cannot be used as a database catalog");

    await sourceDatabase.selectOption("slow");
    await page.waitForFunction(() => typeof window.releaseSlow === "function");
    await sourceDatabase.selectOption("quality");
    await copy.getByRole("checkbox", { name: "quality.items", exact: true }).check();
    await page.evaluate(() => window.releaseSlow());
    await sourceDatabase.locator("option[value=slow]").waitFor({ state: "attached" });
    assert.equal(await sourceDatabase.inputValue(), "quality");
    assert.equal(await source.locator("option", { hasText: saved.label }).count(), 1, "child sessions share one connection choice");
    assert.equal(await destinationDatabase.inputValue(), "");
    const destinationPanel = copy.locator(".xf-origin.to");
    await destinationPanel.getByText("This login cannot list every database.", { exact: true }).waitFor();
    await destinationPanel.getByRole("button", { name: "Enter database name…", exact: true }).click();
    await destinationPanel.getByLabel("Destination database name", { exact: true }).fill("shop_archive");
    await destinationPanel.getByRole("button", { name: "Use database", exact: true }).click();
    await mappingButton(copy, "quality.items").waitFor();
    assert.equal(await destinationDatabase.inputValue(), "shop_archive");
    assert.equal(await copy.getByRole("checkbox", { name: "quality.items", exact: true }).isChecked(), true);
    assert.equal((await calls("profile_connect_saved")).length, 1);
    const sessions = await page.evaluate(() => Object.fromEntries([...window.host.spaces].map(([workspace, entry]) => [entry.current.target?.database,
      { workspaceId: workspace, sessionId: entry.current.target?.sessionId }])));
    const catalogs = (await calls("data_movement_objects")).map(call => call.args.endpoint);
    assert.ok(catalogs.some(endpoint => endpoint.sessionId === sessions.quality.sessionId));
    assert.ok(catalogs.some(endpoint => endpoint.sessionId === sessions.shop_archive.sessionId));
    assert.ok(catalogs.every(endpoint => [sessions.quality.sessionId, sessions.shop_archive.sessionId].includes(endpoint.sessionId)));
    assert.equal((await calls("data_movement_start")).length, 0);
  } finally { await page.close(); }
}

async function verifyLiveTransferConnections(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript({ content: `window.hostSavedFixture = true; (${multiHost.toString()})();` });
  try {
    const explorer = page.getByRole("complementary", { name: "Explorer", exact: true });
    const copy = page.getByRole("region", { name: "Transfer data", exact: true });
    const actions = name => explorer.getByRole("button", { name: "Actions for " + name, exact: true });
    const menu = name => page.getByRole("menuitem", { name, exact: true });
    const calls = command => page.evaluate(command => window.host.calls.filter(call => call.cmd === command), command);
    await page.goto(origin);
    const saved = explorer.getByRole("button", { name: "Connect to Archive", exact: true });
    await saved.focus();
    assert.equal((await calls("profile_connect_saved")).length, 0);
    await saved.press("Shift+F10");
    await menu("Rename…").click();
    const rename = page.getByRole("dialog", { name: "Rename connection" });
    await rename.getByLabel("Connection name").fill("Archive copy");
    await rename.getByRole("button", { name: "Rename", exact: true }).click();
    await explorer.getByRole("button", { name: "Connect to Archive copy", exact: true }).waitFor();
    assert.equal((await calls("profile_rename")).at(-1).args.revision, 1);

    await explorer.getByRole("button", { name: "Transfer data…", exact: true }).click();
    const source = copy.getByLabel("Source connection");
    const destination = copy.getByLabel("Destination connection");
    const sourceTable = copy.getByRole("checkbox", { name: "public.items", exact: true });
    assert.equal(await copy.getByLabel("Source database", { exact: true }).isDisabled(), true);
    assert.equal((await calls("data_movement_objects")).length, 0);
    await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
    await sourceTable.check();
    await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
    await copy.getByLabel("Default write mode").selectOption("insert_missing");
    await mappingButton(copy, "public.items").click();
    await copy.getByLabel("Destination action").selectOption("create");
    await copy.getByLabel("New table name").fill("selected_items");
    await destination.selectOption({ label: "Archive copy · PostgreSQL" });
    const destinationDatabase = copy.getByLabel("Destination database", { exact: true });
    await destinationDatabase.locator("option", { hasText: "archive" }).waitFor({ state: "attached" });
    assert.equal(await destinationDatabase.inputValue(), "");
    assert.equal((await calls("profile_connect_saved")).length, 1);
    assert.equal((await calls("profile_connect_saved"))[0].args.revision, 2);
    assert.equal(await sourceTable.isChecked(), true);
    assert.equal((await calls("data_movement_objects")).some(call => call.args.endpoint.sessionId.startsWith("saved-session-")), false);
    await destination.selectOption({ label: "Orders prod · PostgreSQL" });
    await destinationDatabase.selectOption("orders");
    await mappingButton(copy, "public.items").click();
    assert.equal(await copy.getByLabel("New table name").inputValue(), "selected_items");
    await actions("Archive copy").click();
    assert.equal(await page.getByRole("menuitem", { name: /Remove saved connection/ }).getAttribute("aria-disabled"), "true");
    await page.keyboard.press("Escape");

    await page.evaluate(() => {
      window.host.holdClose = true;
      window.host.holdEndpointRead = true;
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForFunction(() => typeof window.host.releaseEndpointRead === "function");
    const readsBeforeClose = (await calls("data_movement_endpoints")).length;
    await actions("Orders prod").click();
    await menu("Disconnect").click();
    await page.getByRole("dialog", { name: "Disconnect Orders prod?" }).getByRole("button", { name: "Disconnect", exact: true }).click();
    await page.waitForFunction(() => typeof window.host.releaseClose === "function");
    const review = copy.getByRole("button", { name: "Review transfer", exact: true });
    assert.equal(await review.isDisabled(), true);
    assert.equal(await copy.getByRole("button", { name: "Refresh connections", exact: true }).isDisabled(), true);
    assert.equal((await calls("data_movement_endpoints")).length, readsBeforeClose);

    await page.evaluate(() => window.host.releaseClose());
    await copy.getByText(/The selected destination disconnected/).waitFor();
    assert.ok((await calls("data_movement_endpoints")).length > readsBeforeClose);
    await page.evaluate(() => window.host.releaseEndpointRead());
    await page.waitForFunction(() => window.host.staleEndpointsReturned);
    assert.match(await destination.locator("option:checked").innerText(), /Orders prod/);
    assert.equal(await destination.locator("option", { hasText: "Orders prod" }).count(), 1);
    assert.equal(await destinationDatabase.inputValue(), "");
    assert.equal(await review.isDisabled(), true);

    await copy.getByRole("button", { name: "Reconnect", exact: true }).click();
    await destinationDatabase.locator("option[value=orders]").waitFor({ state: "attached" });
    await page.getByText("Disconnected Orders prod.", { exact: false }).waitFor({ state: "hidden" });
    assert.equal(await destinationDatabase.inputValue(), "");
    assert.equal(await review.isDisabled(), true);
    await destinationDatabase.selectOption("orders");
    await mappingButton(copy, "public.items").click();
    assert.equal(await sourceTable.isChecked(), true);
    assert.equal(await copy.getByLabel("New table name").inputValue(), "selected_items");
    assert.equal(await copy.getByLabel("Default write mode").inputValue(), "insert_missing");
    assert.equal((await calls("data_movement_start")).length, 0);

    await source.selectOption({ label: "Credential required · PostgreSQL" });
    await copy.getByRole("alert").filter({ hasText: "Use native entry to attach a credential for this target." }).waitFor();
    await copy.getByRole("button", { name: "Edit profile…", exact: true }).click();
    const edit = page.getByRole("dialog", { name: "Edit connection" });
    await edit.getByText("Use native entry to attach a credential for this target.", { exact: true }).waitFor();
    assert.equal((await calls("profile_credential")).length, 0);
    await edit.getByRole("button", { name: "Close connection setup" }).click();
    await copy.waitFor();
    await actions("Credential required").click();
    await menu("Remove saved connection…").click();
    const remove = page.getByRole("dialog", { name: "Remove saved connection?" });
    await remove.getByRole("button", { name: "Cancel", exact: true }).click();
    assert.equal((await calls("profile_remove")).length, 0);
    await actions("Credential required").click();
    await menu("Remove saved connection…").click();
    await remove.getByRole("button", { name: "Remove saved connection", exact: true }).click();
    await explorer.getByRole("button", { name: "Connect to Credential required", exact: true }).waitFor({ state: "detached" });
    assert.equal((await calls("profile_remove")).length, 1);
    assert.equal((await calls("workspace_close")).length, 1);
  } finally { await page.close(); }
}
