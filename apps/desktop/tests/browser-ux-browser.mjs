import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";
import { browserHost } from "./browser-ux-fixture.mjs";

const button = (page, name) => page.getByRole("button", {name, exact:true});
const dialog = (page, name) => page.getByRole("dialog", {name, exact:true});
const calls = (page, name) => page.evaluate(name => window.shopBrowser.calls.filter(c => c.command === name).map(c => c.args), name);
const bytes = value => [...new TextEncoder().encode(value)];

async function checkSplit(page, label, panel, back) {
  const split = page.getByRole("separator", {name:label, exact:true});
  await split.waitFor();
  const current = Number(await split.getAttribute("aria-valuenow"));
  await split.press("ArrowLeft");
  assert.equal(Number(await split.getAttribute("aria-valuenow")), current - 16);
  await page.setViewportSize({width:760,height:500});
  await panel.waitFor({state:"hidden"});
  await button(page,back).click();
  await panel.waitFor();
  assert.ok(await panel.evaluate(node => node.clientWidth >= 650));
  await page.setViewportSize({width:1440,height:900});
}

async function keys(page) {
  await button(page,"Start scan").click();
  const list = page.locator("#key-list"), rows = list.getByRole("option");
  await rows.first().waitFor();
  assert.equal(await rows.count(),40);
  const group = button(page,"Group prefixes");
  await group.click();
  const orders = list.getByRole("button",{name:/shop:orders:.*36 in batch/});
  await orders.click();
  assert.equal(await rows.count(),4);
  await page.getByRole("checkbox",{name:"Select all expanded keys in this batch"}).check();
  await button(page,"Delete selected (4)").click();
  await dialog(page,"Review key deletion").waitFor();
  assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change.indices,[3,4,5,6]);
  await button(page,"Cancel review").click();
  await page.getByRole("checkbox",{name:"Select all expanded keys in this batch"}).uncheck();
  assert.equal((await calls(page,"key_inspect")).length,0);
  await page.setViewportSize({width:760,height:500});
  await rows.first().click();
  await page.locator("#key-name").getByText("shop:shipping:next-pickup",{exact:true}).waitFor();
  assert.ok(await button(page,"Previous key").isDisabled());
  await button(page,"Next key").click();
  await page.locator("#key-name").getByText("shop:returns:queue",{exact:true}).waitFor();
  assert.deepEqual((await calls(page,"key_inspect")).map(a=>a.index),[3,4]);
  await button(page,"Back to keys").click();
  assert.ok(await rows.nth(1).evaluate(el=>el===document.activeElement));
  await page.setViewportSize({width:1440,height:900});
  await orders.click();
  await rows.first().press("ArrowDown");
  assert.ok(await rows.nth(1).evaluate(el=>el===document.activeElement));
  await list.getByRole("checkbox").nth(1).check();
  assert.ok(await orders.isDisabled());
  await button(page,"Delete selected (1)").click();
  await dialog(page,"Review key deletion").getByText(/^shop:orders:.*421811$/).waitFor();
  assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change.indices,[1]);
  await button(page,"Cancel review").click();
  await list.getByRole("checkbox").nth(1).uncheck();
  await group.click();
  assert.equal((await calls(page,"key_inspect")).length,2);
  assert.equal((await calls(page,"key_scan_start")).length,1);
  await rows.first().click();
  await page.locator("#type-label").waitFor();
  assert.equal(await page.getByRole("tab",{name:"UTF-8"}).getAttribute("aria-selected"),"true");
  assert.ok(await list.evaluate(el => el.clientWidth > 680));
  assert.ok(await rows.first().locator(".kb-key-tail").evaluate(el => {
    const rect=el.getBoundingClientRect();
    return el.textContent.endsWith("421810") && rect.right <= el.closest(".kb-row").getBoundingClientRect().right;
  }));
  await button(page,"Wrap names").click();
  assert.equal(await list.getAttribute("data-wrap"),"true");
  await checkSplit(page,"Key list width",list,"Back to keys");
  await rows.nth(5).click();
  await page.getByRole("table",{name:"Returned hexadecimal bytes"}).waitFor();
  assert.ok(await page.getByRole("tab",{name:"UTF-8"}).isDisabled());
  await button(page,"Delete key…").click();
  await button(dialog(page,"Review key deletion"),"Delete 1 key").waitFor();
  await dialog(page,"Review key deletion").getByText("shop:images:thumbnail",{exact:true}).waitFor();
  assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change.indices,[5]);
  await button(page,"Cancel review").click();
  await list.getByRole("checkbox").nth(1).check();
  await list.getByRole("checkbox").nth(2).check();
  await button(page,"Delete selected (2)").click();
  const deletion=dialog(page,"Review key deletion");
  await button(deletion,"Delete 2 keys").waitFor();
  await deletion.getByText(/development .*Shop cache \/ DB 0/).waitFor();
  assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change.indices,[1,2]);
  await button(page,"Cancel review").click();
  await button(page,"Add string key…").click();
  const insert = dialog(page,"Insert string key");
  await insert.getByLabel("Key name",{exact:true}).fill("shop:new");
  await insert.getByLabel("Value",{exact:true}).fill("café");
  await button(insert,"Review insert").click();
  await dialog(page,"Review key server change").waitFor();
  assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change,{kind:"insert_string",key:bytes("shop:new"),value:bytes("café")});
  await button(page,"Cancel review").click();
  assert.equal((await calls(page,"key_grid_apply")).length,0);
  await rows.nth(3).click();
  await button(page,"Edit string…").click();
  const input = page.getByLabel("New value",{exact:true});
  assert.equal(await input.inputValue(),"Monday, 08:30");
  await input.fill("é".repeat(2049));
  assert.ok(await button(page,"Stage change").isDisabled());
  const text = "  mañana ☕\n  ";
  await input.fill(text);
  await button(page,"Stage change").click();
  await button(page,"Review change").click();
  await page.getByRole("region",{name:"Reviewed byte comparison"}).getByText(JSON.stringify(text),{exact:true}).waitFor();
  assert.deepEqual((await calls(page,"key_edit_stage")).at(-1).proposed,bytes(text));
  assert.equal((await calls(page,"key_edit_apply")).length,0);
  await button(page,"Discard change").click();
  await button(dialog(page,"Discard this change?"),"Discard change").click();
  await page.getByLabel("Scan by prefix").selectOption({label:"shop:orders: (36 in batch)"});
  await page.waitForFunction(() => document.querySelectorAll("#key-list .kb-row").length === 36);
  assert.deepEqual((await calls(page,"key_scan_start")).at(-1).query.pattern,bytes("shop:orders:*"));
  const name = page.getByRole("searchbox",{name:"Key name contains"});
  await name.fill("a*?[x]\\");
  await name.press("Enter");
  await page.waitForFunction(() => window.shopBrowser.calls.filter(c=>c.command==="key_scan_start").length === 3);
  assert.deepEqual((await calls(page,"key_scan_start")).at(-1).query.pattern,bytes("*a\\*\\?\\[x\\]\\\\*"));
  assert.equal((await calls(page,"key_inspect")).length,5);
}

