import assert from "node:assert/strict";
import { editingHost } from "./mongo-edit-browser.mjs";

// The production WebView receives the same read-only wire shapes from the Rust aggregation commands.
export function aggregationHost() {
  const delegate = window.__TAURI_INTERNALS__.invoke;
  const native = window.aggregationFixture = { mode: "complete", requests: [], cancellations: [], previews: [], settled: [] };
  const pending = new Map();
  const literal = name => ({ $getField: { field: { $literal: name }, input: "$$ROOT" } });
  const long = value => ({ $numberLong: String(value) }), int = value => ({ $numberInt: String(value) });
  function compile(s) {
    const stages = [];
    if (s.filter) {
      const value = JSON.parse(s.filter.valueEjson), field = literal(s.filter.field);
      const type = value === null ? "null" : typeof value === "string" ? "string" : typeof value === "boolean" ? "bool"
        : { $numberLong: "long", $numberInt: "int", $numberDecimal: "decimal", $oid: "objectId" }[Object.keys(value)[0]];
      stages.push({ $match: { $expr: { $and: [{ $eq: [{ $type: field }, type] }, { $eq: [field, { $literal: value }] }] } } });
    }
    return JSON.stringify([...stages, { $group: { _id: s.groupField === null ? null : literal(s.groupField), count: { $sum: long(1) } } },
      { $sort: { count: int(s.descending ? -1 : 1), _id: int(1) } }, { $limit: long(s.limit) }]);
  }
  const row = (key, keyType, count) => ({ key: JSON.stringify(key), keyType, count, canonicalExtendedJson: JSON.stringify({ _id: key, count: long(count) }) });
  const complete = [row(null, "Null", "4"), row("ABC", "String", "1"), row("abc", "String", "1")];
  native.finish = (id, status) => { const resolve = pending.get(id); if (!resolve) throw Error("Unknown aggregation run"); pending.delete(id); resolve(status); };
  window.__TAURI_INTERNALS__.invoke = async (command, args = {}) => {
    if (command === "mongo_aggregate_preview") {
      native.previews.push(structuredClone(args));
      if (native.badStage && args.spec.groupField === "fixture-rejected") throw { kind: "invalid_filter", code: null, message: "The native projection rejected this fixture field." };
      return compile(args.spec);
    }
    if (command === "mongo_aggregate_cancel") {
      native.cancellations.push(structuredClone(args));
      if (native.cancelLoss) throw Error("Lost cancellation reply");
      return;
    }
    if (command !== "mongo_aggregate_run") return delegate(command, args);
    const { sessionId, collection, runId, spec } = args;
    if (sessionId !== (await delegate("workbench_context")).target.sessionId || !["activity", "other"].includes(collection) || pending.has(runId)) {
      throw { kind: "stale", message: "This aggregation source has changed.", code: null };
    }
    native.requests.push(structuredClone(args));
    const mode = native.mode, terminal = mode === "pending" ? await new Promise(resolve => pending.set(runId, resolve)) : mode;
    native.settled.push(runId);
    if (terminal === "denied") throw { kind: "permission_denied", code: 13, message: "Unauthorized" };
    if (terminal === "stale") throw { kind: "stale", code: null, message: "The native target changed." };
    if (terminal === "timeout") throw { kind: "timeout", code: 50, message: "Time limit exceeded." };
    if (terminal === "lost-cursor") throw { kind: "read", code: 43, message: "The aggregation cursor is unavailable." };
    const base = { runId, sessionId: "native-lease-" + native.requests.findIndex(r => r.runId === runId), pipeline: compile(spec) };
    if (terminal === "cancelled") return { ...base, status: "cancelled", result: null };
    let rows = spec.groupField === null ? [row(null, "Null", "6")] : spec.filter ? [complete[1]] : complete;
    if (!spec.descending && rows.length === 3) rows = [complete[1], complete[2], complete[0]];
    if (terminal === "empty" || terminal === "zero-partial") rows = [];
    if (["byte_limit", "document_too_large", "unrepresentable"].includes(terminal)) rows = [row("first", "String", "8"), row("second", "String", "5")];
    if (terminal === "exact") rows = [{ key: '{"10":{"$numberLong":"9"},"2":null}', keyType: "Document", count: "9007199254740993",
      canonicalExtendedJson: '{"_id":{"10":{"$numberLong":"9"},"2":null},"count":{"$numberLong":"9007199254740993"}}' }];
    const end = terminal === "zero-partial" ? "byte_limit" : ["byte_limit", "document_too_large", "unrepresentable"].includes(terminal) ? terminal : "complete";
    return { ...base, runId: terminal === "wrong-run" ? "unrelated-run" : runId, status: "completed", result: { rows: rows.slice(0, spec.limit), end } };
  };
}

