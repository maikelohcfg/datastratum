import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";

const original = "9007199254740993", proposed = "9007199254740995";
const objectId = "000000000000000000000001";

export function editingHost({ original, objectId, saved, grid }) {
  const data = window.edits = { outcome: "applied", observation: "staged", readOnly: false, sent: [], calls: [], connected: true, current: original, sibling: "12.500" };
  let sequence = 0;
  const target = { connectionId: "profile-edit", connectionRevision: 4, environmentLaunched: !saved, sessionId: "collection-1",
    connectionName: "Commerce", environment: "Development", database: "store", schema: "", host: "localhost", port: 27017, engine: "MongoDB", transaction: "Idle" };
  const readPages = new Map(), captures = new Map(), reviews = new Map(), receipts = new Map();
  const gridReviews = new Map();
  const refusals = new Map();
  const profile = { name: target.connectionName, environment: "development", host: target.host, port: target.port, database: target.database,
    username: "fixture_editor", ssh: null, mongo: { authDatabase: null, ca: null }, storage: "session" };
  const token = prefix => prefix + ++sequence;
  function capture(field, doc, value, type, collectionSessionId) {
    const allowed = !data.readOnly && type === "Int64" && field !== "_id" && !field.includes(".") && !field.startsWith("$");
    const response = { captureId: allowed ? token("capture-") : null, collectionSessionId, documentId: doc, field, original: allowed ? value : null, databaseUser: "fixture_editor",
      readOnly: data.readOnly, reason: data.readOnly ? "The current account is read only for this collection." : allowed ? null
        : field === "_id" ? "The document _id is immutable." : "This field has no supported exact Int64 update guard." };
    if (allowed) captures.set(response.captureId, { ...response, sessionId: target.sessionId });
    return response;
  }
  window.isTauri = true;
  window.advanceEditSession = () => { target.sessionId = token("replacement-"); window.dispatchEvent(new Event("focus")); };
  window.advanceEditRevision = () => { target.connectionRevision++; window.advanceEditSession(); };
  window.__TAURI_INTERNALS__ = { async invoke(command, args = {}) {
    data.calls.push({ command, args: structuredClone(args) });
    if (command === "workbench_context") return data.connected ? { state: "connected", target: structuredClone(target) } : { state: "disconnected" };
    if (command === "profiles_list") return [{ id: target.connectionId, revision: target.connectionRevision, credentialAttached: true, fields: profile }];
    if (command === "export_list") return [];
    if (command === "profile_open") return { draftId: token("draft-"), profileId: target.connectionId, revision: target.connectionRevision, fields: profile,
      credentialAttached: true, vaultAvailable: true, credentialPending: false, credentialSessionOverride: false, credentialOutcomeUnconfirmed: false, pinnedFingerprint: null };
    if (command === "profile_disconnect") { if (args.sessionId !== target.sessionId) throw Error("Wrong session"); data.connected = false; return; }
    if (command === "profile_connect") { data.connected = true; target.sessionId = token("reconnected-"); return { state: "connected", target: structuredClone(target) }; }
    if (command === "profile_discard") return;
    if (command === "mongo_close" || command === "shell_ready") return;
    if (command === "mongo_open") {
      const pageId = token("page-");
      const docs = [objectId, "000000000000000000000002"].filter(id => !args.filter || JSON.parse(args.filter.valueEjson).$oid === id);
      readPages.set(pageId, { collection: args.collection, docs, original: data.current, sibling: data.sibling });
      const summaries = docs.map(id => ({ id, preview: "Fixture document", ...(grid ? { identity:JSON.stringify(data.stringIdentity ? id : {$oid:id}), cells: [
        { field: "wide", nativeType: "Int64", display: data.current, editableEjson: JSON.stringify({ $numberLong: data.current }) },
        { field: "amount", nativeType: "Decimal128", display: data.sibling, editableEjson: JSON.stringify({ $numberDecimal: data.sibling }) },
        { field: "enabled", nativeType: "Boolean", display: "true", editableEjson: "true" },
      ] } : {}) }));
      return { sessionId: target.sessionId, generation: args.generation, pageId, data: args.slot === "catalog"
        ? { kind: "catalog", collections: ["activity", "other"], hasMore: false } : { kind: "documents", end: "exhausted", documents: summaries } };
    }
    const page = readPages.get(args.pageId);
    if (command === "mongo_inspect") {
      const descriptors = [{ name: "_id", nativeType: "ObjectId" }, { name: "wide", nativeType: "Int64" }, { name: "amount", nativeType: "Decimal128" }, { name: "literal", nativeType: "Document" }, { name: "dots.field", nativeType: "Int64" }];
      const earlier=Array.from({length:data.earlierFields ?? 0},(_,i)=>["wide_"+i,{$numberLong:String(i)}]);
      descriptors.splice(1,0,...earlier.map(([name])=>({name,nativeType:"Int64"})));
      const fieldOffset=args.fieldOffset ?? 0;
      return { pageId: args.pageId, index: args.index, fieldOffset, fieldCount: descriptors.length, fields: descriptors.slice(fieldOffset,fieldOffset+100), canonicalExtendedJson: JSON.stringify({
        _id: { $oid: page.docs[args.index] }, ...Object.fromEntries(earlier), wide: { $numberLong: page.original }, amount: { $numberDecimal: page.sibling }, literal: { $numberLong: "7" }, "dots.field": { $numberLong: "12" },
      }) };
    }
    if (command === "mongo_edit_field") {
      const result = capture(args.field, page.docs[args.index], page.original, ["wide", "dots.field"].includes(args.field) ? "Int64" : "Document", "read-" + args.generation);
      if (data.delayCapture && args.field === "wide") await new Promise(resolve => { data.releaseCapture = resolve; });
      return result;
    }
    if (command === "mongo_grid_stage" && grid) {
      const change = args.change;
      if (!page || args.sessionId !== target.sessionId || change.kind !== "update") throw Error("Invalid grid review request");
      const review = { reviewId: token("grid-review-"), target: structuredClone(target), collection: page.collection, items: [{
        kind: "update", identity: page.docs[change.index], differences: change.fields.map(field => ({ field: field.field,
          original: field.field === "wide" ? JSON.stringify({ $numberLong: page.original }) : JSON.stringify({ $numberDecimal: page.sibling }),
          proposed: field.valueEjson,
        })),
      }] };
      gridReviews.set(review.reviewId, review);
      return review;
    }
    if (command === "mongo_grid_apply" && grid) {
      const review = gridReviews.get(args.reviewId);
      if (!review || args.sessionId !== target.sessionId) throw Error("Invalid grid apply request");
      return { reviewId: review.reviewId, results: [{ identity: review.items[0].identity, status: "applied", code: null }] };
    }
    if (command === "mongo_grid_discard" && grid) { gridReviews.delete(args.reviewId); return; }
    if (command === "mongo_edit_stage") {
      const c = captures.get(args.captureId);
      if (!c || args.sessionId !== c.sessionId) throw { kind: "stale", message: "The capture changed." };
      const review = { reviewId: token("review-"), target: structuredClone(target), collectionSessionId: c.collectionSessionId, collection: "activity", documentId: c.documentId,
        field: c.field, original: c.original, proposed: args.value, databaseUser: c.databaseUser };
      reviews.set(review.reviewId, review);
      return structuredClone(review);
    }
    if (command === "mongo_edit_discard") { if (!receipts.has(args.reviewId)) reviews.delete(args.reviewId); return; }
    const r = reviews.get(args.reviewId);
    if (command === "mongo_edit_apply") {
      if (!r || r.target.sessionId !== args.sessionId || args.sessionId !== target.sessionId) throw { kind: "stale", message: "The session changed." };
      if (receipts.has(args.reviewId)) throw Error("The browser repeated a write");
      if (data.outcome.startsWith("not_dispatched")) {
        const reason = { kind: "not_dispatched", code: null, message: "The local document operation journal is unavailable." };
        refusals.set(args.reviewId, reason);
        if (data.outcome === "not_dispatched") throw reason;
        throw Error("Lost native response");
      }
      data.sent.push({ reviewId: r.reviewId, original: r.original, proposed: r.proposed });
      if (data.delayApply) await new Promise(resolve => { data.releaseApply = resolve; });
      const status = data.outcome === "dropped" ? "applied" : data.outcome;
      if (status === "applied") data.current = r.proposed;
      if (status === "conflict") data.current = "9007199254741011";
      if (status === "denied") data.readOnly = true;
      const receipt = { reviewId: r.reviewId, status, code: status === "denied" ? 13 : status === "unknown" ? data.writeConcernCode ?? null : null, observation: status === "conflict"
        ? { sessionId: args.sessionId, kind: "value", nativeType: "Int64", value: data.current } : null };
      receipts.set(r.reviewId, receipt);
      if (data.outcome === "dropped" || data.dropUnknown) throw Error("Lost native response");
      return receipt;
    }
    if (command === "mongo_edit_receipt") {
      if (args.sessionId !== target.sessionId) throw { kind: "stale", message: "Wrong recovery session." };
      if (refusals.has(args.reviewId)) {
        if (data.outcome === "not_dispatched_late" && !data.firstRefusalLookup) { data.firstRefusalLookup = true; throw Error("Lost receipt reply"); }
        throw refusals.get(args.reviewId);
      }
      if (data.loseOriginalReceipt && r.target.sessionId === target.sessionId) throw Error("Lost receipt reply");
      return receipts.get(args.reviewId) ?? null;
    }
    if (command === "mongo_edit_rebase") return capture(r.field, r.documentId, data.current, "Int64", r.collectionSessionId);
    if (command === "mongo_edit_verify") {
      if (args.sessionId !== target.sessionId) throw { kind: "stale", message: "Wrong verification session." };
      const mode = data.observation, kind = ["missing_document", "missing_field", "unavailable"].includes(mode) ? mode : "value";
      return { sessionId: mode === "old-session" ? r.target.sessionId : mode === "old-lease" ? r.collectionSessionId : token("fresh-read-"), kind, nativeType: kind === "value" ? mode === "over-budget" ? "Document" : "Int64" : null,
        value: kind === "value" && mode !== "over-budget" ? mode === "original" ? r.original : mode === "staged" ? r.proposed : "9007199254740999" : null };
    }
    throw Error("Unexpected edit fixture command " + command);
  } };
}

