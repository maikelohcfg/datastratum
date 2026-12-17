import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

async function chooseDatabase(workspace, side, label, database) {
  await workspace.getByLabel(`${side} connection`, { exact: true }).selectOption({ label });
  await workspace.getByLabel(`${side} database`, { exact: true }).selectOption(database);
}

function movementHost() {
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
        if (!window.changedSetupConnections) return endpoints;
        const dev = endpoints.find(endpoint => endpoint.name === "Orders dev");
        return [
          ...endpoints.map(endpoint => endpoint.name === "Orders prod" ? { ...endpoint, name: "Orders renamed" } : endpoint),
          { ...dev, id: { ...dev.id, workspaceId: "second-development-session" } },
        ];
      }
      case "data_movement_objects": {
        const selected = assertEndpoint(args.endpoint);
        if (selected.engine === "mysql") return { objects: [{ schema: "warehouse", name: "quality_01" }], nextAfter: null };
        if (sessionStorage.getItem("twenty-table-fixture") && selected.engine === "postgres")
          return { objects: Array.from({ length: 20 }, (_, i) => table(`quality_${String(i + 1).padStart(2, "0")}`)), nextAfter: null };
        if (selected.engine === "parquet") return { objects: [{ schema: "main", name: "readings" }], nextAfter: null };
        if (selected.engine === "mongodb" || selected.engine === "redis") {
          return { objects: [{ schema: selected.database, name: selected.engine === "mongodb" ? "orders" : "keys" }], nextAfter: null };
        }
        if (!args.after) return { objects: [table("items")], nextAfter: table("items") };
        return { objects: selected.name === "Orders dev" ? [table("invoice_archive"), table("invoices"), table("missing")] : [table("invoices_2026")], nextAfter: null };
      }
      case "data_movement_review": {
        if (window.reviewFailure) throw window.reviewFailure;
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
          const incompatible = table.source.name === "items";
          const alternate = ["invoices", "quality_19"].includes(table.source.name);
          const columns = alternate ? [id, accountId] : [id];
          const mapping = table.mappings?.[0] ?? { source: "id", destination: "id" };
          const issue = incompatible && mapping.source !== "original_id" ? "There is no verified lossless conversion between these native types." : null;
          const sourceChoices = incompatible ? sourceColumns : table.source.name === "quality_20" ? [id, column("legacy_id", "bigint")] : columns;
          return { table, sourceColumns: copy ? sourceChoices : [], destinationColumns: copy ? columns : [],
            mappings: copy ? [{ mapping, sourceType: issue ? "jsonb" : "bigint", destinationType: "bigint", issue }] : [],
            matchColumns: copy ? table.matchColumns ?? ["id"] : [], issues: issue ? [issue] : [],
            matchCandidates: alternate && table.writeMode !== "append" ? [["id"], ["account_id"]] : undefined,
            steps: table.action === "create" ? [{ description: `Create table public.${table.destination.name}`, statement: "CREATE TABLE …" }] : [] };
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
      case "data_movement_status": {
        const history = saved[args.reviewId];
        if (!history) return null;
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
  const viewport = page.viewportSize();
  await page.setViewportSize({ width: 390, height: 740 });
  assert.ok(await copy.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
  await page.setViewportSize(viewport);
  const pair = name => button(`Mapping for public.${name}`, copy);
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

async function checkTwentyTableSetup(page, copy, button) {
  await page.evaluate(() => sessionStorage.setItem("twenty-table-fixture", "1"));
  await page.reload();
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
  await chooseDatabase(copy, "Destination", "Orders prod · PostgreSQL", "orders");
  await button("Select matching", copy).click();
  await copy.getByLabel("Default write mode").selectOption("insert_missing");
  for (const name of ["quality_19", "quality_20"]) {
    await button(`Mapping for public.${name}`, copy).click();
    await copy.getByLabel("Write mode for this table").selectOption("upsert");
  }
  await button("Review transfer", copy).click();
  await button("Mapping for public.quality_19", copy).click();
  await copy.getByLabel("Destination match key").selectOption({ label: "account_id" });
  await button("Update review", copy).click();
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
  await button("Start copy", page.getByRole("dialog")).click();
  const repairName = "Repair mapping for public.quality_20";
  const tableReceipts = copy.getByRole("table", { name: "Table receipts" });
  await button(repairName, tableReceipts).waitFor();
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
  assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
  await page.evaluate(() => { window.reviewFailure = null; });
  await button("Update review", copy).click();
  await button("Approve transfer…", copy).click();
  const message = 'A source value in column "payload" of "warehouse"."quality_01" exceeds the 16 KiB per-value transfer limit. Prepare a source table with smaller values in this column before reviewing a new transfer.';
  await page.evaluate(value => { window.transferFailure = value; }, message);
  await button("Start copy", page.getByRole("dialog")).click();
  await copy.getByRole("heading", { name: "Failed", exact: true }).waitFor();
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
  await page.addInitScript({ content: `(${multiHost.toString()})();(${movementHost.toString()})();` });
  const button = (name, within = page) => within.getByRole("button", { name, exact: true });
  const copy = page.getByRole("region", { name: "Transfer data", exact: true });
  const count = command => page.evaluate(command => window.movementCalls.filter(call => call.command === command).length, command);
  const openCopy = () => page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…", exact: true }).click();
  try {
    await page.goto(origin);
    await openCopy();
    await chooseDatabase(copy, "Source", "Orders dev · PostgreSQL", "orders");
    const search = copy.getByLabel("Search source tables");
    const checkbox = name => copy.getByRole("checkbox", { name, exact: true });
    const pair = name => button(`Mapping for ${name}`, copy);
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
    await copy.getByRole("heading", { name: "Review needs attention" }).waitFor();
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
    assert.ok(await copy.evaluate(node => node.scrollWidth <= node.clientWidth + 1));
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
    assert.ok(await copy.evaluate(node => node.scrollWidth <= node.clientWidth + 1));

    await checkSavedSetup(page, copy, button);
    await page.reload();
    await openCopy();
    await copy.getByRole("button", { name: /Orders dev → Orders prod.*Partial/ }).click();
    await button("Resume remaining tables…", copy).click();
    await copy.getByLabel("Resume source connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
    await copy.getByLabel("Resume destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
    await button("Review remaining tables", copy).click();
    await copy.getByRole("heading", { name: "Reviewed table outcomes" }).waitFor();
    assert.equal(await count("data_movement_start"), 0);
    await button("Approve resume…", copy).click();
    await button("Resume transfer", dialog).click();
    await copy.getByRole("heading", { name: "Verified" }).waitFor();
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
    }

    const development = page.locator(".explorer-tree > li").filter({ has: page.getByRole("button", { name: /^Orders dev/ }) }).first();
    const databaseMenu = development.getByRole("button", { name: "Actions for orders", exact: true });
    if (!await databaseMenu.isVisible()) await development.getByRole("button", { name: /^Orders dev/ }).click();
    if (!await databaseMenu.isVisible()) await button("orders", development).click();
    await databaseMenu.click();
    await page.getByRole("menuitem", { name: "Migrate schema and data…" }).click();
    const migration = page.getByRole("region", { name: "Migrate schema and data", exact: true });
    await migration.getByLabel("Add a source object").selectOption({ label: "public.items" });
    assert.match(await migration.getByLabel("Source connection").locator("option:checked").innerText(), /Orders dev/);
    await chooseDatabase(migration, "Destination", "Orders prod · PostgreSQL", "orders");
    await migration.getByLabel("Destination namespace").fill("archive");
    await button("Review migration", migration).click();
    await migration.getByText("Create table archive.items", { exact: true }).click();
    await migration.getByText(/CREATE TABLE "archive"\."items"/).waitFor();
    assert.equal(await count("data_movement_start"), 0);
    await checkTwentyTableSetup(page, copy, button);
    await checkTransferWarnings(page, copy, button);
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
    const saved = { label: "Quality-local · MariaDB" };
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
    await destinationPanel.getByLabel("Destination database name", { exact: true }).fill("archive_quality");
    await destinationPanel.getByRole("button", { name: "Use database", exact: true }).click();
    await copy.getByRole("button", { name: "Mapping for quality.items", exact: true }).waitFor();
    assert.equal(await destinationDatabase.inputValue(), "archive_quality");
    assert.equal(await copy.getByRole("checkbox", { name: "quality.items", exact: true }).isChecked(), true);
    assert.equal((await calls("profile_connect_saved")).length, 1);
    const sessions = await page.evaluate(() => Object.fromEntries([...window.host.spaces].map(([workspace, entry]) => [entry.current.target?.database,
      { workspaceId: workspace, sessionId: entry.current.target?.sessionId }])));
    const catalogs = (await calls("data_movement_objects")).map(call => call.args.endpoint);
    assert.ok(catalogs.some(endpoint => endpoint.sessionId === sessions.quality.sessionId));
    assert.ok(catalogs.some(endpoint => endpoint.sessionId === sessions.archive_quality.sessionId));
    assert.ok(catalogs.every(endpoint => [sessions.quality.sessionId, sessions.archive_quality.sessionId].includes(endpoint.sessionId)));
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
    await copy.getByRole("button", { name: "Mapping for public.items" }).click();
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
    await copy.getByRole("button", { name: "Mapping for public.items" }).click();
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
    await copy.getByRole("button", { name: "Mapping for public.items" }).click();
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