export async function verifyMongoAggregation(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  try {
    await page.addInitScript(editingHost, { original: "9007199254740993", objectId: "000000000000000000000001", saved: true });
    await page.goto(origin);
    await page.getByRole("button", { name: "Open activity collection" }).waitFor();
    await page.evaluate(aggregationHost);
    const button = name => page.getByRole("button", { name, exact: true }), tab = name => page.getByRole("tab", { name, exact: true });
    const results = page.getByRole("region", { name: "Aggregation results" });
    const heading = label => results.getByRole("heading", { name: label, exact: true }).waitFor();
    const table = results.getByRole("table", { name: "Typed aggregation output" });
    const dialog = page.getByRole("dialog"), code = page.locator("#aggregation-code"), output = page.locator("#aggregation-output");
    const pipeline = async () => JSON.parse(await code.textContent());
    const read = async () => JSON.parse(await output.textContent());
    const settings = patch => page.evaluate(value => Object.assign(window.aggregationFixture, value), patch);
    const calls = () => page.evaluate(() => window.aggregationFixture.requests);
    const apply = () => dialog.getByRole("button", { name: "Apply stage" }).click();
    const run = async mode => { await settings({ mode }); await button("Run pipeline").click(); };
    const finish = status => page.evaluate(value => { const f = window.aggregationFixture; f.finish(f.requests.at(-1).runId, value); }, status);

    await button("Open activity collection").click();
    await button("Select field wide").click(); await button("Edit field…").click(); await page.getByRole("textbox", { name: "New Int64 value" }).fill("9007199254740995");
    await button("Stage change").click(); await button("Review change").waitFor(); await button("Aggregation…").click();
    await button("Keep editing").click();
    assert.equal(await tab("Aggregation").count(), 0);
    await button("Aggregation…").click(); await button("Discard and continue").click();
    await heading("Pipeline has not run");
    assert.equal((await pipeline())[0].$group._id, null);
    assert.ok(await tab("Last run").isDisabled());
    assert.equal((await calls()).length, 0);
    assert.equal(await page.evaluate(() => window.edits.sent.length), 0);
    assert.equal(await page.evaluate(() => window.edits.calls.filter(c => c.command === "mongo_close" && c.args.slot === "collection").length), 0);

    await button("Edit group").click(); await dialog.getByLabel("Group key").selectOption("field");
    const name = dialog.getByLabel("Literal top-level field");
    await name.fill("fixture-rejected"); await settings({ badStage: true }); await apply();
    await dialog.getByText("The native projection rejected this fixture field.").waitFor();
    await name.fill("tag"); await apply(); await dialog.waitFor({ state: "hidden" });
    const before = await pipeline();
    assert.deepEqual(before[0], { $group: { _id: { $getField: { field: { $literal: "tag" }, input: "$$ROOT" } }, count: { $sum: { $numberLong: "1" } } } });
    await run("complete"); await table.waitFor();
    assert.equal(await table.getByRole("row").count(), 4); assert.deepEqual(await read(), { _id: null, count: { $numberLong: "4" } });
    await results.getByText(/missing fields and BSON nulls/).waitFor();
    await results.getByText("Run 1 · native-lease-0").waitFor();
    await page.locator(".session-status").getByText("native-lease-0").waitFor();
    await table.getByRole("button").first().focus(); await page.keyboard.press("End"); assert.equal((await read())._id, "abc");
    await page.keyboard.press("ArrowUp"); assert.equal((await read())._id, "ABC");
    await button("Add match").click();
    await name.fill("$literal.path"); await dialog.getByLabel("Canonical Extended JSON value").fill("7"); await apply();
    assert.equal(await dialog.getByLabel("Canonical Extended JSON value").getAttribute("aria-invalid"), "true");
    await dialog.getByLabel("Canonical Extended JSON value").fill('{"$numberLong":"9007199254740993"}');
    await dialog.getByText("BSON type · Int64").waitFor(); await apply(); await dialog.waitFor({ state: "hidden" });
    await results.getByText("Draft changed. These results belong to Run 1.").waitFor();
    const changed = await pipeline();
    assert.deepEqual(changed[0].$match.$expr.$and[1].$eq, [{ $getField: { field: { $literal: "$literal.path" }, input: "$$ROOT" } }, { $literal: { $numberLong: "9007199254740993" } }]);
    await tab("Last run").click(); assert.deepEqual(await pipeline(), before);
    await tab("Draft").click(); assert.deepEqual(await pipeline(), changed);
    await button("Edit sort").click(); await dialog.getByLabel("Count order").selectOption("asc"); await apply();
    await button("Edit limit").click(); const cap = dialog.getByLabel("Output group limit");
    await cap.fill("101"); await apply(); assert.equal(await cap.getAttribute("aria-invalid"), "true");
    await cap.fill("1"); await apply(); await run("complete"); await results.getByText("1 group returned · Output limit 1").waitFor();
    assert.deepEqual(await read(), { _id: "ABC", count: { $numberLong: "1" } });
    await button("Edit match").click(); await dialog.getByRole("button", { name: "Remove match" }).click();
    await button("Edit limit").click(); await cap.fill("25"); await apply();
    await button("Edit sort").click(); await dialog.getByLabel("Count order").selectOption("desc"); await apply();
    await tab("activity").click(); await button("Aggregation…").click();
    await results.getByText("Draft changed. These results belong to Run 2.").waitFor();
    assert.equal((await calls()).length, 2);
    const savedDraft = await pipeline(), savedOutput = await read();
    await button("Close activity").click();
    await tab("activity").waitFor({ state: "detached" });
    await tab("Collections").click();
    await button("Open activity collection").waitFor();
    await tab("Aggregation").click();
    await table.waitFor();
    assert.equal(await tab("Aggregation").getAttribute("aria-selected"), "true");
    assert.deepEqual(await pipeline(), savedDraft);
    assert.deepEqual(await read(), savedOutput);
    assert.equal((await calls()).length, 2);
    assert.equal(await page.evaluate(() => window.aggregationFixture.cancellations.length), 0);

    await run("pending"); await heading("Running aggregation…");
    assert.equal(await table.count(), 0); assert.ok(await button("Edit group").isDisabled());
    await button("Cancel").click(); await heading("Cancellation requested…");
    assert.ok(await button("Run pipeline").isDisabled()); assert.ok(await button("Cancel").isDisabled());
    const last = (await calls()).at(-1);
    assert.deepEqual(await page.evaluate(() => window.aggregationFixture.cancellations.at(-1)), { runId: last.runId, sessionId: last.sessionId });
    await finish("cancelled"); await heading("Run cancelled"); assert.equal(await table.count(), 0);
    await run("pending"); await heading("Running aggregation…"); await button("Cancel").click(); await finish("complete");
    await results.getByText(/completed the run before cancellation/).waitFor(); await table.waitFor();
    await run("denied"); await heading("Aggregation permission denied"); await results.getByText(/server code 13/).waitFor(); assert.equal(await table.count(), 0);
    await run("timeout"); await heading("Aggregation timed out"); await results.getByText(/Server code 50/).waitFor();
    await run("lost-cursor"); await heading("Aggregation failed"); await results.getByText(/Server code 43/).waitFor();
    assert.ok(await button("Run pipeline").isEnabled()); assert.equal(await button("Reopen aggregation").count(), 0);
    await settings({ cancelLoss: true }); await run("pending"); await heading("Running aggregation…"); await button("Cancel").click();
    await results.getByText(/cancellation request could not be confirmed/).waitFor(); await finish("complete"); await table.waitFor();
    await settings({ cancelLoss: false });
    await run("empty"); await heading("No groups returned"); await results.getByText("0 groups returned · Output limit 25").waitFor();
    for (const [mode, message] of [["byte_limit", /1 MiB result page is full/], ["document_too_large", /exceeds the 256 KiB/], ["unrepresentable", /represented faithfully/]]) {
      await run(mode); await results.getByText(message).waitFor(); assert.equal(await table.getByRole("row").count(), 3);
      await table.getByRole("button").last().click(); assert.deepEqual(await read(), { _id: "second", count: { $numberLong: "5" } });
    }
    await run("zero-partial"); await heading("Read stopped before the first group"); await results.getByText("Partial result", { exact: true }).waitFor();
    await run("wrong-run"); await results.getByText("The native response does not match the requested aggregation.").waitFor(); assert.equal(await table.count(), 0);
    await run("exact"); await table.getByText("9007199254740993", { exact: true }).waitFor();
    const ordered = await output.textContent();
    assert.ok(ordered.indexOf('"10"') < ordered.indexOf('"2"')); assert.equal((await read()).count.$numberLong, "9007199254740993");

    await run("complete"); await results.getByText("3 groups returned · Output limit 25").waitFor();
    for (const [width, height] of [[1440,900], [1100,760], [760,500], [390,844], [390,700]]) {
      await page.setViewportSize({ width, height });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
      const box = await button("Run pipeline").boundingBox(); assert.ok(box && box.x >= 0 && box.x + box.width <= width && box.y + box.height <= height);
      if (width <= 740) {
        await tab("Stages").click(); await tab("Stages").press("ArrowRight"); assert.ok(await tab("Pipeline").evaluate(n => n === document.activeElement));
        await tab("Pipeline").press("Home");
      }
      await button("Edit limit").click(); await page.keyboard.press("Escape");
      assert.ok(await button("Edit limit").evaluate(n => n === document.activeElement));
      if (width <= 740) await tab("Results").click();
      await table.getByRole("button").first().click(); await page.keyboard.press("End"); assert.equal((await read())._id, "abc");
      await button("View run pipeline").click(); assert.equal(await tab("Last run").getAttribute("aria-selected"), "true");
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await run("pending"); const prior = (await calls()).at(-1);
    await page.evaluate(() => window.advanceEditSession()); await heading("Aggregation session changed");
    assert.ok(await button("Run pipeline").isDisabled()); assert.equal(await table.count(), 0);
    assert.equal(await page.locator(".session-status").getByText(prior.sessionId).count(), 1);
    await button("Reopen aggregation").click(); await heading("Pipeline has not run");
    await finish("complete"); await heading("Pipeline has not run"); assert.equal(await table.count(), 0);
    assert.equal((await pipeline())[0].$group._id.$getField.field.$literal, "tag");
    await run("complete"); await table.waitFor(); assert.notEqual((await calls()).at(-1).sessionId, prior.sessionId);
    await page.evaluate(() => window.advanceEditRevision()); await button("Open activity collection").click(); await button("Aggregation…").click();
    await heading("Pipeline has not run"); assert.equal((await pipeline())[0].$group._id, null); assert.equal(await table.count(), 0);
    await run("stale"); await heading("Aggregation session changed"); await button("Reopen aggregation").click(); await heading("Pipeline has not run");
    await run("pending"); const detached = (await calls()).at(-1);
    await button("other collection").click(); await page.getByRole("heading", { name: "other", exact: true }).waitFor();
    assert.equal(await tab("Aggregation").count(), 0);
    await page.waitForFunction(id => window.aggregationFixture.cancellations.some(c => c.runId === id), detached.runId);
    await button("Aggregation…").click(); await finish("complete"); await heading("Pipeline has not run"); assert.equal(await table.count(), 0);
    const requests = await calls();
    assert.ok(requests.every(r => r.collection === "activity" && /^[0-9a-f-]{36}$/.test(r.runId)));
    assert.equal(requests.length, new Set(requests.map(r => r.runId)).size); assert.equal(await page.evaluate(() => window.edits.sent.length), 0);
    console.log("MongoDB aggregation passed · exact native pipeline and output, staged navigation, cancellation races, finite output, reconnect and five responsive layouts");
  } finally { await page.close(); }
}
