import assert from "node:assert/strict";
import { assertCatalogFocus } from "./compact-grid-browser.mjs";
import { fileHost } from "./sqlite-file-browser.mjs";

export function catalogHost() {
  const native = window.__TAURI_INTERNALS__.invoke;
  let sequence = 0;
  const state = window.catalog = {version:11, calls:[], failure:null, hold:false, resolve:null, empty:false, mismatch:false};
  const catalogPages = new Map(), explorerPages = new Map(), columnPages = new Map();
  const inventory = Array.from({length:159},(_,i)=>({name:["orders","summary","search","storage tag","storage  tag","line\tname",'"line\\tname"'][i] || (i===158 ? "quarterly_forecast" : "warehouse_"+i),
    kind:i===158 ? "view" : ["table","view","virtual"][i] || "table", strict:i===0, withoutRowid:i===0, columnCount:i===0 ? 53 : 2}));
  window.__TAURI_INTERNALS__.invoke = async (cmd,args) => {
    if (!cmd.startsWith("sqlite_catalog_")) return native(cmd,args);
    state.calls.push({cmd,args:structuredClone(args)});
    if (state.failure) throw state.failure;
    if (window.files.current.state !== "sqlite" || args.sessionId !== window.files.current.receipt.sessionId) throw {kind:"closed",message:"Session ended"};
    const pages = args.explorer ? explorerPages : catalogPages;
    const prior = pages.get(args.pageId);
    if (prior && prior.schemaVersion !== state.version) throw {kind:"changed",message:"The file’s schema version changed."};
    let result;
    if (cmd === "sqlite_catalog_validate") {
      if (!prior) throw {kind:"stale",message:"Catalog page expired."};
      result=state.version;
    } else if (cmd === "sqlite_catalog_objects") {
      if (args.direction === "first") { pages.clear(); if (!args.explorer) columnPages.clear(); }
      const offset = args.direction === "next" ? prior.offset+25 : 0;
      const pageId = "page"+ ++sequence;
      const rows = state.empty ? [] : inventory.slice(offset,offset+25).map((o,i)=>({...o,objectId:pageId+"-object-"+i}));
      result={sessionId:args.sessionId,pageId,schemaVersion:state.version,offset,hasNext:!state.empty && offset+rows.length<inventory.length,hasPrevious:offset>0,objects:rows};
      pages.set(pageId,result);
    } else {
      const object=prior?.objects.find(o=>o.objectId===args.objectId);
      if (!object || args.direction!=="first" && !columnPages.has(args.columnsPageId)) throw {kind:"stale",message:"Wrong object source"};
      const offset=args.direction==="next" ? 50 : 0;
      const columns=Array.from({length:Math.min(50,object.columnCount-offset)},(_,i)=>{
        const cid = offset+i;
        if (object.name === "storage  tag") return {cid,name:i ? "line\u0001unit" : "unit  label",
          declaredType:i ? "RIGHT\u202eTYPE" : "WARE  TYPE",notNull:false,pkPosition:0,kind:"ordinary"};
        return {cid, name:["sku","warehouse_code","available","label"][cid] ?? "stock_"+cid, declaredType:i===2 || object.kind!=="table" ? "" : "TEXT",
          notNull:cid===0 || cid===1,pkPosition:object.kind==="table" && cid<2 ? cid+1 : 0,
          kind:object.kind==="virtual" && i===1 ? "hidden" : ["ordinary","ordinary","generated_virtual","generated_stored"][cid] ?? "ordinary"};
      });
      result={sessionId:args.sessionId,pageId:args.pageId,columnsPageId:"columns"+ ++sequence,objectId:args.objectId,schemaVersion:state.version,
        offset,hasNext:offset+columns.length<object.columnCount,hasPrevious:offset>0,columns};
      columnPages.set(result.columnsPageId,result);
    }
    if(state.hold) { state.hold=false; await new Promise(resolve=>{state.resolve=resolve;}); }
    return structuredClone(state.mismatch ? {...result,sessionId:"wrong-session"} : result);
  };
}