async function documents(page) {
  await button(page,"Open orders collection").click();
  const grid = page.getByRole("grid",{name:"Document fields"}), list = page.locator(".mg-grid-host > .mg-list-scroll");
  await grid.waitFor();
  await page.getByText("Field editing",{exact:true}).waitFor();
  assert.equal(await grid.getByRole("columnheader").count(),13);
  for (const [width,height] of [[2560,1440],[1920,1080],[1280,800],[1100,700],[760,500],[1440,900]]) {
    await page.setViewportSize({width,height});
    await page.waitForFunction(() => {
      const clip=document.querySelector(".mg-grid-host > .mg-list-scroll");
      return clip.clientWidth > 0 && clip.clientWidth >= clip.closest("#collection-view").clientWidth - 2
        && clip.clientHeight > 100 && document.documentElement.scrollWidth <= innerWidth;
    });
  }
  const jump = page.getByLabel("Jump to column");
  assert.equal((await calls(page,"mongo_inspect")).length, 0, "the grid opens without expanding a document");
  const accessChecks = (await calls(page,"mongo_edit_field")).length;
  assert.equal(accessChecks,1,"one access check per open page");
  await jump.fill("er"); await jump.press("Enter");
  const layout = dialog(page,"Grid layout");
  await layout.waitFor();
  assert.ok(await layout.getByRole("button",{name:/Jump to /}).count() > 1);
  await layout.getByLabel("Find loaded columns").fill("notes");
  await layout.getByRole("checkbox",{name:"notes"}).uncheck();
  await button(layout,"Jump to notes").click();
  await page.waitForFunction(() => document.activeElement?.getAttribute("aria-label")?.startsWith("Document 1 notes"));
  assert.ok(await list.evaluate(el => el.scrollLeft > 0 && el.querySelector(".mg-fixed-id").getBoundingClientRect().left >= el.getBoundingClientRect().left));
  await jump.fill("status"); await jump.press("Enter");
  for (const [key, expected] of [["ArrowDown","2 status"],["End","2 notes"],["Home","2 order"],["ArrowRight","2 status"]]) {
    await page.keyboard.press(key);
    await page.waitForFunction(name => document.activeElement?.getAttribute("aria-label")?.startsWith("Document " + name + " "), expected);
  }
  assert.equal((await calls(page,"mongo_inspect")).length, 0, "arrow navigation reads only the page preview");
  assert.equal((await calls(page,"mongo_edit_field")).length, accessChecks, "moving the grid cursor takes no field captures");
  await page.keyboard.press("Enter");
  await page.getByRole("region",{name:"Document details"}).getByText(/421811$/).first().waitFor();
  assert.deepEqual((await calls(page,"mongo_inspect")).map(args => args.index),[1]);
  await page.keyboard.press("Escape");
  await page.getByRole("region",{name:"Document details"}).waitFor({state:"hidden"});
  await button(page,"Edit document…").click();
  const form = dialog(page,"Edit document");
  await form.getByText(/^_id .*421811/).waitFor();
  assert.equal(await form.getByRole("textbox",{name:/^_id/}).count(),0);
  assert.ok(await form.getByLabel("status String").evaluate(el=>el===document.activeElement));
  assert.equal(await form.getByLabel("customer Int64").inputValue(),"9007199254740994");
  await form.getByLabel("qty Int32").fill("not an integer");
  assert.ok(await form.getByRole("button",{name:/Stage changes/}).isDisabled());
  await form.getByLabel("qty Int32").fill("2");
  await form.getByLabel("status String").fill("in transit");
  await form.getByLabel("total Decimal128").fill("34.80");
  await button(form,"Stage changes (2)").click();
  assert.equal((await calls(page,"mongo_grid_stage")).length,0);
  await button(page,"Save Document 2").click();
  await dialog(page,"Review document change").waitFor();
  assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change,{kind:"update",index:1,fields:[
    {field:"status",valueEjson:'"in transit"'},{field:"total",valueEjson:'{"$numberDecimal":"34.80"}'},
  ]});
  await button(page,"Cancel review").click();
  await button(page,"Discard document edits").click();
  assert.equal((await calls(page,"mongo_grid_apply")).length,0);
  await button(page,"Inspect document").click();
  await checkSplit(page,"Document list width",list,"Back to documents");
  await page.setViewportSize({width:760,height:500});
  await button(page,"Inspect document").click();
  const turns=(await calls(page,"mongo_turn")).length;
  await button(page,"Previous document").click();
  await page.locator(".mg-full-id").getByText(/421810$/).first().waitFor();
  assert.ok(await button(page,"Previous document").isDisabled());
  await button(page,"Next document").click();
  await page.locator(".mg-full-id").getByText(/421811$/).first().waitFor();
  assert.equal((await calls(page,"mongo_turn")).length,turns);
  const search=page.getByRole("searchbox",{name:"Find a field"});
  await search.fill("warehouse");
  await button(page,"Select field warehouse_bin").click();
  await button(page,"Edit field…").click();
  await form.waitFor();
  const bin = form.getByLabel("warehouse_bin String");
  assert.equal(await bin.inputValue(),"C-21");
  assert.ok(await bin.evaluate(el=>el===document.activeElement));
  await bin.fill("B-10");
  await form.getByLabel("Find an editable field").fill("total");
  assert.ok(await bin.isHidden());
  await button(form,"Stage changes (1)").click();
  await button(page,"Save Document 2").click();
  await dialog(page,"Review document change").waitFor();
  assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change,{kind:"update",index:1,
    fields:[{field:"warehouse_bin",valueEjson:'"B-10"'}]});
  await button(page,"Cancel review").click();
  await button(page,"Discard document edits").click();
  await button(page,"Inspect document").click();
  await search.fill("tag_lookalike");
  await button(page,"Select field tag_lookalike").click();
  assert.ok(await button(page,"Edit field…").isDisabled());
  await search.fill("status");
  await button(page,"Select field status").click();
  await button(page,"Edit field…").click();
  await form.waitFor();
  assert.ok(await form.getByLabel("status String").evaluate(el=>el===document.activeElement));
  await button(form,"Cancel").click();
  await button(page,"Back to documents").click();
  await page.getByLabel("Select Document 2",{exact:true}).check();
  await button(page,"Delete selected (1)").click();
  const deletion=dialog(page,"Review document deletion");
  await button(deletion,"Delete 1 document").waitFor();
  await deletion.getByText(/development .*Shop orders .*datastratum_fixture \/ orders/).waitFor();
  assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change.indices,[1]);
  await button(deletion,"Cancel review").click();
  assert.equal((await calls(page,"mongo_grid_apply")).length,0);
  await page.evaluate(()=>{ window.shopBrowser.sparse=true; });
  await button(page,"Refresh").click();
  await grid.locator(".mg-not-loaded").first().waitFor();
  await grid.getByRole("button",{name:/^Document 1 status/}).press("ArrowDown");
  assert.ok(await grid.getByRole("button",{name:/^Document 3 status/}).evaluate(el=>el===document.activeElement));
  // An immediate inspection can read BSON, but must not race the access
  // check for the same native capture slot. A superseded reply is ignored.
  await page.evaluate(()=>{ window.shopBrowser.pauseAccess=true; });
  await button(page,"Refresh").click();
  await page.waitForFunction(()=>!!window.shopBrowser.releaseAccess);
  const preceding = (await calls(page,"mongo_edit_field")).length;
  await button(page,"Inspect document").click();
  await button(page,"Select field status").click();
  assert.equal((await calls(page,"mongo_edit_field")).length,preceding);
  assert.ok(await button(page,"Edit field…").isDisabled());
  await button(page,"Back to documents").click();
  await page.evaluate(()=>{ window.shopBrowser.readOnly=true; });
  await button(page,"Refresh").click();
  await page.getByText("Read only",{exact:true}).waitFor();
  await page.evaluate(()=>window.shopBrowser.releaseAccess());
  await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
  assert.ok(await page.getByText("Read only",{exact:true}).isVisible());
  assert.ok(await button(page,"Edit document…").isDisabled());
  assert.ok(await button(page,"Insert document…").isDisabled());
}

