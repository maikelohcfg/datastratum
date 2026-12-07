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
  const endpoints = window.host.order.map(key => {
    const target = window.host.spaces.get(key).current.target;
    return { id: { workspaceId: key, sessionId: target.sessionId }, engine: "postgres", name: target.connectionName,
      database: target.database, environment: target.environment, writeBlocker: null };
  });
  endpoints.push({ id: { workspaceId: "file-workspace", sessionId: "file-session" }, engine: "parquet",
    name: "readings.parquet", database: "Parquet", environment: "Local", writeBlocker: "Parquet is a read-only source." });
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
        assertEndpoint(args.endpoint);
        return { objects: [{ schema: "public", name: "items" }], nextAfter: null };
      }
      case "data_movement_review": {
        const request = args.request;
        const source = assertEndpoint(request.source);
        const destination = assertEndpoint(request.destination);
        const copy = request.mode === "copy";
        const mapping = request.mappings?.[0] ?? { source: "id", destination: "id" };
        const issue = mapping.source === "original_id" ? null : "There is no verified lossless conversion between these native types.";
        const review = { id: crypto.randomUUID(), request, source, destination,
          sourceColumns: copy ? sourceColumns : [], destinationColumns: copy ? [id] : [],
          mappings: copy ? [{ mapping, sourceType: issue ? "jsonb" : "bigint", destinationType: "bigint", issue }] : [],
          steps: copy ? [{ description: "Append rows and independently read back every mapped value by primary key.", statement: null }]
            : [{ description: "Create table archive.items", statement: 'CREATE TABLE "archive"."items" ("id" BIGINT PRIMARY KEY)' }],
          issues: copy && issue ? [issue] : [] };
        reviews.set(review.id, review);
        return review;
      }
      case "data_movement_start": {
        const review = reviews.get(args.reviewId);
        if (!review || review.issues.length) throw "No approved native review.";
        const receipt = { id: review.id, phase: "running", rowsCommitted: "0", rowsVerified: "0",
          stepsCommitted: 0, stepsVerified: 0, message: "Started approved movement." };
        store({ mode: review.request.mode, source: review.source.name, destination: review.destination.name, receipt });
        return receipt;
      }
      case "data_movement_status": {
        const history = saved[args.reviewId];
        if (!history) return null;
        if (history.receipt.phase === "running") store({ ...history, receipt: { ...history.receipt,
          phase: "verified", rowsCommitted: "2", rowsVerified: "2", message: "Fresh destination read matched all values." } });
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
    await copy.getByLabel("Source object").selectOption({ label: "public.items" });
    const parquet = copy.getByLabel("Destination connection").locator("option").filter({ hasText: "Parquet is a read-only source." });
    assert.equal(await parquet.evaluate(option => option.disabled), true);
    await copy.getByLabel("Destination connection").selectOption({ label: "Orders prod · orders · PostgreSQL" });
    await copy.getByLabel("Destination object").selectOption({ label: "public.items" });
    await button("Review transfer", copy).click();
    await copy.getByRole("heading", { name: "Review needs attention" }).waitFor();
    assert.equal(await button("Approve transfer…", copy).isDisabled(), true);
    await copy.getByLabel("Source for id").selectOption("original_id");
    await button("Update review", copy).click();
    await button("Approve transfer…", copy).click();
    const dialog = page.getByRole("dialog");
    assert.match(await dialog.innerText(), /Orders prod/);
    await page.keyboard.press("Escape");
    assert.equal(await count("data_movement_start"), 0);
    await button("Approve transfer…", copy).click();
    await button("Start copy", dialog).click();
    await copy.getByText("Fresh destination read matched all values.").waitFor();
    assert.equal(await count("data_movement_start"), 1);
    const attempt = await page.evaluate(() => window.movementCalls.filter(call => call.command === "data_movement_review").at(-1).args.request);
    assert.deepEqual(attempt.mappings, [{ source: "original_id", destination: "id" }]);
    assert.notEqual(attempt.source.workspaceId, attempt.destination.workspaceId);
    await page.setViewportSize({ width: 795, height: 600 });
    assert.ok(await copy.evaluate(node => node.scrollWidth <= node.clientWidth + 1));

    await page.reload();
    await openCopy();
    await copy.getByRole("button", { name: /Orders dev → Orders prod.*Verified/ }).click();
    await copy.getByRole("heading", { name: "Verified" }).waitFor();
    assert.equal(await count("data_movement_start"), 0);
    await page.evaluate(() => {
      const saved = JSON.parse(sessionStorage.getItem("movement-receipts"));
      const original = Object.values(saved)[0];
      const id = crypto.randomUUID();
      saved[id] = { ...original, receipt: { ...original.receipt, id, phase: "outcome_unknown", message: "The last write acknowledgement was lost." } };
      sessionStorage.setItem("movement-receipts", JSON.stringify(saved));
    });
    await page.reload();
    await openCopy();
    await copy.getByRole("heading", { name: "A previous write needs verification" }).waitFor();
    await button("Read previous receipt", copy).click();
    await copy.getByRole("heading", { name: "Outcome unknown" }).waitFor();
    assert.equal(await count("data_movement_start"), 0);
    await button("Close", copy).click();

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
  console.log("Data movement renderer passed · scoped selection, read-only and type blockers, revised mapping, approval, fresh verification, receipt reopen and schema review.");
}
