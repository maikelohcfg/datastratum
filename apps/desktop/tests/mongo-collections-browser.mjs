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