async function compareFields(browser,origin,watch) {
  const page = await browser.newPage({viewport:{width:1366,height:768}});
  watch(page);
  try {
    await page.addInitScript(browserHost,{engine:"MongoDB",compareFields:true});
    await page.goto(origin);
    await button(page,"Open orders collection").click();
    await page.getByText("Field editing",{exact:true}).waitFor();
    const search = page.getByRole("searchbox",{name:"Find a field"});
    const jump = page.getByLabel("Jump to column");
    const details = page.getByRole("region",{name:"Document details"});
    const reads = async () => (await calls(page,"mongo_inspect")).map(c => [c.index,c.fieldOffset]);
    const row = index => page.getByRole("option",{name:new RegExp("^Document " + index + ", _id")});
    await row(1).press("ArrowDown");
    assert.equal(await row(2).getAttribute("aria-selected"),"true");
    assert.deepEqual(await reads(),[]);
    await page.evaluate(() => { window.shopBrowser.pauseRow = 1; });
    await jump.fill("status");
    await jump.press("Enter");
    await page.waitForFunction(() => !!window.shopBrowser.releaseInspection);
    const back = button(details,"Back to documents");
    await back.focus();
    await page.evaluate(() => window.shopBrowser.releaseInspection());
    await button(details,"Select field status").waitFor();
    await details.getByText('"shipped"',{exact:true}).waitFor();
    assert.equal(await search.inputValue(),"status");
    assert.ok(await back.evaluate(el=>el===document.activeElement), "A late document read stole focus");
    assert.deepEqual(await reads(),[[1,0]]);
    await button(details,"Clear search").click();
    assert.equal(await search.inputValue(),"");
    assert.equal(await button(details,"Select field status").getAttribute("aria-pressed"),"true");
    await search.press("Escape");
    await button(page,"Check status in Document 3").click();
    await details.getByText("This field is missing from this document.").waitFor();
    assert.ok(await button(details,"Edit field…").isDisabled());
    await search.press("Escape");
    await row(3).press("ArrowUp");
    await page.setViewportSize({width:760,height:500});
    await button(page,"Grid layout…").click();
    const layout = dialog(page,"Grid layout");
    const input = layout.getByLabel("Find loaded columns");
    await input.fill("label_132");
    await button(layout,"Jump to label_132_history").waitFor();
    assert.ok(await button(layout,"Search selected document").isVisible(), "A similar preview name hid the document search");
    assert.deepEqual(await reads(),[[1,0],[2,0]]);
    await page.evaluate(() => { delete window.shopBrowser.releaseInspection; window.shopBrowser.pauseRow = 1; });
    await input.press("Enter");
    await page.waitForFunction(() => !!window.shopBrowser.releaseInspection);
    assert.ok(await button(details,"Next document").isDisabled(),"Resolve a name before comparing another document");
    assert.ok(await back.isEnabled());
    await page.evaluate(() => window.shopBrowser.releaseInspection());
    await details.getByText('"second-132"',{exact:true}).waitFor();
    assert.equal(await search.inputValue(),"label_132");
    assert.ok(await search.evaluate(el=>el===document.activeElement));
    for (const [width,height] of [[760,500],[960,500],[920,561],[960,540],[1280,585],[360,640],[1366,768],[760,500]]) {
      await page.setViewportSize({width,height});
      await page.waitForFunction(() => {
        const cell = document.querySelector("#fields-panel tbody td:last-child");
        if (!cell) return false;
        const pane = cell.closest(".mg-detail-scroll").getBoundingClientRect();
        const box = cell.closest("tr").getBoundingClientRect();
        const r = cell.getBoundingClientRect();
        return box.top >= pane.top && box.bottom <= Math.min(pane.bottom, innerHeight) + 1
          && cell.contains(document.elementFromPoint(r.x + r.width / 2, r.y + r.height / 2))
          && document.documentElement.scrollWidth <= innerWidth;
      });
    }
    await button(details,"Previous document").press("Enter");
    await details.getByText('"first-132"',{exact:true}).waitFor();
    assert.equal(await search.inputValue(),"label_132");
    await button(details,"Next document").press("Enter");
    await details.getByText('"second-132"',{exact:true}).waitFor();
    await button(details,"Next document").press("Enter");
    await details.getByText("This field is missing from this document.").waitFor();
    assert.equal(await search.inputValue(),"label_132");
    assert.equal(await button(details,"Select field label_132_history").count(),0);
    assert.ok(await button(details,"Edit field…").isDisabled());
    await search.press("Escape");
    await row(3).press("Enter");
    await button(details,"Select field _id").waitFor();
    assert.equal(await search.inputValue(),"","Reopening must not turn an exact field name into a partial search");
    await search.fill("unmatched_field");
    await details.getByText("No matching fields in this document.").waitFor();
    await search.clear();
    await button(details,"Select field label_132_history").click();
    await page.waitForFunction(() => window.shopBrowser.calls.some(c=>c.command==="mongo_edit_field" && c.args.field==="label_132_history"));
    await back.click();
    const priorCaptures = (await calls(page,"mongo_edit_field")).length;
    await button(page,"Check status in Document 3").click();
    await details.getByText("This field is missing from this document.").waitFor();
    assert.equal((await calls(page,"mongo_edit_field")).length,priorCaptures,"A cached selection requested the wrong field");
    assert.deepEqual(await reads(),[[1,0],[2,0],[1,0],[1,100],[0,0],[0,100],[1,0],[1,100],[2,0]]);
    await back.click();
    await page.evaluate(() => { delete window.shopBrowser.releaseInspection; window.shopBrowser.pauseRow = 1; });
    await button(page,"Check status in Document 2").click();
    await page.waitForFunction(() => !!window.shopBrowser.releaseInspection);
    const json = details.getByRole("tab",{name:"Canonical Extended JSON"});
    await json.click();
    const captures = (await calls(page,"mongo_edit_field")).length;
    await page.evaluate(() => window.shopBrowser.releaseInspection());
    await details.locator("#canonical").waitFor({ state:"attached" });
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.equal(await json.getAttribute("aria-selected"),"true","The pending lookup replaced the selected JSON tab");
    assert.ok(await details.locator("#canonical").isVisible());
    assert.equal((await calls(page,"mongo_edit_field")).length,captures,"JSON mode requested an edit capture");
    assert.deepEqual((await reads()).at(-1),[1,0]);
    await back.click();
    await button(page,'Check "" in Document 1').click();
    await details.getByText('"first unnamed"',{exact:true}).waitFor();
    await button(details,"Next document").click();
    await details.getByText('"second unnamed"',{exact:true}).waitFor();
    assert.ok(await button(details,"Edit field…").isDisabled());
    await button(details,"Clear search").click();
    await button(details,"Select field label_132").waitFor();
    await back.click();
    await button(page,'Check "" in Document 3').click();
    await details.getByText("This field is missing from this document.").waitFor();
    await button(details,"Clear search").click();
    await button(details,"Select field _id").waitFor();
    await back.click();
    await row(3).press("ArrowUp");
    await page.evaluate(() => { window.shopBrowser.failRow = 1; });
    await jump.fill("label_132");
    const readsBeforeChoice = await reads();
    await page.keyboard.down("Enter");
    await button(layout,"Jump to label_132_history").waitFor();
    await page.waitForFunction(() => document.activeElement?.matches("[data-dialog-autofocus]"));
    assert.equal(await input.inputValue(),"label_132");
    await page.keyboard.down("Enter");
    await page.keyboard.up("Enter");
    assert.ok(await layout.isVisible(),"Holding Enter chose a search target");
    assert.deepEqual(await reads(),readsBeforeChoice);
    await button(layout,"Search selected document").click();
    await details.getByRole("alert").waitFor();
    const failedAt = (await calls(page,"mongo_edit_field")).length;
    await button(details,"Next document").click();
    await search.waitFor();
    assert.equal(await button(details,"Select field label_132_history").count(),0,"A failed search selected a lookalike");
    await details.getByText("This field is missing from this document.").waitFor();
    assert.equal((await calls(page,"mongo_edit_field")).length,failedAt);
    await back.click();
    await button(page,"Grid layout…").click();
    await input.fill("label_132");
    await button(layout,"Search selected document").click();
    await button(details,"Select field label_132_history").waitFor();
    await details.getByText("1 partial match",{exact:true}).waitFor();
    // Reuse the open inspector from the split grid. The chooser restores
    // focus as it closes, but the new result should receive the keyboard.
    await page.setViewportSize({width:920,height:561});
    await button(page,"Grid layout…").click();
    await input.fill("label_132");
    await input.press("Enter");
    await page.waitForFunction(() => document.activeElement?.getAttribute("aria-label") === "Find a field");
    assert.equal(await search.inputValue(),"label_132");
    await page.keyboard.press("Escape");
    await details.waitFor({state:"hidden"});
    assert.equal((await calls(page,"mongo_grid_stage")).length,0);
    assert.equal((await calls(page,"mongo_grid_apply")).length,0);
  } finally { await page.close(); }
}

