import assert from "node:assert/strict";

// Exercise delayed IPC acknowledgements against the production React bundle.
// The TLS fixture covers the native commands and driver independently.
export async function verifyMongoCollections(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  watch(page);
  await page.addInitScript(() => {
    const target = { connectionId: "mongo-profile", connectionRevision: 1, environmentLaunched: true,
      sessionId: "mongo-session", connectionName: "Commerce", environment: "Development",
      database: "store", schema: "", host: "localhost", port: 27017, engine: "MongoDB", transaction: "Idle" };
    window.isTauri = true;
    window.mongoCalls = [];
    const pages = new Map();
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        window.mongoCalls.push({ command, args });
        if (command === "workbench_context") return { state: "connected", target };
        if (command === "profiles_list" || command === "export_list") return [];
        if (command === "shell_ready" || command === "mongo_close") return;
        if (command === "mongo_open") {
          const pageId = args.slot + "-" + args.generation;
          pages.set(pageId, args.collection);
          return { sessionId: target.sessionId, generation: args.generation, pageId,
            data: args.slot === "catalog" ? { kind: "catalog", collections: ["alpha", "beta"], hasMore: false } :
              { kind: "documents", end: "exhausted", documents: [{ id: "native-id", preview: args.collection }] } };
        }
        if (command === "mongo_inspect") {
          const alpha = pages.get(args.pageId) === "alpha";
          if (alpha) await new Promise(resolve => { window.resolveOldInspection = resolve; });
          const document = {
            _id: { $oid: "0123456789abcdef01234567" }, from: alpha ? "old collection detail" : "current collection detail",
            wide: { $numberLong: "9007199254740993" }, literal: { $numberLong: "7" },
          };
          const descriptors = [{ name: "_id", nativeType: "ObjectId" }, { name: "from", nativeType: "String" },
            { name: "wide", nativeType: "Int64" }, { name: "literal", nativeType: "Document" }];
          for (let i = 0; i < 100; i++) {
            const name = "field-" + i;
            document[name] = { $numberInt: String(i) };
            descriptors.push({ name, nativeType: "Int32" });
          }
          return { pageId: args.pageId, index: args.index, fieldOffset: args.fieldOffset, fieldCount: descriptors.length,
            canonicalExtendedJson: JSON.stringify(document), fields: descriptors.slice(args.fieldOffset, args.fieldOffset + 100) };
        }
        if (command === "mongo_edit_field") return { captureId: null, collectionSessionId: "read-" + args.generation, field: args.field, original: null,
          documentId: "0123456789abcdef01234567", databaseUser: "reader", readOnly: true, reason: "The current account is read only for this collection." };
        throw Error("Unexpected native call " + command);
      },
    };
  });
  await page.goto(origin);
  const collection = name => page.getByRole("button", { name: "Open " + name + " collection", exact: true }).first();
  await collection("alpha").click();
  await page.waitForFunction(() => typeof window.resolveOldInspection === "function");
  await page.getByRole("button", { name: "beta collection", exact: true }).click();
  const fields = page.getByRole("table", { name: "BSON fields and exact values" });
  await fields.getByText('"current collection detail"', { exact: true }).waitFor();
  await page.evaluate(() => window.resolveOldInspection());
  await fields.getByText("9007199254740993", { exact: true }).waitFor();
  assert.equal(await page.getByText('"old collection detail"', { exact: true }).count(), 0);
  assert.match(await fields.getByRole("row", { name: /^Select field literal / }).innerText(), /Document/);
  assert.ok(await page.getByRole("button", { name: "Edit field…" }).isDisabled());
  await page.getByRole("button", { name: "Next fields" }).click();
  await fields.getByRole("button", { name: "Select field field-99" }).waitFor();
  assert.equal(await fields.getByRole("row").count(), 5);
  assert.equal(await page.locator(".mg-full-id .mg-value").innerText(), "0123456789abcdef01234567");
  await page.getByRole("button", { name: "Previous fields" }).click();
  await fields.getByRole("button", { name: "Select field _id" }).waitFor();
  await page.getByRole("tab", { name: "Canonical Extended JSON" }).click();
  assert.equal(JSON.parse(await page.locator("pre#canonical").innerText()).wide.$numberLong, "9007199254740993");

  const generations = () => page.evaluate(() => window.mongoCalls.filter(call =>
    call.command === "mongo_open" && call.args.slot === "collection").map(call => call.args.generation));
  const before = await generations();
  assert.ok(before.length >= 2 && before.at(-1) > before[0]);
  await page.reload();
  await collection("beta").click();
  await fields.waitFor();
  assert.ok((await generations())[0] > before.at(-1));
  await page.close();
}

