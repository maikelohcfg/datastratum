import assert from "node:assert/strict";
import { browserHost } from "./browser-ux-fixture.mjs";

const button = (parent, name) => parent.getByRole("button", { name, exact: true });
const dialog = (page, name) => page.getByRole("dialog", { name, exact: true });
const calls = (page, command) => page.evaluate(cmd => window.shopBrowser.calls.filter(c => c.command === cmd).map(c => c.args), command);
const bytes = value => [...new TextEncoder().encode(value)];

async function filters(page) {
  const filter = dialog(page, "Filter documents");
  const value = filter.getByLabel("Value", { exact: true });
  const kind = filter.getByLabel("BSON type");
  const field = filter.getByLabel("Top-level field");
  const pick = filter.getByLabel("Choose a field on this page");
  const open = () => button(page, "Filter…").click();
  const clear = key => button(page, "Remove filter " + key).click();
  const last = async () => (await calls(page, "mongo_open")).at(-1);
  await button(page.locator("#window-explorer"), "orders").click();
  await page.getByRole("grid", { name: "Document fields" }).waitFor();
  await open();
  const count = (await calls(page, "mongo_open")).length;
  await field.fill("status");
  await page.keyboard.down("Enter");
  assert.equal(await value.evaluate(el => el === document.activeElement), true);
  await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  assert.equal((await calls(page, "mongo_open")).length, count);
  await value.fill("paid");
  assert.equal(await kind.inputValue(), "String");
  assert.equal((await calls(page, "mongo_open")).length, count);
  await value.press("Enter");
  await filter.waitFor({ state: "hidden" });
  assert.deepEqual((await last()).filter, { field: "status", valueEjson: '"paid"' });
  await clear("status");
  await open();
  await pick.selectOption("qty");
  assert.equal(await kind.inputValue(), "String", "mixed BSON types must not become numbers");
  await pick.selectOption("customer");
  assert.equal(await kind.inputValue(), "Int64");
  await value.fill("9223372036854775808");
  assert.equal(await button(filter, "Apply filter").isDisabled(), true);
  await value.fill("9007199254740993");
  await button(filter, "Extended JSON").click();
  assert.equal(await filter.getByLabel("Canonical Extended JSON value").inputValue(), '{"$numberLong":"9007199254740993"}');
  await button(filter, "Simple").click();
  assert.equal(await value.inputValue(), "9007199254740993");
  await button(filter, "Apply filter").click();
  await button(page, "Edit filter customer").click();
  assert.equal(await value.inputValue(), "9007199254740993");
  await button(filter, "Cancel").click();
  assert.equal((await last()).filter.valueEjson, '{"$numberLong":"9007199254740993"}');
  await clear("customer");
  await page.setViewportSize({ width: 760, height: 500 });
  await open();
  await pick.selectOption("order");
  assert.equal(await kind.inputValue(), "Int32");
  await filter.getByLabel("Comparison").selectOption("between");
  await filter.getByLabel("Lower value, inclusive").fill("421810");
  await filter.getByLabel("Upper value, inclusive").fill("421819");
  assert.equal(await filter.evaluate(el => el.clientWidth >= el.scrollWidth && el.getBoundingClientRect().bottom <= innerHeight), true);
  await button(filter, "Apply filter").click();
  await button(page, "Remove filter order").waitFor();
  assert.equal((await last()).filter.valueEjson, '{"$numberInt":"421810"}');
  assert.equal((await last()).query.comparison.upperEjson, '{"$numberInt":"421819"}');
  await clear("order");
  await open();
  await field.fill("shippedAt");
  await kind.selectOption("Date");
  await value.fill("2026-02-29");
  assert(await button(filter, "Apply filter").isDisabled());
  await value.fill("2026-10-31");
  await button(filter, "Extended JSON").click();
  const json = filter.getByLabel("Canonical Extended JSON value");
  assert.deepEqual(JSON.parse(await json.inputValue()), { $date: { $numberLong: String(Date.UTC(2026,9,31)) } });
  await button(filter, "Simple").click();
  assert.equal(await value.inputValue(), "2026-10-31T00:00:00.000Z");
  await value.fill("9223372036854775807");
  await button(filter, "Extended JSON").click();
  assert.equal(await json.inputValue(), '{"$date":{"$numberLong":"9223372036854775807"}}');
  await button(filter, "Simple").click();
  assert.equal(await value.inputValue(), "9223372036854775807");
  await button(filter, "Extended JSON").click();
  await json.fill(" true ");
  await button(filter, "Simple").click();
  assert.equal(await kind.inputValue(), "Boolean");
  assert.equal(await value.inputValue(), "true");
  await button(filter, "Extended JSON").click();
  await field.fill("carrier");
  await json.fill('"A\\r\\nB"');
  await button(filter, "Simple").click();
  await filter.getByText(/Keep Extended JSON/).waitFor();
  await button(filter, "Apply filter").click();
  await button(page, "Edit filter carrier").click();
  assert.equal(await json.inputValue(), '"A\\r\\nB"');
  await button(filter, "Cancel").click();
  await clear("carrier");

  await button(page, "Find _id…").click();
  const find = dialog(page, "Select document by _id");
  await find.getByLabel("Value", { exact: true }).fill("65E8B91E7F5A821C29421810");
  await page.keyboard.press("Enter");
  await find.waitFor({ state: "hidden" });
  assert.equal((await last()).filter.valueEjson, '{"$oid":"65e8b91e7f5a821c29421810"}');
  assert.equal((await last()).query.comparison.kind, "identity");
  await clear("_id");
  await page.setViewportSize({ width: 1366, height: 768 });
  await button(page, "Inspect document").click();
  await page.getByText("Show full value", { exact: true }).first().click();
  await page.locator(".mg-large pre").filter({ hasText: "long value end" }).waitFor();
}