async function longRecords(browser,origin,watch) {
  for (const engine of ["MongoDB","Redis 7.4.12"]) {
    const page=await browser.newPage({viewport:{width:1024,height:768}});
    watch(page);
    try {
      await page.addInitScript(browserHost,{engine,extended:true});
      await page.goto(origin);
      if (engine!=="MongoDB") {
        await button(page,"Start scan").click();
        await button(page,"Group prefixes").click();
        await page.getByRole("button",{name:/session:.*40 in batch/}).click();
        assert.equal(await page.locator("#key-list .kb-row").count(),0);
        assert.ok(await page.getByLabel("Select all expanded keys in this batch").isDisabled());
        assert.equal((await calls(page,"key_inspect")).length,0);
        continue;
      }
      await button(page,"Open orders collection").click();
      await page.getByText("Field editing",{exact:true}).waitFor();
      const locate = page.getByLabel("Jump to column");
      await locate.fill("label_120");
      await locate.press("Enter");
      await button(page,"Select field label_120").waitFor();
      const findField=page.getByRole("searchbox",{name:"Find a field"});
      assert.equal(await findField.inputValue(),"label_120");
      assert.ok(await findField.evaluate(el=>el===document.activeElement));
      assert.deepEqual((await calls(page,"mongo_inspect")).map(c=>c.fieldOffset),[0,100]);
      assert.equal((await calls(page,"mongo_grid_stage")).length,0);
      await findField.clear();
      await button(page,"Previous fields").click();
      await button(page,"Select field status").waitFor();
      await button(page,"Back to documents").click();
      await page.getByRole("button",{name:/^Document 1 notes/}).press("F2");
      const notes=page.getByLabel("notes String");
      assert.equal(await notes.inputValue(),"First line\nNext line");
      await notes.fill("First line\nNext line, amended");
      await button(page,"Stage").click();
      // A pointer click on a button need not move focus in the macOS webview.
      await page.getByRole("button",{name:/^Document 1 carrier/}).evaluate(el=>el.click());
      await button(page,"Edit document…").click();
      const documentForm=dialog(page,"Edit document");
      const carrier=documentForm.getByLabel("carrier String");
      assert.ok(await carrier.evaluate(el=>el===document.activeElement));
      assert.equal(await carrier.inputValue(),JSON.stringify("Dock A\r\nDock B"));
      await carrier.fill(JSON.stringify("Dock C\r\nDock B"));
      await button(documentForm,"Stage changes (2)").click();
      await button(page,"Save Document 1").click();
      await dialog(page,"Review document change").waitFor();
      assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change.fields,[
        {field:"carrier",valueEjson:JSON.stringify("Dock C\r\nDock B")},
        {field:"notes",valueEjson:JSON.stringify("First line\nNext line, amended")},
      ]);
      await button(page,"Cancel review").click();
      await button(page,"Discard document edits").click();
      await button(page,"Edit document…").click();
      const wide = dialog(page,"Edit document");
      await wide.getByLabel("status String").fill("in transit");
      const fieldSearch = wide.getByLabel("Find an editable field");
      await fieldSearch.fill("label_120");
      await button(wide,"Find on field page 2").waitFor();
      await fieldSearch.press("Enter");
      await wide.getByLabel("label_120 String").fill("last field");
      await button(wide,"Previous fields").click();
      await wide.getByLabel("label_1 String",{exact:true}).waitFor();
      assert.equal(await wide.getByLabel("status String").inputValue(),"in transit");
      await button(wide,"Next fields").click();
      assert.equal(await wide.getByLabel("label_120 String").inputValue(),"last field");
      await button(wide,"Review changes…").click();
      await dialog(page,"Review document change").waitFor();
      assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change.fields,[
        {field:"status",valueEjson:'"in transit"'},{field:"label_120",valueEjson:'"last field"'},
      ]);
      await button(page,"Cancel review").click();
      await button(page,"Discard document edits").click();
      await button(page,"Inspect document").click();
      await button(page,"Previous fields").click();
      await button(page,"Next fields").click();
      await button(page,"Select field label_120").click();
      const edit=button(page,"Edit field…");
      assert.ok(await edit.evaluate(el=>{
        const r=el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(r.left+r.width/2,r.top+r.height/2));
      }));
      await edit.click();
      const form=dialog(page,"Edit document");
      await form.getByLabel("label_120 String").fill("replacement");
      await button(form,"Stage changes (1)").click();
      await button(page,"Inspect document").click();
      await button(page,"Previous fields").click();
      await button(page,"Select field status").click();
      await edit.click();
      await form.getByText(/staged field from other pages/).waitFor();
      await form.getByLabel("status String").fill("ready");
      await button(form,"Stage changes (2)").click();
      await button(page,"Save Document 1").click();
      await dialog(page,"Review document change").waitFor();
      assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change,{kind:"update",index:0,fields:[
        {field:"label_120",valueEjson:'"replacement"'},{field:"status",valueEjson:'"ready"'},
      ]});
      await button(page,"Cancel review").click();
      assert.equal((await calls(page,"mongo_grid_apply")).length,0);
    } finally { await page.close(); }
  }
}