export async function verifyMongoEditing(browser, origin, watch) {
  async function pageFor({ width = 1440, readOnly = false, saved = false, grid = false } = {}) {
    const page = await browser.newPage({ viewport: { width, height: width === 390 ? 700 : 900 } });
    watch(page);
    await page.addInitScript(editingHost, { original, objectId, saved, grid });
    await page.goto(origin);
    await page.evaluate(v => { window.edits.readOnly = v; }, readOnly);
    await page.getByRole("button", { name: "Open activity collection" }).click();
    if (grid) await page.getByRole("option", { name: /Document 2,/ }).click();
    else if (width <= 800) await page.getByRole("option", { name: /Document 1,/ }).click();
    const button = name => page.getByRole("button", { name, exact: true });
    const heading = name => page.getByRole("heading", { name, exact: true });
    const input = page.getByRole("textbox", { name: "New Int64 value" });
    async function start() { await button("Select field wide").click(); await button("Edit field…").click(); await input.waitFor(); }
    async function stage(value = proposed) { await input.fill(value); await button("Stage change").click(); await button("Review change").waitFor(); }
    async function review() { await button("Review change").click(); await heading("Review field change").waitFor(); }
    const count = () => page.evaluate(() => window.edits.sent.length);
    const settings = patch => page.evaluate(value => Object.assign(window.edits, value), patch);
    return { page, button, heading, input, start, stage, review, count, settings };
  }
  for (const [width,earlierFields,stringIdentity] of [[760,0,false],[1440,100,false],[1440,0,true]]) {
    const { page, button, start, stage, review, count, settings } = await pageFor({width,grid:true});
    try {
      await start(); await stage(); await review();
      await button("Apply change").click();
      await settings({stringIdentity,earlierFields});
      const inspections=()=>page.evaluate(()=>window.edits.calls.filter(c=>c.command==="mongo_inspect").length);
      const before=await inspections();
      await button("Reload document").click();
      const details = page.getByRole("region",{name:"Document details"});
      if (stringIdentity) {
        // An identically displayed string is a different BSON identity from an ObjectId.
        await page.getByRole("option",{name:/Document 2,/}).waitFor({state:"detached"});
        await page.getByRole("option",{name:/Document 1,/}).waitFor();
        await page.waitForFunction(()=>window.edits.calls.findLastIndex(c=>c.command==="mongo_edit_field" && c.args.field==="_id")
          > window.edits.calls.findLastIndex(c=>c.command==="mongo_open"));
        assert.equal(await details.count(),0);
        assert.equal(await inspections(),before);
      } else {
        await details.getByText("000000000000000000000002",{exact:true}).waitFor();
        await details.getByText(proposed,{exact:true}).waitFor();
        assert.ok(await button("Select field wide").evaluate(b => b === document.activeElement && b.getAttribute("aria-pressed") === "true"));
        assert.equal(await inspections()-before,earlierFields ? 2 : 1);
        assert.ok(await page.evaluate(()=>!window.edits.calls.some(c=>c.command==="mongo_edit_field" && c.args.field.startsWith("wide_"))));
      }
      assert.equal(await count(),1);
      assert.equal(await page.evaluate(() => window.edits.calls.filter(c=>c.command==="mongo_edit_stage").length),1);
    } finally { await page.close(); }
  }
  {
    const { page, button, heading, input, start, stage, review, count, settings } = await pageFor();
    const field = button("Select field wide");
    await field.focus(); await field.press("ArrowDown");
    assert.equal(await button("Select field amount").getAttribute("aria-pressed"), "true");
    assert.ok(await button("Edit field…").isDisabled());
    await button("Select field dots.field").click(); await page.getByText("This field has no supported exact Int64 update guard.").waitFor();
    assert.ok(await button("Edit field…").isDisabled());
    await settings({ delayCapture: true }); await field.click();
    await page.waitForFunction(() => typeof window.edits.releaseCapture === "function");
    await button("Select field _id").click(); await page.getByText("The document _id is immutable.").waitFor();
    await page.evaluate(() => { window.edits.delayCapture = false; window.edits.releaseCapture(); });
    assert.ok(await button("Edit field…").isDisabled());
    await start();
    assert.equal(await input.inputValue(), original); assert.ok(await input.evaluate(el => el === document.activeElement));
    for (const value of [original, "1e5", "-0", "05", "9223372036854775808", "-9223372036854775809"]) {
      await input.fill(value); assert.ok(await button("Stage change").isDisabled());
    }
    for (const value of ["9223372036854775807", "-9223372036854775808"]) {
      await input.fill(value); assert.ok(await button("Stage change").isEnabled());
    }
    await input.press("Escape"); await page.getByRole("dialog", { name: "Discard input?" }).waitFor(); await button("Keep editing").click();
    await stage();
    assert.equal(await count(), 0);
    await page.getByRole("tab", { name: "Canonical Extended JSON" }).click();
    const before = JSON.parse(await page.locator("#canonical").innerText());
    assert.equal(before.wide.$numberLong, original); assert.equal(before.amount.$numberDecimal, "12.500"); assert.deepEqual(before.literal, { $numberLong:"7" });
    await page.getByRole("tab", { name: "Fields", exact: true }).click();
    await page.getByRole("option", { name: /Document 2,/ }).click();
    await page.getByRole("dialog", { name: "Leave this staged edit?" }).waitFor(); await button("Keep editing").click();
    await button("Refresh").last().click(); await button("Keep editing").click();
    await review();
    for (const item of [original, proposed, "fixture_editor", "read-1", "12.500", '{"$numberLong":"7"}']) {
      await page.locator(".me-flow").getByText(item, { exact: true }).waitFor();
    }
    await button("Edit staged value").click(); await stage("9007199254740997"); await review();
    await settings({ outcome: "dropped", delayApply: true, sibling: "13.750" });
    await button("Apply change").click(); await heading("Applying change…").waitFor();
    assert.equal(await button("Apply change").count(), 0);
    await page.waitForFunction(() => typeof window.edits.releaseApply === "function");
    await page.evaluate(() => window.edits.releaseApply());
    await heading("Change applied").waitFor(); assert.equal(await count(), 1);
    await button("Reload document").click(); await page.getByRole("tab", { name: "Canonical Extended JSON" }).click();
    const after = JSON.parse(await page.locator("#canonical").innerText());
    assert.equal(after.wide.$numberLong, "9007199254740997"); assert.equal(after.amount.$numberDecimal, "13.750"); assert.deepEqual(after.literal, before.literal);
    await page.close();
  }
  {
    const { page, button, heading, input, start, stage, review, count, settings } = await pageFor({ width: 390 });
    await start(); await stage();
    await button("Back to documents").click();
    await page.getByRole("option", { name: /Document 1,/ }).waitFor();
    assert.equal(await count(), 0);
    await review(); await settings({ outcome: "conflict" });
    const bounds = await page.locator(".me-actions").boundingBox(); assert.ok(bounds.y >= 0 && bounds.y + bounds.height <= 700);
    await button("Apply change").click(); await heading("Field changed").waitFor(); await page.locator(".me-cell").getByText("9007199254741011", { exact: true }).waitFor();
    assert.equal(await button("Apply change").count(), 0);
    await button("Reload and edit").click(); assert.equal(await input.inputValue(), proposed);
    await page.locator(".me-cell").getByText("9007199254741011", { exact: true }).waitFor();
    await stage(); await review(); assert.equal(await count(), 1);
    await settings({ outcome: "denied" }); await button("Apply change").click();
    await heading("Update permission denied").waitFor(); await page.getByText(/server code 13/).waitFor();
    await button("Discard…").click(); await button("Discard change").click(); assert.ok(await button("Edit field…").isDisabled());
    await page.getByText("The current account is read only for this collection.").waitFor(); assert.equal(await count(), 2);
    await page.close();
  }
  {
    const { page, button, heading, start, stage, review, count, settings } = await pageFor();
    await start(); await stage(); await review(); await settings({ outcome: "unknown", dropUnknown: true });
    await button("Apply change").click(); await heading("Write outcome unknown").waitFor();
    for (const [index, [kind, expected]] of [
      ["unavailable", /could not verify this target/], ["old-lease", /could not verify this target/], ["original", /matched the original value/], ["staged", /matched the staged value/],
      ["different", /different value or BSON type/], ["over-budget", /Document value exceeded the display limit/],
      ["missing_field", /field was absent/], ["missing_document", /document was absent/],
    ].entries()) {
      await settings({ observation: kind }); await button(index ? "Verify again" : "Verify on fresh session").click();
      await page.getByRole("status").filter({ hasText: expected }).waitFor();
      assert.equal(await count(), 1); assert.equal(await button("Apply change").count(), 0);
      if (kind === "over-budget") await page.locator(".me-cell").getByText("Value exceeds the display limit", { exact: true }).waitFor();
    }
    await button("Start fresh read").click(); await page.getByText("Earlier write outcome unknown").waitFor();
    await button("View attempt").click(); await heading("Write outcome unknown").waitFor(); assert.equal(await count(), 1);
    await page.close();
  }
  {
    const { page, button, heading, start, stage, review, count, settings } = await pageFor({ saved: true });
    await start(); await stage(); await review(); await settings({ outcome: "unknown", writeConcernCode: 64 });
    await button("Apply change").click(); await heading("Write outcome unknown").waitFor();
    await page.getByText("MongoDB could not confirm the write concern (code 64). The reviewed attempt is locked.", { exact: true }).waitFor();
    await button("Open profile Commerce").click(); const sheet = page.getByRole("dialog", { name: "Edit connection" });
    await sheet.getByRole("button", { name: "Disconnect", exact: true }).click(); await sheet.getByRole("button", { name: "Connect", exact: true }).click();
    await sheet.waitFor({ state: "hidden" });
    await button("Open activity collection").click();
    await button("View attempt").waitFor();
    await button("Select field wide").click();
    assert.ok(await button("Edit field…").isDisabled(), "Reconnecting must not bypass verification through the Int64 inspector");
    assert.ok(await button("Insert document…").isDisabled());
    await button("View attempt").click(); await heading("Write outcome unknown").waitFor();
    await button("Verify on fresh session").click(); await page.getByRole("status").filter({ hasText: /matched the staged value/ }).waitFor();
    const calls = await page.evaluate(() => window.edits.calls.filter(c => ["mongo_edit_receipt", "mongo_edit_verify"].includes(c.command)));
    assert.ok(calls.length >= 2 && calls.slice(-2).every(c => c.args.sessionId.startsWith("reconnected-")));
    assert.equal(await count(), 1);
    await page.evaluate(() => window.advanceEditRevision()); await button("Open activity collection").click();
    await button("Select field wide").waitFor(); assert.equal(await button("View attempt").count(), 0);
    await page.close();
  }
  {
    const { page, button, heading, start, stage, review, count } = await pageFor();
    await start(); await stage(); await review(); await page.evaluate(() => window.advanceEditSession());
    await heading("Collection session changed").waitFor(); assert.equal(await button("Apply change").count(), 0);
    await button("Reopen collection").click(); await page.getByRole("dialog").getByRole("button", { name: "Reopen collection" }).click();
    await button("Select field wide").waitFor(); assert.equal(await count(), 0);
    await page.close();
  }
  for (const outcome of ["not_dispatched", "not_dispatched_lookup", "not_dispatched_late"]) {
    const { page, button, heading, start, stage, review, count, settings } = await pageFor();
    await start(); await stage(); await review(); await settings({ outcome }); await button("Apply change").click();
    if (outcome === "not_dispatched_late") { await heading("Write outcome unknown").waitFor(); await button("Verify on fresh session").click(); }
    await heading("Update not sent").waitFor(); await page.getByText("The local document operation journal is unavailable.").waitFor();
    assert.equal(await button("Apply change").count(), 0); assert.equal(await button("Verify on fresh session").count(), 0); assert.equal(await count(), 0);
    await button("Start fresh read").click(); await start(); await stage(); await review(); assert.equal(await count(), 0);
    assert.equal(await page.evaluate(() => window.edits.calls.filter(c => c.command === "mongo_edit_verify").length), 0);
    assert.equal(await page.evaluate(() => window.edits.calls.filter(c => c.command === "mongo_edit_receipt").length),
      outcome === "not_dispatched" ? 0 : outcome === "not_dispatched_lookup" ? 1 : 2);
    await page.close();
  }
  {
    const { page, button, heading, start, stage, review, count, settings } = await pageFor({ saved: true });
    await start(); await stage(); await review(); await settings({ outcome: "dropped", loseOriginalReceipt: true }); await button("Apply change").click();
    await heading("Write outcome unknown").waitFor(); await button("Open profile Commerce").click();
    const sheet = page.getByRole("dialog", { name: "Edit connection" });
    await sheet.getByRole("button", { name: "Disconnect", exact: true }).click(); await sheet.getByRole("button", { name: "Connect", exact: true }).click();
    await sheet.waitFor({ state: "hidden" }); await button("Open activity collection").click(); await button("View attempt").click();
    await button("Verify on fresh session").click(); await heading("Change applied").waitFor();
    assert.equal(await count(), 1); assert.equal(await page.evaluate(() => window.edits.calls.filter(c => c.command === "mongo_edit_verify").length), 0);
    await page.close();
  }
  {
    const { page, button, count } = await pageFor({ readOnly: true });
    await button("Select field wide").click(); await page.getByText("The current account is read only for this collection.").waitFor();
    assert.ok(await button("Edit field…").isDisabled()); assert.equal(await count(), 0); await page.close();
  }
  await verifyMongoGridDrafts(browser, origin, watch);
  console.log("MongoDB editing passed · exact Int64, grid draft recovery, staged navigation, conflicts, authorization, stale sessions and independent verification");
}