async function insertDocument(page) {
  await button(page, "Insert document…").click();
  const form = dialog(page, "Insert document");
  const review = button(form, "Review insert");
  await form.getByLabel("Field name 1").fill("code");
  await form.getByLabel("Value 1").fill("9007199254740993");
  await form.getByLabel("BSON type 1").selectOption("Int64");
  assert.equal(await form.getByLabel("Value 1").inputValue(), "9007199254740993");
  await button(form, "Add field").click();
  assert.equal(await form.getByLabel("Field name 2").evaluate(el => el === document.activeElement), true);
  await form.getByLabel("Field name 2").fill("code");
  assert.ok(await review.isDisabled());
  await form.getByText(/already in use/).waitFor();
  await form.getByLabel("Field name 2").fill("details.status");
  assert.ok(await review.isDisabled());
  await form.getByLabel("Field name 2").fill("status");
  await form.getByLabel("Value 2").fill("received");
  await button(form, "Add field").click();
  await form.getByLabel("Field name 3").fill("shippedAt");
  await form.getByLabel("BSON type 3").selectOption("Date");
  await form.getByLabel("Value 3").fill("2026-02-29");
  assert.ok(await review.isDisabled());
  await form.getByLabel("Value 3").fill("2026-10-31T12:34:56.789Z");
  const doubles = [["1", "1.0"], ["1.00", "1.0"], ["0.50", "0.5"], ["1e2", "100.0"], ["-0", "-0.0"]];
  for (const [index, [raw]] of doubles.entries()) {
    await button(form, "Add field").click();
    await form.getByLabel("Field name " + (index + 4)).fill(["cost", "cost ", "rate", "tax", "balance"][index]);
    await form.getByLabel("BSON type " + (index + 4)).selectOption("Double");
    const value = form.getByLabel("Value " + (index + 4));
    if (!index) {
      await value.fill("9007199254740993");
      assert.ok(await review.isDisabled(), "Refuse to round an operator's Double");
    }
    await value.fill(raw);
  }
  assert.equal((await calls(page, "mongo_grid_stage")).length, 0);
  await review.click();
  await page.locator(".nosql-review-items").getByText('"cost\\u0020"', { exact: true }).waitFor();
  await button(page, "Cancel review").click();
  assert.deepEqual((await calls(page, "mongo_grid_stage")).at(-1).change.fields, [
    { field: "code", valueEjson: '{"$numberLong":"9007199254740993"}' },
    { field: "status", valueEjson: '"received"' },
    { field: "shippedAt", valueEjson: JSON.stringify({ $date: { $numberLong: String(Date.UTC(2026,9,31,12,34,56,789)) } }) },
    ...doubles.map(([, raw], index) => ({ field: ["cost", "cost ", "rate", "tax", "balance"][index],
      valueEjson: JSON.stringify({ $numberDouble: raw }) })),
  ]);
  assert.equal((await calls(page, "mongo_grid_apply")).length, 0);
}