export async function verifySqliteCatalog(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}}); watch(page);
  const set=patch=>page.evaluate(patch=>Object.assign(window.catalog,patch),patch);
  const action=name=>page.getByRole("button",{name,exact:true});
  const tab=name=>page.getByRole("tab",{name,exact:true});
  const text=name=>page.getByText(name,{exact:true});
  const calls=()=>page.evaluate(()=>window.catalog.calls);
  const table=page.getByRole("table",{name:"Column definitions"});
  const search=page.getByRole("searchbox",{name:"Search tables and views"});
  const columns=async object=>{await action("Inspect "+object).click();await table.waitFor();};
  const refresh=()=>action("Refresh catalog").click();
  async function hold() { await set({hold:true,resolve:null}); }
  async function held() { await page.waitForFunction(()=>typeof window.catalog.resolve==="function"); }
  async function release() { await page.evaluate(()=>window.catalog.resolve()); }
  try {
    await page.addInitScript({content:`(${fileHost.toString()})();(${catalogHost.toString()})();`});
    await page.clock.install(); await page.goto(origin);
    await action("New connection").click(); await action("SQLite").click(); await action("Choose file…").click(); await action("Open database").click();
    await action("Browse tables").waitFor(); assert.equal((await calls()).length,0);
    await action("Browse tables").click(); await text("159 objects").waitFor();
    const discovery = await calls();
    assert.deepEqual(discovery.map(({cmd,args})=>[cmd,args.direction]),Array.from({length:7},(_,i)=>["sqlite_catalog_objects",i ? "next" : "first"]));
    assert((await page.getByRole("list",{name:"Tables and views"}).getByRole("listitem").count()) < 50);
    await assertCatalogFocus(tab("Database catalog"), action("Inspect table orders"));
    await action("Inspect table orders").press("End");
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="Inspect view quarterly_forecast");
    await search.fill("QUARTERLY"); await text("1 of 159 objects").waitFor();
    assert.deepEqual(await calls(),discovery);
    await hold(); await action("Inspect view quarterly_forecast").click(); await held();
    await search.fill("missing_name"); await text("No matching tables or views.").waitFor();
    await release(); await table.waitFor();
    await page.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    assert.equal(await search.evaluate(input=>input===document.activeElement),true,"the delayed column result preserves focus on the catalog search");
    assert.equal((await calls()).at(-1).args.pageId,"page7");
    await search.clear();
    await columns("table orders");
    await table.getByRole("row",{name:/warehouse_code/}).getByText("Position 2").waitFor();
    await table.getByRole("row",{name:/available/}).getByText("Undeclared").waitFor();
    await table.getByText("Generated · stored",{exact:true}).waitFor(); await text("Schema version 11").waitFor();
    await text("STRICT").waitFor(); await text("WITHOUT ROWID").waitFor();
    await action("Next columns").click(); await text("Columns 51–53").waitFor(); await table.getByRole("rowheader",{name:"stock_52",exact:true}).waitFor();
    await action("Previous columns").click(); await text("Columns 1–50").waitFor();
    const count=(await calls()).length;
    await tab("Connection").click(); await hold(); await tab("Connection").press("ArrowRight"); await held();
    await text("Checking catalog…").waitFor(); assert.equal(await table.count(),0);
    await release(); await table.waitFor(); const returned=(await calls()).slice(count);
    assert.deepEqual(returned.map(c=>c.cmd),["sqlite_catalog_validate"]);
    const cached=returned[0].args;
    assert.deepEqual(Object.keys(cached).sort(),["pageId","sessionId"]);
    // Repeated focus events while the first check is held keep the metadata hidden.
    await action("Inspect table orders").focus(); await hold();
    await page.evaluate(()=>{dispatchEvent(new Event("focus"));dispatchEvent(new Event("focus"));});
    await held(); await text("Checking catalog…").waitFor(); assert.equal(await table.count(),0);
    assert.equal((await calls()).length,count+2); await release(); await table.waitFor();
    assert.equal((await calls()).length,count+3);
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="Inspect table orders");
    await columns("view summary");
    assert.equal(await text("STRICT").count(),0); await columns("virtual table search"); await table.getByText("Hidden",{exact:true}).waitFor();
    await tab("Connection").click(); await set({version:12}); await tab("Database catalog").click();
    await page.getByRole("alert").getByText("Schema changed").waitFor();
    assert.equal(await action("Inspect table orders").count(),0); assert.equal(await table.count(),0);
    await action("Reload objects").click(); await text("Schema version 12").waitFor();
    await columns("table storage  tag · 2 spaces at character 8");
    await table.getByRole("rowheader",{name:"unit  label · 2 spaces at character 5"}).waitFor();
    await table.getByRole("cell",{name:"WARE  TYPE · 2 spaces at character 5"}).waitFor();
    const labels=await table.locator("bdi").allTextContents();
    assert(labels.includes("unit  label") && labels.includes("WARE  TYPE") && labels.includes('"line\\u0001unit"') && labels.includes('"RIGHT\\u{202E}TYPE"'));
    assert(await action("Inspect table storage tag").isVisible());
    await action('Inspect table "line\\tname" · tab at character 5').waitFor();
    const visualNames=await page.locator(".sc-list strong").allTextContents();
    assert.equal(new Set(visualNames).size,visualNames.length);
    await set({version:13}); await page.evaluate(()=>dispatchEvent(new Event("focus")));
    await page.getByRole("alert").getByText("Schema changed").waitFor(); assert.equal(await table.count(),0);
    await action("Reload objects").click(); await text("Schema version 13").waitFor(); await columns("table orders");
    await set({version:14}); await page.clock.fastForward(30_000);
    await page.getByRole("alert").getByText("Schema changed").waitFor(); assert.equal(await table.count(),0);
    await action("Reload objects").click(); await text("Schema version 14").waitFor(); await columns("table orders");
    await hold(); await page.evaluate(()=>dispatchEvent(new Event("focus"))); await held();
    const duringCheck = (await calls()).length;
    await tab("Connection").click(); await set({version:15}); await tab("Database catalog").click();
    await text("Checking catalog…").waitFor(); assert.equal(await table.count(),0);
    assert.equal((await calls()).length,duringCheck);
    await release(); await page.getByRole("alert").getByText("Schema changed").waitFor();
    assert.equal(await table.count(),0); await action("Reload objects").click(); await text("Schema version 15").waitFor();
    await set({failure:{kind:"busy",message:"The main schema is locked.",code:5,symbol:"SQLITE_BUSY"}}); await refresh();
    await text("SQLITE_BUSY · 5").waitFor(); await set({failure:null}); await action("Retry read").click(); await text("159 objects").waitFor();
    await set({failure:{kind:"limit",message:"Metadata exceeded the byte limit."}}); await action("Inspect table orders").click();
    await page.getByRole("alert").getByText("Metadata exceeds the limit").waitFor(); assert.equal(await table.count(),0);
    await set({empty:true,failure:null}); await refresh(); await text("No tables or views").waitFor();
    await set({empty:false,mismatch:true}); await refresh(); await text("Catalog page expired").waitFor(); assert.equal(await action("Inspect table orders").count(),0);
    await set({mismatch:false}); await action("Reload objects").click(); await action("Inspect table orders").waitFor();
    // A hidden tab must not accept or restore a late column reply.
    await hold(); await action("Inspect table orders").click(); await held(); await tab("Connection").click();
    await release(); await tab("Database catalog").click(); await text("159 objects").waitFor(); assert.equal(await table.count(),0);
    for(const [width,height] of [[360,640],[390,650],[568,350],[690,580],[800,600],[1024,768],[1440,900]]) {
      await page.setViewportSize({width,height}); await columns("table orders");
      const panel=page.getByRole("tabpanel",{name:"Database catalog"});
      assert(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      if(width<=690) {
        await table.getByText("NOT NULL · PK 2 · Ordinary").waitFor();
        await action("Objects").click(); await action("Inspect table orders").waitFor();
        await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="Inspect table orders");
      }
    }
    const commands=await calls();
    assert(commands.filter(c=>c.cmd==="sqlite_catalog_objects").every(({args})=>Object.keys(args).sort().join()==="direction,inventory,pageId,sessionId" && args.inventory));
    assert(commands.filter(c=>c.cmd==="sqlite_catalog_columns").every(({args})=>Object.keys(args).sort().join()==="columnsPageId,direction,objectId,pageId,sessionId"));
    assert(commands.every(({args})=>args.sessionId.startsWith("local-") && !JSON.stringify(args).includes(".sqlite3")));
    await hold(); await action("Inspect view summary").click(); await held();
    await page.evaluate(()=>{
      window.files.current={...window.files.current,state:"sqlite_closed",error:{kind:"replaced",message:"The selected file changed."}};
      dispatchEvent(new Event("focus"));
    });
    await text("File session ended").waitFor(); await release(); assert.equal(await table.count(),0);
    await action("Open connection receipt").click(); await action("Choose file again").click(); assert(await action("Open database").isDisabled());
  } finally { await page.close(); }
  await verifyExplorerCatalog(browser,origin,watch);
  console.log("SQLite catalog passed · receipt and Explorer entry, searchable virtualized inventory, lazy columns, schema and identity changes, busy recovery, late replies and seven responsive layouts.");
}