async function sharedWindow(browser,origin,watch,engine) {
  const mongo = engine === "MongoDB";
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);
  try {
    await page.addInitScript(browserHost,{engine,windowed:true,collections:["items","payments","agents","orders","prices","parts","regions","contacts"]});
    await page.goto(origin);
    const tree = page.locator("#window-explorer");
    if (mongo) {
      const search = tree.getByRole("searchbox",{name:"Search loaded collections"});
      await search.fill("part");
      assert.equal(await button(tree,"orders").count(),0);
      await search.fill("Ord");
      await search.press("Enter");
    } else await button(tree,"Browse keys").click();
    if (mongo) {
      await page.locator(".mongo-data-grid").waitFor();
      for (const [width,height,minimum] of [[760,500,4],[1024,768,8],[1440,900,12]]) {
        await page.setViewportSize({width,height});
        await assertVisibleRows(page.locator(".mg-grid-host > .mg-list-scroll"), {
          rows: ".mg-doc-row", header: ".mongo-data-title", minimum,
        });
      }
      await page.getByRole("button",{name:/^Document 2 status/}).click();
      await button(page,"Edit document…").click();
      await dialog(page,"Edit document").getByLabel("status String").fill("changing");
      await button(page,"Stage changes (1)").click();
    } else {
      await page.locator(".kb-row").nth(2).click();
      assert.equal((await calls(page,"key_scan_start")).length,1);
      await button(tree,"Browse keys").click();
      assert.equal((await calls(page,"key_scan_start")).length,1);
      await page.locator("#type-label").waitFor();
    }
    const control = button(page,mongo ? "Save Document 2" : "Edit string…");
    const inside = async () => {
      await control.waitFor();
      assert.ok(await control.evaluate(el => {
        const r = el.getBoundingClientRect();
        return r.bottom <= innerHeight && r.right <= innerWidth && r.left >= 0 && r.top >= 0 &&
          el.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
      }));
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    };
    await tree.waitFor();
    await page.setViewportSize({width:760,height:500});
    await tree.waitFor({state:"hidden"});
    await inside();
    await button(page,"Explorer").click();
    await tree.waitFor();
    await button(page,"Explorer").click();
    await tree.waitFor({state:"hidden"});
    await page.setViewportSize({width:390,height:720});
    await inside();
    await page.setViewportSize({width:1100,height:700});
    await tree.waitFor();
    await inside();
    if (mongo) {
      await control.click();
      await dialog(page,"Review document change").getByText(/changing/).waitFor();
      assert.equal((await calls(page,"mongo_grid_stage")).at(-1).change.index,1);
      await button(page,"Cancel review").click();
      assert.equal((await calls(page,"mongo_grid_apply")).length,0);
    } else {
      assert.equal((await calls(page,"key_inspect")).length,1);
      await page.locator("#key-name").getByText(/421812/).waitFor();
    }
  } finally { await page.close(); }
}