async function sparseSearch(page) {
  const search = page.getByRole("searchbox", { name:"Key name contains" });
  const scanned = () => page.evaluate(() => window.shopBrowser.sparse.batch);
  const find = async scenario => {
    const before = (await calls(page,"key_scan_start")).length;
    await page.evaluate(s => { window.shopBrowser.sparse = s; }, scenario);
    await search.fill("pickup");
    assert.equal((await calls(page,"key_scan_start")).length, before);
    await search.press("Enter");
    await page.waitForFunction(n => window.shopBrowser.calls.filter(c=>c.command==="key_scan_start").length>n, before);
  };
  const name = "shop:shipping:next-pickup";
  const key = button(page,"Edit value for key " + name);
  await find({found:4});
  await key.waitFor();
  assert.equal(await scanned(),4);
  assert.equal((await calls(page,"key_inspect")).length,0);
  assert.equal(await page.evaluate(()=>document.activeElement?.getAttribute("data-key-index")), "0");
  await page.keyboard.press("F2");
  const replacement = page.locator(".ks-replacement");
  await replacement.waitFor();
  assert.equal(await replacement.inputValue(),"Monday, 08:30");
  await replacement.fill("Tuesday, 08:30");
  await replacement.press("Control+Enter");
  await button(page, "Apply change").waitFor();
  await page.keyboard.press("Escape");
  await replacement.waitFor();
  assert.equal(await replacement.inputValue(),"Tuesday, 08:30");
  await button(page, "Cancel").click();
  await page.locator(".ks-pane").waitFor({ state:"hidden" });
  assert.equal((await calls(page,"key_edit_discard")).length,1);
  assert.equal((await calls(page,"key_edit_apply")).length,0);
  if (await button(page, "Back to keys").isVisible()) await button(page, "Back to keys").click();
  await find({found:23});
  await page.getByText("No matches yet",{exact:true}).waitFor();
  assert.equal(await scanned(),20);
  const more = button(page,"Search more");
  await more.click();
  await key.waitFor();
  assert.equal(await scanned(),23);
  const first = (await calls(page,"key_scan_start")).at(-1);
  assert.deepEqual(first.query.pattern, bytes("*pickup*"));
  assert.equal((await calls(page,"key_scan_next")).at(-1).generation,first.generation);
  await find({pause:2,found:5});
  await page.waitForFunction(()=>!!window.shopBrowser.resumeScan);
  await button(page,"Stop search").click();
  await page.getByText("Stopping after this batch").waitFor();
  await page.evaluate(()=>window.shopBrowser.resumeScan());
  await more.waitFor();
  assert.equal(await scanned(),2);
  await more.click();
  await key.waitFor();
  assert.equal(await scanned(),5);
  await find({end:3});
  await page.getByText("No matching keys",{exact:true}).waitFor();
  assert.equal(await scanned(),3);
  assert.ok(await more.isDisabled());
  await find({wrong:2});
  await page.getByText("Key scan failed",{exact:true}).waitFor();
  assert.equal(await scanned(),2);
  assert.ok(await more.isDisabled());
  await find({pause:1,found:2});
  await page.waitForFunction(()=>!!window.shopBrowser.resumeScan);
  await page.evaluate(()=>{window.dispatchEvent(new Event("blur")); window.shopBrowser.resumeScan();});
  await more.waitFor();
  assert.equal(await scanned(),1);
  await page.evaluate(()=>delete window.shopBrowser.sparse);
  await button(page,"Remove MATCH filter").click();
  await key.waitFor();
}