async function verifyExplorerCatalog(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}}); watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try {
    await page.addInitScript({content:`(${fileHost.toString()})();(${catalogHost.toString()})();
      const invoke = window.__TAURI_INTERNALS__.invoke;
      window.__TAURI_INTERNALS__.invoke = async (command,args) => command === "workspaces_list"
        ? {keys:["local-catalog"],limit:32} : invoke(command,args);`});
    await page.goto(origin);
    await button("New connection").click(); await button("SQLite").click(); await button("Choose file…").click(); await button("Open database").click();
    const explorer=page.getByRole("complementary",{name:"Explorer",exact:true});
    await explorer.getByRole("button",{name:/^fixture\.sqlite3/,expanded:true}).waitFor();
    const search = explorer.getByRole("searchbox",{name:"Search Explorer tables and views"});
    await search.waitFor();
    await explorer.getByRole("button",{name:"orders",exact:true}).waitFor();
    await search.fill("quarterly_forecast");
    const partial = explorer.getByText("No matches in the loaded objects.", {exact:true});
    const exhausted = explorer.getByText("No matching objects", {exact:true});
    const more = explorer.getByRole("button", {name:"Search more objects",exact:true});
    await partial.waitFor();
    assert.equal(await exhausted.count(), 0);
    const pageReads = () => page.evaluate(() => window.catalog.calls.filter(call => call.args.explorer).length);
    for (let loaded = await pageReads(); loaded < 7; loaded++) {
      await more.click();
      await page.waitForFunction(count => window.catalog.calls.filter(call => call.args.explorer).length === count, loaded + 1);
    }
    await explorer.getByRole("button", {name:"quarterly_forecast",exact:true}).waitFor();
    assert.equal(await more.count(), 0);
    await search.fill("missing");
    await exhausted.waitFor();
    assert.equal(await partial.count(), 0);
    assert.equal(await pageReads(), 7);
    await explorer.getByRole("button",{name:"Database catalog",exact:true}).click();
    await page.getByRole("searchbox",{name:"Search tables and views"}).fill("quarterly_forecast");
    await button("Inspect view quarterly_forecast").click();
    await page.getByRole("table",{name:"Column definitions"}).waitFor();
    const reads = await page.evaluate(() => window.catalog.calls.filter(call => call.cmd === "sqlite_catalog_objects"));
    assert(reads.some(call => call.args.explorer));
    assert(reads.some(call => !call.args.explorer));
  } finally { await page.close(); }
}