async function layoutDuringEdit(browser, origin, watch) {
  const context = await browser.newContext({viewport:{width:1280,height:768}});
  try {
    await context.addInitScript(browserHost, "MongoDB");
    const editor = await context.newPage(), other = await context.newPage();
    for (const page of [editor,other]) {
      watch(page);
      await page.goto(origin);
      await button(page,"Open orders collection").click();
      await page.getByText("Field editing",{exact:true}).waitFor();
    }
    const status = editor.getByRole("grid",{name:"Document fields"}).getByRole("columnheader",{name:/status/});
    await status.waitFor();
    await editor.getByRole("button",{name:/^Document 1 status /}).press("F2");
    const cell = editor.getByLabel("status String",{exact:true});
    await cell.fill("");
    await cell.pressSequentially("en route");
    await editor.evaluate(() => window.addEventListener("storage", event => {
      if (event.key?.startsWith("datastratum.grid-layout.")) window.shopBrowser.layoutChanged = true;
    }));
    await button(other,"Grid layout…").click();
    await dialog(other,"Grid layout").getByRole("checkbox",{name:"status",exact:true}).uncheck();
    await editor.waitForFunction(() => window.shopBrowser.layoutChanged);
    await editor.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    assert.ok(await cell.isVisible(),"a layout change in another window must not hide the active editor");
    assert.equal(await cell.inputValue(),"en route");
    await cell.press("Control+Enter");
    await dialog(editor,"Review document change").waitFor();
    assert.deepEqual((await calls(editor,"mongo_grid_stage")).at(-1).change,
      {kind:"update",index:0,fields:[{field:"status",valueEjson:'"en route"'}]});
    await button(editor,"Cancel review").click();
    await status.waitFor({state:"hidden"});
    assert.ok(await button(editor,"Save Document 1").isEnabled());
    assert.equal((await calls(editor,"mongo_grid_apply")).length,0);
  } finally { await context.close(); }
}