async function keySearch(page) {
  await button(page.locator("#window-explorer"), "Browse keys").click();
  await button(page, "Find exact…").click();
  const find = dialog(page, "Find exact key"), name = "shop:shipping:next-pickup";
  const value = find.getByLabel("Key name");
  const encoding = find.getByLabel("Encoding");
  await value.fill(name);
  await encoding.selectOption("Base64");
  assert.equal(await value.inputValue(), Buffer.from(name).toString("base64"));
  await encoding.selectOption("Hex");
  await value.fill("ff 00 9");
  assert.ok(await button(find, "Find key").isDisabled());
  await value.fill("ff 00 90");
  assert.equal(await encoding.evaluate(el => el.options[0].disabled),true, await encoding.evaluate(el=>el.outerHTML));
  await value.fill("63 61 66 c3 a9");
  await encoding.selectOption("UTF-8");
  assert.equal(await value.inputValue(), "café");
  await value.fill(name);
  assert.equal((await calls(page,"key_scan_start")).length, 1);
  await value.press("Enter");
  await button(page, "Edit exact lookup").click();
  assert.equal(await encoding.inputValue(), "UTF-8");
  assert.equal(await value.inputValue(), name);
  assert.deepEqual((await calls(page, "key_scan_start")).at(-1).query.exact, bytes(name));
  await button(find, "Cancel").click();
  await button(page, "Filter…").click();
  const glob = dialog(page, "Filter key names");
  await glob.getByLabel("Name pattern").fill("shop:shipping:*");
  await button(glob, "Apply filter").click();
  await button(page, "Remove MATCH filter").click();
  await sparseSearch(page);
  await button(page, "Add string key…").click();
  const create = dialog(page, "Insert string key");
  await create.getByLabel("Key name", { exact:true }).fill("café");
  await create.getByLabel("Key encoding").selectOption("Hex");
  await create.getByLabel("Value encoding").selectOption("Hex");
  await create.getByRole("textbox", { name:"Value", exact:true }).fill("FF 00 90");
  await create.getByLabel("Value encoding").selectOption("Base64");
  await create.getByRole("textbox", { name:"Value", exact:true }).press("Control+Enter");
  await button(page, "Cancel review").click();
  assert.deepEqual((await calls(page, "key_grid_stage")).at(-1).change, {kind:"insert_string", key:bytes("café"), value:[255,0,144]});
  assert.equal((await calls(page, "key_grid_apply")).length, 0);
}

// The server took the write, but its acknowledgement never arrived.
// Recovery must remain a read, including after leaving and reopening the receipt.
async function lostAcknowledgement(page, mongo) {
  await page.setViewportSize({width:760, height:500});
  if (mongo) await button(page, "Back to documents").click();
  await page.evaluate(() => { window.shopBrowser.lostReply = true; window.shopBrowser.verifyUnavailable = true; });
  await button(page, mongo ? "Insert document…" : "Add string key…").click();
  const form = dialog(page, mongo ? "Insert document" : "Insert string key");
  const text = "Order receipt ".repeat(100);
  if (mongo) {
    await form.getByLabel("Field name 1").fill("status");
    await form.getByLabel("Value 1").fill(text);
  } else {
    await form.getByLabel("Key name", {exact:true}).fill("shop:pending:1");
    await form.getByRole("textbox", {name:"Value",exact:true}).fill(text);
  }
  await button(form, "Review insert").click();
  const apply = button(page, "Apply change");
  await apply.waitFor();
  const within = locator => locator.evaluate(el => {
    const rect = el.getBoundingClientRect();
    return rect.top >= 0 && rect.bottom <= innerHeight && rect.right <= innerWidth && rect.left >= 0;
  });
  assert.ok(await within(apply), "The action stays visible on a long review");
  const review = page.locator("dialog[open].nosql-grid-dialog");
  await review.evaluate(el => { el.scrollTop = el.scrollHeight; });
  const prefix = mongo ? "mongo_grid_" : "key_grid_";
  await apply.dispatchEvent("click", { detail: 2 });
  assert.equal((await calls(page,prefix+"apply")).length, 0, "Review and Apply require separate clicks");
  await apply.click();
  const notice = review.locator(".nosql-verification");
  await notice.waitFor();
  assert.match(await notice.innerText(), /without repeating the write/);
  assert.ok(await within(notice), "Recovery is visible after reaching the end of the review");
  assert.equal(await apply.count(),0);
  assert.equal((await calls(page,prefix+"verify")).length,0);
  await button(review, mongo ? "Close and refresh" : "Close").click();
  await page.setViewportSize({width:1280, height:800});
  const tree = page.locator("#window-explorer");
  if (mongo) {
    await button(tree, "customers").click();
    await page.getByRole("heading", {name:"customers",exact:true}).waitFor();
    assert.equal(await button(page, "View uncertain document write").count(), 0);
    await button(tree, "orders").click();
    await button(page, "View uncertain document write").waitFor();
    assert.ok(await button(page, "Insert document…").isDisabled());
  } else {
    await button(page, "Open new session").click();
    await button(page, "Close key browser").click();
    await button(tree, "Browse keys").click();
    await button(page, "Add string key…").waitFor();
  }
  await button(page, mongo ? "View uncertain document write" : "View uncertain key write").click();
  const verify = button(review, mongo ? "Verify current documents" : "Verify current state");
  await verify.click();
  await notice.getByText(/Verification is unavailable/).waitFor();
  await page.evaluate(() => { window.shopBrowser.verifyUnavailable = false; });
  await verify.click();
  await notice.getByText(mongo ? /Proposed document/ : /Proposed bytes observed/).waitFor();
  assert.match(await notice.innerText(), /original write outcome is still unknown/);
  assert.equal(await verify.count(),0);
  assert.equal(await apply.count(),0);
  const writes = await calls(page,prefix+"apply");
  assert.equal(writes.length,1);
  const expected = { ...writes[0] };
  if (!mongo) {
    expected.sessionId = await page.evaluate(() => window.shopBrowser.reopened);
    assert.notEqual(expected.sessionId, writes[0].sessionId);
  }
  assert.deepEqual(await calls(page,prefix+"verify"),[expected,expected]);
  await button(review, mongo ? "Close and refresh" : "Close").click();
  assert.equal(await button(page, mongo ? "View uncertain document write" : "View uncertain key write").count(), 0);
}