// Keyed paging in both directions, the estimate, go to _id, and Keep waiting / Cancel for a slow read.
export async function verifyMongoPaging(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  watch(page);
  await page.addInitScript(() => {
    const target = { connectionId: "mongo-profile", connectionRevision: 1, environmentLaunched: true,
      sessionId: "mongo-session", connectionName: "Commerce", environment: "Development",
      database: "store", schema: "", host: "localhost", port: 27017, engine: "MongoDB", transaction: "Idle" };
    window.isTauri = true;
    window.mongoCalls = [];
    let serial = 0, generation = 0;
    const documents = (from, count) => Array.from({ length: count }, (_, i) =>
      ({ id: String(from + i), preview: "{ n: " + (from + i) + " }" }));
    const view = (start, extra = {}) => ({ sessionId: target.sessionId, generation, pageId: "page-" + ++serial,
      data: { kind: "documents", end: start + 25 < 1000 ? "more" : "exhausted", documents: documents(start, 25),
        hasPrevious: start > 0, fromEnd: false, rowStart: start, estimate: "1000", ...extra } });
    let current = null;
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        window.mongoCalls.push({ command, args });
        if (command === "workbench_context") return { state: "connected", target };
        if (command === "profiles_list" || command === "export_list") return [];
        if (command === "shell_ready" || command === "mongo_close") return;
        if (command === "mongo_inspect") return { pageId: args.pageId, index: args.index, fieldOffset: 0, fieldCount: 1,
          canonicalExtendedJson: JSON.stringify({ _id: { $numberLong: "1" } }), fields: [{ name: "_id", nativeType: "Int64" }] };
        if (command === "mongo_edit_field") return { captureId: null, collectionSessionId: "read", field: args.field, original: null,
          documentId: "1", databaseUser: "reader", readOnly: true, reason: "Read only." };
        if (command === "mongo_open") {
          generation = args.generation;
          if (args.slot === "catalog") return { sessionId: target.sessionId, generation, pageId: "catalog-" + generation,
            data: { kind: "catalog", collections: ["orders"], hasMore: false } };
          if (window.holdOpen) {
            // A held open ends only when Cancel stops it, with the host's cancelled error.
            window.holdOpen = false;
            await new Promise(resolve => { window.releaseHeld = resolve; });
            throw { kind: "read", code: null, message: "Opening the collection was cancelled. Open it again to retry." };
          }
          current = view(0, window.countProblem ? { countProblem: window.countProblem } : {});
          return current;
        }
        if (command === "mongo_cancel") {
          window.cancelled = args.token;
          window.releaseHeld?.();
          return;
        }
        if (command === "mongo_turn") {
          const held = args.turn !== "count" && window.holdTurn;
          if (held) {
            window.holdTurn = null;
            await new Promise(resolve => { window.releaseHeld = resolve; });
            // A stopped read returns the page that was shown; a late cancel finds the read done.
            if (held === "stopped") return current;
          }
          const start = current.data.rowStart ?? 975;
          if (args.turn === "next") current = view(start + 25);
          else if (args.turn === "previous") current = view(Math.max(0, start - 25));
          else if (args.turn === "first") current = view(0);
          else if (args.turn === "last") current = view(975, { rowStart: undefined, fromEnd: true, end: "exhausted" });
          else if (args.turn?.key === "500") current = view(500);
          else if (args.turn?.key) throw { kind: "read", code: null, message: "No document with that _id matches the current filter." };
          else if (args.turn === "count") {
            await new Promise(resolve => { window.releaseHeld = resolve; });
            return { ...current, data: { ...current.data } };
          }
          return current;
        }
        throw Error("Unexpected native call " + command);
      },
    };
  });
  await page.goto(origin);
  await page.getByRole("button", { name: "Open orders collection", exact: true }).first().click();
  const pager = page.locator("#collection-view .table-data-pager");
  await pager.getByText("1–25").waitFor();
  await pager.getByText("about 1,000 rows").waitFor();
  const step = name => pager.getByRole("button", { name: name + " row page" });
  assert.ok(await step("Previous").isDisabled());
  await step("Next").click();
  await pager.getByText("26–50").waitFor();
  await step("Last").click();
  await pager.getByText("Last 25 rows").waitFor();
  const turns = () => page.evaluate(() => window.mongoCalls.filter(call => call.command === "mongo_turn").map(call => call.args.turn));
  assert.deepEqual(await turns(), ["next", "last"]);
  await step("Previous").click();
  await step("First").click();
  await pager.getByText("1–25").waitFor();

  const key = pager.getByRole("textbox", { name: "Go to _id" });
  await key.fill("500");
  await pager.getByRole("button", { name: "Go to key value" }).click();
  await pager.getByText("501–525").waitFor();
  await key.fill("missing");
  await pager.getByRole("button", { name: "Go to key value" }).click();
  await pager.getByText("No document with that _id matches the current filter.").waitFor();
  await pager.getByText("501–525").waitFor();

  await pager.getByRole("button", { name: "Count matching rows" }).click();
  await pager.getByRole("button", { name: "Keep waiting" }).waitFor({ timeout: 9000 });
  await pager.getByRole("button", { name: "Keep waiting" }).click();
  await pager.getByRole("button", { name: "Cancel", exact: true }).waitFor({ timeout: 9000 });
  await pager.getByRole("button", { name: "Cancel", exact: true }).click();
  await pager.getByText("The count was cancelled.").waitFor();
  const token = await page.evaluate(() => window.mongoCalls.filter(call => call.command === "mongo_turn").at(-1).args.token);
  assert.equal(await page.evaluate(() => window.cancelled), token);

  // Cancel during a read keeps the page and says so; a cancel that lands after the read
  // finished shows the new page and no cancel message.
  const cancelled = "The read was cancelled. The previous page is still shown.";
  await page.evaluate(() => { window.holdTurn = "stopped"; });
  await step("Next").click();
  await pager.getByRole("button", { name: "Cancel", exact: true }).click({ timeout: 9000 });
  await pager.getByText(cancelled).waitFor();
  await pager.getByText("501–525").waitFor();
  await page.evaluate(() => { window.holdTurn = "late"; });
  await step("Next").click();
  await pager.getByRole("button", { name: "Cancel", exact: true }).click({ timeout: 9000 });
  await pager.getByText("526–550").waitFor();
  assert.equal(await pager.getByText(cancelled).count(), 0);

  // A failed automatic count is reported with the page instead of being dropped.
  await page.evaluate(() => { window.countProblem = "MongoDB rejected the read (code 13). · Server code 13"; });
  await page.locator("#refresh").click();
  await pager.getByText("The documents could not be counted: MongoDB rejected the read (code 13). · Server code 13").waitFor();
  await pager.getByText("1–25").waitFor();

  // Opening a collection again (here Refresh) has no time limit: after 5 s it offers Keep
  // waiting and Cancel, Cancel stops the open with its own token, and Try again reopens it.
  await page.evaluate(() => { window.holdOpen = true; window.countProblem = null; });
  await page.locator("#refresh").click();
  const view = page.locator("#collection-view");
  assert.equal(await view.getByRole("button", { name: "Keep waiting" }).count(), 0);
  await view.getByRole("button", { name: "Keep waiting" }).click({ timeout: 9000 });
  await view.getByRole("button", { name: "Cancel", exact: true }).click({ timeout: 9000 });
  await view.getByText("Opening the collection was cancelled. Open it again to retry.").waitFor();
  const open = await page.evaluate(() => window.mongoCalls.filter(call => call.command === "mongo_open").at(-1).args);
  assert.match(open.token, /^[0-9a-f-]{36}$/);
  assert.equal(await page.evaluate(() => window.cancelled), open.token);
  await view.getByRole("button", { name: "Try again" }).click();
  await pager.getByText("1–25").waitFor();
  const reopened = await page.evaluate(() => window.mongoCalls.filter(call => call.command === "mongo_open").at(-1).args);
  assert.notEqual(reopened.token, open.token);
  await page.close();
}