export async function verifyBrowserUx(browser,origin,watch) {
  await layoutDuringEdit(browser,origin,watch);
  for (const engine of ["Redis 7.4.12","Valkey 8.1.3","MongoDB"]) {
    const page=await browser.newPage({viewport:{width:1440,height:900}});
    watch(page);
    try {
      await page.addInitScript(browserHost,engine);
      await page.goto(origin);
      if (engine==="MongoDB") await documents(page);
      else await keys(page);
    } finally {await page.close();}
  }
  for (const engine of ["Redis 7.4.12","Valkey 8.1.3","MongoDB"]) await firstEdit(browser, origin, watch, engine);
  await longRecords(browser,origin,watch);
  await compareFields(browser,origin,watch);
  await sharedWindow(browser,origin,watch,"Redis 7.4.12");
  await sharedWindow(browser,origin,watch,"MongoDB");
  console.log("Wide documents, same-prefix keys, compact panes, typed staging and review checks passed.");
}

async function firstEdit(browser, origin, watch, engine) {
  const page = await browser.newPage({viewport:{width:1280,height:768}}); watch(page);
  const tree = page.locator("#window-explorer"), mongo = engine === "MongoDB", keys = page.locator(".kb-row");
  try {
    await page.addInitScript(browserHost,{engine,windowed:true});
    await page.goto(origin);
    const start = button(tree,mongo ? "orders" : "Browse keys");
    await start.waitFor();
    assert.equal((await calls(page,mongo ? "mongo_open" : "key_scan_start")).length,0,"connecting reads no user rows or keys");
    await start.click();
    if (mongo) {
      const edit = button(page,"Edit Document 2");
      await page.evaluate(() => { window.shopBrowser.pauseRow = 1; });
      await edit.click();
      const form = dialog(page,"Edit document");
      await form.getByLabel("status String").fill("on the way");
      await page.waitForFunction(() => !!window.shopBrowser.releaseInspection);
      assert.equal(await form.getByLabel("warehouse_bin String").count(),0);
      await page.evaluate(() => window.shopBrowser.releaseInspection());
      assert.equal(await form.getByLabel("warehouse_bin String").inputValue(),"C-21");
      assert.equal(await form.getByLabel("status String").inputValue(),"on the way");
      assert(await form.getByLabel("status String").evaluate(node => node === document.activeElement));
      const qty = form.getByLabel("qty Int32");
      await qty.fill("bad"); await qty.press("Control+Enter");
      assert.equal((await calls(page,"mongo_grid_stage")).length,0);
      await qty.fill("3");
      await button(form,"Review changes…").click();
      const review = dialog(page,"Review document change");
      await review.waitFor();
      assert.deepEqual((await calls(page,"mongo_grid_stage")).at(-1).change,{kind:"update",index:1,fields:[
        {field:"status",valueEjson:'"on the way"'},{field:"qty",valueEjson:'{"$numberInt":"3"}'},
      ]});
      await button(review,"Cancel review").click();
      await button(page,"Save Document 2").waitFor();
      await page.getByRole("button",{name:/^Document 2 status/}).dblclick();
      const cell = page.getByLabel("status String",{exact:true});
      assert.equal(await cell.inputValue(),"on the way");
      await cell.fill("in transit");
      await cell.press("Control+Enter");
      await review.waitFor();
      assert.equal((await calls(page,"mongo_grid_stage")).at(-1).change.fields.length,2);
      assert.equal((await calls(page,"mongo_grid_apply")).length,0);
      await button(review,"Apply change").click();
      await dialog(page,"Document write receipt").waitFor();
      assert.equal((await calls(page,"mongo_grid_apply")).length,1);
      return;
    }
    await keys.first().waitFor();
    assert.equal((await calls(page,"key_scan_start")).length,1);
    assert.equal((await calls(page,"key_inspect")).length,0);
    if (engine.startsWith("Redis")) {
      await keys.nth(3).click();
      const input = page.getByRole("textbox",{name:"String value",exact:true});
      const saved = await input.inputValue();
      assert.equal(saved,"Monday, 08:30");
      await input.focus();
      await input.evaluate(el => el.setSelectionRange(el.value.length,el.value.length));
      await input.pressSequentially(" pm");
      assert.equal(await input.inputValue(),saved+" pm");
      assert.ok(await input.evaluate(el=>document.activeElement===el));
      await input.fill("");
      assert.ok(await button(page,"Review change…").isDisabled());
      await input.fill(saved);
      await button(page,"Edit string…").waitFor();
      assert.equal((await calls(page,"key_edit_stage")).length,0);
      await input.fill("  martes ☕\n");
      await input.press("Meta+Enter");
      await button(page,"Apply change").waitFor();
      assert.deepEqual((await calls(page,"key_edit_stage")).at(-1).proposed,bytes("  martes ☕\n"));
    } else {
      await page.setViewportSize({width:760,height:500});
      await page.locator(".kb-row-edit").first().click();
      const input = page.getByLabel("New value",{exact:true});
      await input.waitFor();
      assert.ok(await input.evaluate(el=>{
        const r=el.getBoundingClientRect();
        return el===document.activeElement && document.elementFromPoint(r.left+10,r.top+r.height/2)===el;
      }),"one row action exposes and focuses the replacement");
      await input.fill("New value");
      await button(page,"Review change…").click();
      await button(page,"Apply change").waitFor();
      assert.ok(await page.locator(".ks-comparison code").evaluateAll(values => values.length === 2 && values.every(node => {
        const rect = node.getBoundingClientRect();
        return document.elementFromPoint(rect.left + 3, rect.top + 7) === node;
      })), "compare both values above Apply in a short window");
    }
    assert.equal((await calls(page,"key_edit_stage")).length,1);
    assert.equal((await calls(page,"key_edit_apply")).length,0);
    await button(page,"Apply change").click();
    await page.getByText("String change applied",{exact:true}).waitFor();
    assert.equal((await calls(page,"key_edit_apply")).length,1);
    await button(page,"Inspect again").click();
    const value = page.getByRole("textbox",{name:"String value",exact:true});
    await value.waitFor();
    assert.equal(await value.inputValue(), engine.startsWith("Redis") ? "  martes ☕\n" : "New value");
    assert.ok(await button(page,"Next key").isEnabled());
    await button(page,"Delete key…").click();
    const deletion = dialog(page,"Review key deletion");
    await deletion.waitFor();
    assert.deepEqual((await calls(page,"key_grid_stage")).at(-1).change.indices, [engine.startsWith("Redis") ? 3 : 0]);
    await button(deletion,"Cancel review").click();
    assert.equal((await calls(page,"key_grid_apply")).length,0);
    assert.equal((await calls(page,"key_edit_apply")).length,1);
    assert.equal((await calls(page,"key_edit_refresh")).length,1);
    assert.equal((await calls(page,"key_inspect")).length,1,"reuse the verified refresh, without a second read");
    await button(page,"Back to keys").click();
    assert.ok(await button(page,"Add string key…").isEnabled());
  } finally { await page.close(); }
}