async function missingReceipt(page, mongo) {
  const prefix = mongo ? "mongo_grid_" : "key_grid_";
  await page.evaluate(mongo => {
    Object.assign(window.shopBrowser, { lostReply:false, dropReply:mongo, wrongReply:!mongo, receiptOffline:true });
  }, mongo);
  await button(page, mongo ? "Insert document…" : "Add string key…").click();
  const form = dialog(page, mongo ? "Insert document" : "Insert string key");
  if (mongo) {
    await form.getByLabel("Field name 1").fill("status");
    await form.getByLabel("Value 1").fill("shipped");
  } else {
    await form.getByLabel("Key name", {exact:true}).fill("cart  ");
    await form.getByRole("textbox", {name:"Value", exact:true}).fill("complete");
  }
  await button(form,"Review insert").click();
  const review = page.locator("dialog[open].nosql-grid-dialog");
  if (!mongo) await review.getByText("cart\\x20\\x20", {exact:true}).waitFor();
  await button(review,"Apply change").click();
  const lookup = button(review, "Check for receipt");
  await lookup.waitFor();
  const latest = (await calls(page,prefix+"apply")).at(-1);
  assert.deepEqual(await calls(page,prefix+"receipt"),[latest]);
  assert.equal(await button(review, "Apply change").count(),0);
  await button(review,mongo ? "Close and refresh" : "Close").click();
  await button(page, mongo ? "View uncertain document write" : "View uncertain key write").click();
  await page.evaluate(() => { window.shopBrowser.receiptOffline = false; });
  await lookup.click();
  await review.getByText(/applied/).first().waitFor();
  assert.deepEqual(await calls(page,prefix+"receipt"),[latest,latest]);
  assert.equal((await calls(page,prefix+"apply")).filter(call => call.reviewId === latest.reviewId).length,1);
  assert.equal(await button(review,"Apply change").count(),0);
  await button(review,mongo ? "Close and refresh" : "Close").click();
}

export async function verifyFindRecords(browser, origin, watch) {
  for (const engine of ["MongoDB", "Redis 7.4.12", "Valkey 8.1.3"]) {
    const page = await browser.newPage({viewport:{width:1280,height:800}});
    watch(page);
    try {
      await page.addInitScript(browserHost, {engine, windowed:true, filterFixture:true, collections:["orders","customers"]});
      await page.goto(origin);
      if (engine === "MongoDB") { await filters(page); await insertDocument(page); }
      else await keySearch(page);
      await lostAcknowledgement(page, engine === "MongoDB");
      await missingReceipt(page, engine === "MongoDB");
    } finally { await page.close(); }
  }
}