async function verifyMongoGridDrafts(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  try {
    await page.addInitScript(editingHost, { original, objectId, grid: true });
    await page.goto(origin);
    const button = name => page.getByRole("button", { name, exact: true });
    const calls = command => page.evaluate(key => window.edits.calls.filter(call => call.command === key).map(call => call.args), command);
    await button("Open activity collection").click();
    await page.getByText("Field editing", { exact: true }).waitFor();
    await page.setViewportSize({ width: 760, height: 500 });
    await assertVisibleRows(page.locator(".mg-list-scroll:visible"), { rows: ".mongo-data-grid .nosql-record-row:not(.mongo-data-title)",
      header: ".mongo-data-title", minimum: 2 });
    await page.setViewportSize({ width: 1440, height: 900 });
    const wide = page.getByRole("textbox", { name: "wide Int64", exact: true });
    const wideCell = row => button("Document " + row + " wide " + original);
    const amountCell = button("Document 1 amount 12.500");
    const discard = page.getByRole("dialog", { name: "Discard grid edits?" });
    await wideCell(1).press("F2");
    await wide.fill("9223372036854775808");
    await amountCell.dblclick();
    assert.equal(await wide.inputValue(), "9223372036854775808");
    assert.equal(await page.getByRole("textbox", { name: "amount Decimal128" }).count(), 0);
    await wide.press("Tab");
    await page.getByText("Enter a valid Int64 integer.", { exact: true }).waitFor();
    assert.equal(await wide.getAttribute("aria-invalid"), "true");
    assert.ok(await button("Stage").evaluate(element => element === document.activeElement));
    assert.equal(await wide.inputValue(), "9223372036854775808");
    assert.equal((await calls("mongo_grid_stage")).length, 0);
    assert.equal((await calls("mongo_grid_apply")).length, 0);
    await wide.press("Shift+Tab");
    assert.ok(await wide.evaluate(element => element !== document.activeElement));
    await button("Cancel edit").press("Enter");
    await wide.waitFor({ state: "hidden" });
    assert.ok(await wideCell(1).evaluate(element => element === document.activeElement));
    assert.equal(await button("Save Document 1").count(), 0);

    await wideCell(1).press("F2");
    await wide.fill("");
    await wide.pressSequentially(proposed);
    await page.getByRole("tab", { name: "Collections", exact: true }).click();
    await wide.waitFor({ state: "hidden" });
    await page.getByRole("tab", { name: "activity", exact: true }).click();
    assert.equal(await wide.inputValue(), proposed);
    const before = (await calls("mongo_open")).length;
    await page.locator(".mg-tools #refresh").click();
    await discard.getByRole("button", { name: "Keep editing" }).press("Enter");
    assert.equal((await calls("mongo_open")).length, before);
    assert.equal(await wide.inputValue(), proposed);
    await wide.press("Tab");
    const amount = page.getByRole("textbox", { name: "amount Decimal128" });
    assert.equal(await amount.inputValue(), "12.500");
    await amount.press("Escape");
    assert.ok(await amountCell.evaluate(element => element === document.activeElement));
    await wideCell(2).press("F2");
    await wide.fill("9007199254741001");
    await button("Stage").click();
    await button("Save Document 1").click();
    const review = page.getByRole("dialog", { name: "Review document change" });
    await review.waitFor();
    assert.deepEqual((await calls("mongo_grid_stage")).at(-1).change, { kind: "update", index: 0,
      fields: [{ field: "wide", valueEjson: '{"$numberLong":"9007199254740995"}' }] });
    assert.equal((await calls("mongo_grid_apply")).length, 0);
    await review.getByRole("button", { name: "Apply change" }).click();
    await button("Close and refresh").click();
    await discard.getByRole("button", { name: "Keep editing" }).click();
    assert.equal(await button("Save Document 1").count(), 0);
    assert.ok(await button("Save Document 2").isEnabled());
    assert.equal((await calls("mongo_grid_apply")).length, 1);

    await button("other collection").click();
    await discard.getByRole("button", { name: "Discard and continue" }).click();
    await page.getByRole("heading", { name: "other", exact: true }).waitFor();
    assert.equal(await button("Save Document 2").count(), 0);
  } finally { await page.close(); }
}
