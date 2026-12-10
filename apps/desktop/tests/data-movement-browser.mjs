import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

function movementHost() {
  const original = window.__TAURI_INTERNALS__.invoke;
  const calls = window.movementCalls = [];
  const reviews = new Map();
  const saved = JSON.parse(sessionStorage.getItem("movement-receipts") ?? "{}");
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
  for (const [engine, prefix, database] of [["mongodb", "Documents", "store"], ["redis", "Cache", "0"]]) {
    for (const environment of ["Development", "Staging"]) {
      endpoints.push({ id: { workspaceId: `${engine}-${environment}`, sessionId: `${engine}-${environment}-session` },
        engine, name: `${prefix} ${environment}`, database, environment, writeBlocker: null });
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
      case "data_movement_endpoints": return endpoints;
      case "data_movement_objects": {
        const selected = assertEndpoint(args.endpoint);
        if (selected.engine === "parquet") return { objects: [{ schema: "main", name: "readings" }], nextAfter: null };
        if (selected.engine === "mongodb" || selected.engine === "redis") {
          return { objects: [{ schema: selected.database, name: selected.engine === "mongodb" ? "orders" : "keys" }], nextAfter: null };
        }
        if (!args.after) return { objects: [table("items")], nextAfter: table("items") };
        return { objects: selected.name === "Orders dev" ? [table("invoice_archive"), table("invoices"), table("missing")] : [table("invoices_2026")], nextAfter: null };
      }
      case "data_movement_review": {
        const request = args.request;
        const source = assertEndpoint(request.source);
        const destination = assertEndpoint(request.destination);
        const tables = request.tables?.map(table => {
          if (source.engine === "mongodb" || source.engine === "redis") {
            return { table, sourceColumns: [], destinationColumns: [], mappings: [], issues: [], steps: [],
              matchColumns: [source.engine === "mongodb" ? "_id" : "native key"] };
          }
          const copy = table.action === "copy";
          const incompatible = table.source.name === "items";
          const alternate = table.source.name === "invoices";
          const columns = alternate ? [id, accountId] : [id];
          const mapping = table.mappings?.[0] ?? { source: "id", destination: "id" };
          const issue = incompatible && mapping.source !== "original_id" ? "There is no verified lossless conversion between these native types." : null;
          return { table, sourceColumns: copy ? incompatible ? sourceColumns : columns : [], destinationColumns: copy ? columns : [],
            mappings: copy ? [{ mapping, sourceType: issue ? "jsonb" : "bigint", destinationType: "bigint", issue }] : [],
            matchColumns: copy ? table.matchColumns ?? ["id"] : [], issues: issue ? [issue] : [],
            matchCandidates: alternate && table.writeMode !== "append" ? [["id"], ["account_id"]] : undefined,
            steps: table.action === "create" ? [{ description: `Create table public.${table.destination.name}`, statement: "CREATE TABLE …" }] : [] };
        });
        const review = { id: crypto.randomUUID(), request, source, destination,
          sourceColumns: [], destinationColumns: [], mappings: [],
          steps: request.mode === "migrate" ? [{ description: "Create table archive.items", statement: 'CREATE TABLE "archive"."items" ("id" BIGINT PRIMARY KEY)' }] : [],
          issues: [], tables };
        reviews.set(review.id, review);
        return review;
      }
      case "data_movement_start": {
        const review = reviews.get(args.reviewId);
        if (!review || review.issues.length || review.tables?.some(table => table.issues.length)) throw "No approved native review.";
        const tables = review.tables?.map(({ table }) => ({ source: table.source, destination: table.destination,
          phase: table.action === "skip" ? "skipped" : "pending", rowsInserted: "0", rowsUpdated: "0",
          rowsSkipped: "0", rowsVerified: "0", message: "" }));
        const receipt = { id: review.id, phase: "running", rowsCommitted: "0", rowsVerified: "0",
          stepsCommitted: 0, stepsVerified: 0, message: "Started approved movement.", tables };
        store({ mode: review.request.mode, source: review.source.name, destination: review.destination.name, receipt, request: review.request });
        return receipt;
      }
      case "data_movement_status": {
        const history = saved[args.reviewId];
        if (!history) return null;
        if (history.receipt.phase === "running") {
          const partial = !history.request?.resumeFrom && !!history.receipt.tables;
          const tables = history.receipt.tables?.map(table => table.phase === "skipped" ? table :
            partial && table.source.name === "missing" ? { ...table, phase: "pending", message: "Waiting at a verified table boundary." }
              : { ...table, phase: "verified", rowsInserted: "1", rowsUpdated: "1", rowsSkipped: "2", rowsVerified: "4" });
          store({ ...history, receipt: { ...history.receipt, phase: partial ? "partial" : "verified", rowsCommitted: "2", rowsVerified: "2",
            tables, resumable: partial, message: partial ? "Completed part of the transfer." : "Fresh destination read matched all values." } });
        }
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

export async function verifyDataMovement(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript({ content: `(${multiHost.toString()})();(${movementHost.toString()})();` });
  const button = (name, within = page) => within.getByRole("button", { name, exact: true });
  const copy = page.getByRole("region", { name: "Transfer data", exact: true });
  const count = command => page.evaluate(command => window.movementCalls.filter(call => call.command === command).length, command);
  const openCopy = () => button("Transfer data…").click();
  try {
    await page.goto(origin);
    await openCopy();
    await copy.getByLabel("Source connection").selectOption({ label: "Orders dev · orders · PostgreSQL" });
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
    await copy.getByLabel("Destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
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
        message: "The last write acknowledgement was lost." } };
      sessionStorage.setItem("movement-receipts", JSON.stringify(saved));
    });
    await page.reload();
    await openCopy();
    await copy.getByRole("heading", { name: "A previous write needs verification" }).waitFor();
    await button("Read previous receipt", copy).click();
    await copy.getByRole("heading", { name: "Outcome unknown" }).waitFor();
    assert.equal(await button("Resume remaining tables…", copy).count(), 0);
    assert.equal(await count("data_movement_start"), 0);
    await button("Close", copy).click();

    for (const fixture of [
      { label: "Documents", database: "store", engine: "MongoDB", object: "store.orders", wording: /retain destination-only top-level fields/ },
      { label: "Cache", database: "0", engine: "Redis", object: "0.keys", wording: /Replace the entire value and absolute expiry/ },
    ]) {
      await openCopy();
      await copy.getByLabel("Source connection").selectOption({ label: `${fixture.label} Development · ${fixture.database} · ${fixture.engine}` });
      await copy.getByLabel("Destination connection").selectOption({ label: `${fixture.label} Staging · ${fixture.database} · ${fixture.engine}` });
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
    await migration.getByLabel("Destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
    await migration.getByLabel("Destination namespace").fill("archive");
    await button("Review migration", migration).click();
    await migration.getByText("Create table archive.items", { exact: true }).click();
    await migration.getByText(/CREATE TABLE "archive"\."items"/).waitFor();
    assert.equal(await count("data_movement_start"), 0);
  } finally { await page.close(); }
  console.log("Data movement renderer passed · catalog search, write policies, alternative match keys, approval focus, dark layout, native effects, partial receipts, resume and schema migration.");
}
