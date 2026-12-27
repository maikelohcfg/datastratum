import assert from "node:assert/strict";

// Simulate saved IPC responses and delayed or misdirected replies. Native fixture tests check the projection itself.
export function bridge() {
  window.isTauri = true;
  const state = window.erFixture = { delay: "", wrong: false, calls: [] };
  const tableNames = ["orders", "Customer Accounts", "notes", "other", ...Array.from({length:7}, (_,i) => "line_" + i)];
  const mkReceipt = (id, n, count) => ({ id, sequence:n, previousSequence:null, previousFingerprint:null, connectionId:"saved-pg", connectionRevision:1,
    connectionName:"Fixture staging", database:"fixture_db", schema:"dispatch", role:id === "limited" ? "ds_limited" : "ds_reader", server:"warehouse.example:5544", ...(id === "limited" ? {} : {serverVersion:"16.16 (Debian 16.16-1.pgdg12+1)"}),
    capturedAt:"2026-12-01T14:00:00Z", formatVersion:1, fingerprint:String(n).repeat(64), coverage:id === "limited" ? "limited" : "captured_scope",tableCount:count,definitionCount:count*3 });
  const receipts = [mkReceipt("full",1,tableNames.length),mkReceipt("limited",2,1),mkReceipt("empty",3,0)];
  const target = {connectionId:"saved-pg",connectionRevision:2,sessionId:"live",connectionName:"Fixture staging",database:"fixture_db",schema:"dispatch",host:"localhost",port:5432,engine:"PostgreSQL 16.16",transaction:"Idle",environment:"Staging"};
  const key = (source,name,state,targetSchema,target) => ({source,name,state,targetSchema,target});
  const edges = [key("orders","orders_customer_fk","captured","dispatch","Customer Accounts"),
    key("orders","orders_carrier_fk","external","freight","carriers"),key("orders","parent_order","captured","dispatch","orders"),
    key("orders","deferred_order","definition_only",null,null),...tableNames.slice(4).map(t => key(t,"order_fk","captured","dispatch","orders"))];
  const names = id => id === "limited" ? ["orders"] : id === "empty" ? [] : tableNames;
  const node = name => ({name,primaryKey:[name === "Customer Accounts" ? "Account, no" : "id"],columnCount:2});
  const columns = table => [{name:table === "Customer Accounts" ? "Account, no" : "id",nativeType:"bigint",nullable:false,defaultExpression:null},
    {name:"region",nativeType:"text",nullable:true,defaultExpression:null}];
  window.__TAURI_INTERNALS__ = { async invoke(command,args={}) {
    state.calls.push({command,args});
    if (command === "workbench_context") return sessionStorage.getItem("er-connected") ? {state:"connected",target} : {state:"disconnected"};
    if (["profiles_list","shell_ready","export_list","export_jobs_list"].includes(command)) return [];
    if (command === "schema_objects") return {context:{...target,operationId:"read"},schema:"dispatch",objects:[],nextAfter:null};
    if (command === "snapshot_list") return {offset:0,nextOffset:null,items:receipts};
    const r = receipts.find(r => r.id === args.snapshotId);
    if (!r) throw Error("Unexpected command " + command);
    const tables = names(r.id);
    if (command === "snapshot_tables") return {...args,items:tables.map(name => ({name,columnCount:2,keyCount:1,indexCount:0})),nextOffset:null};
    if (command === "snapshot_definitions") return {...args,columns:args.section === "columns" ? columns(args.table) : [],indexes:[],keys:[],nextOffset:null};
    assertRequest(args.fingerprint === r.fingerprint);
    const keys = r.id === "limited" ? [key("orders","restricted_fk","hidden",null,null)] : edges;
    if (command === "snapshot_er_page") {
      const focus = args.focus ?? tables[0] ?? null;
      const all = keys.filter(k => k.source === focus || (k.state === "captured" && k.target === focus));
      const drawn = all.filter(k => k.target !== null);
      const graph = [...drawn.filter(k => k.source !== focus).slice(0,3), ...drawn.filter(k => k.source === focus).slice(0,3)];
      const filtered = all.filter(k => [k.source,k.name,k.target].some(v => v?.toLowerCase().includes(args.filter.toLowerCase())));
      const nodes = new Set([focus,...graph.flatMap(k => k.state === "captured" ? [k.source,k.target] : [k.source])]);
      const items = filtered.slice(args.offset,args.offset+4);
      return {snapshotId:r.id,fingerprint:r.fingerprint,focus,tables,nodes:tables.filter(t => nodes.has(t)).map(node),graph,items,
        total:all.length,mapped:drawn.length,filtered:filtered.length,offset:args.offset,nextOffset:filtered.length > args.offset+4 ? args.offset+4 : null};
    }
    if (command === "snapshot_er_columns") return {...args,section:"columns",columns:columns(args.table).slice(args.offset,args.offset+1),keys:[],indexes:[],nextOffset:args.offset ? null : 1};
    if (command === "snapshot_er_detail") {
      const k = keys.find(k => k.name === args.name && k.source === args.source);
      assertRequest(!!k);
      if (state.delay === k.name) { state.delay=""; await new Promise(resolve => setTimeout(resolve,350)); }
      const pairs = k.target === null ? [] : k.name === "orders_customer_fk" ? [{source:"region",target:"Region"},{source:"customer_no",target:"Account, no"}] : [{source:"id",target:"id"}];
      const definition = k.state === "hidden" ? null : k.state === "definition_only" ? "FOREIGN KEY (id) REFERENCES other(id) DEFERRABLE NOT VALID" :
        k.name === "orders_customer_fk" ? 'FOREIGN KEY (region, customer_no) REFERENCES dispatch."Customer Accounts"("Region", "Account, no")' : "FOREIGN KEY (id) REFERENCES " + k.target + "(id)";
      const result = {snapshotId:r.id,fingerprint:r.fingerprint,key:k,pairs,definition};
      if (state.wrong) {state.wrong=false;result.fingerprint=receipts[2].fingerprint;}
      return result;
    }
    throw Error("Unexpected command " + command);
  }};
  function assertRequest(condition) { if (!condition) throw Error("Wrong saved diagram request"); }
}

export async function verifyPhysicalEr(browser,origin,watch) {
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page); await page.addInitScript(bridge);
  const button = (name,scope=page) => scope.getByRole("button",{name,exact:true});
  const snapshots = page.getByRole("region",{name:"PostgreSQL schema snapshots"});
  const panel = page.getByRole("region",{name:"PostgreSQL physical ER diagram"});
  const relations = panel.getByRole("region",{name:"Relationship list"});
  const inspect = panel.getByRole("region",{name:"Relationship details"});
  const tab = name => page.getByRole("tab",{name,exact:true});
  const note = (text,scope=panel) => scope.getByText(text,{exact:true}).first().waitFor();
  const open = async id => { await snapshots.getByLabel("Saved captures").selectOption(id); await button("Open physical diagram",snapshots).click(); await panel.waitFor(); };
  const set = (field,value) => page.evaluate(([k,v])=>window.erFixture[k]=v,[field,value]);
  try {
    await page.goto(origin); await button("Saved schema snapshots").click(); await open("full");
    await note("Ordered column pairs"); await note("Account, no",inspect); await note("Snapshot 01");
    await note("PostgreSQL 16.16 (Debian 16.16-1.pgdg12+1)"); assert.equal(await panel.getByText(/warehouse\.example/).count(),0);
    await panel.locator("summary[aria-label='Snapshot fingerprint']").click(); await note("1".repeat(64));
    const graph = panel.getByRole("group",{name:"Directed graph of visible foreign keys"});
    assert.equal(await graph.locator(".er-route").count(),6);
    await note("Physical ER diagram"); assert(await button("View relationships",panel).isVisible());
    const edge = button("Inspect foreign key orders_carrier_fk on orders",graph);
    await edge.focus(); await page.keyboard.press("Enter"); await note("freight.carriers",inspect);
    assert(await inspect.getByRole("heading",{name:"orders_carrier_fk"}).evaluate(el=>el===document.activeElement));
    await set("delay","orders_customer_fk"); await button("Inspect foreign key orders_customer_fk on orders",graph).click();
    await button("Inspect foreign key parent_order on orders",graph).press("Space"); await note("parent_order",inspect);
    await page.waitForTimeout(400); assert.equal(await inspect.getByText("Account, no").count(),0);
    const accounts = button('Inspect table dispatch."Customer Accounts"',graph);
    await accounts.focus(); await page.keyboard.press("Enter");
    const table = panel.getByRole("region",{name:"Table details"});
    await note("bigint",table); await button("Next",table).click();await note("region",table);
    await button("Focus this table",table).click();assert.equal(await panel.getByLabel("Focus table").inputValue(),"Customer Accounts");
    await tab("Schema snapshots").click(); await tab("Physical diagram").click();
    assert.equal(await panel.getByLabel("Focus table").inputValue(),"Customer Accounts");
    await tab("Schema snapshots").click(); await button("Open physical diagram",snapshots).click();
    await note("Ordered column pairs",inspect); assert.equal(await panel.getByLabel("Focus table").inputValue(),"orders");
    await panel.getByLabel("Focus table").selectOption("notes"); await note("No captured foreign keys touch this table.");
    await panel.getByLabel("Focus table").selectOption("orders"); await button("View relationships",panel).click(); await note("1–4 of 11",relations);
    await button("deferred_order",relations).click(); await note("FOREIGN KEY (id) REFERENCES other(id) DEFERRABLE NOT VALID",inspect);
    await button("Next",relations).click(); await note("5–8 of 11",relations);
    await button("order_fk",relations).nth(1).click(); await note("dispatch.line_1",inspect);
    await button("Next",relations).click(); await note("9–11 of 11",relations);assert(await button("Next",relations).isDisabled());
    await panel.getByLabel("Filter",{exact:true}).fill("carriers"); await note("1–1 of 1",relations);
    await set("wrong",true);await button("orders_carrier_fk",relations).click(); await inspect.getByRole("status").filter({hasText:"The diagram response does not belong to the selected snapshot or relationship."}).waitFor();
    await button("Try again",inspect).click();await note("The referenced table is outside this capture. Its columns and constraints require a separate observation.",inspect);
    await button("Diagram",panel).click(); await button("Zoom in",panel).click(); await panel.locator(".er-legend").filter({hasText:"125%"}).waitFor();
    const viewport = panel.getByRole("region",{name:/Diagram viewport/});
    for (let i=0;i<4;i++) await button("Zoom in",panel).click();
    await viewport.focus();await page.keyboard.press("ArrowRight");assert((await viewport.evaluate(el=>el.scrollLeft))>0);
    await button("Fit",panel).click();assert.equal(await viewport.evaluate(el=>el.scrollLeft),0);
    for (const [width,height] of [[1440,900],[1100,700],[820,630],[760,500],[620,700],[390,844],[360,640]]) {
      await page.setViewportSize({width,height});
      assert(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Physical diagram overflows at "+width);
      await button("Relationships",panel).click(); assert(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      await button("Diagram",panel).click();
    }
    await tab("Physical diagram").press("Delete"); await open("limited");
    await note("PostgreSQL version unavailable");assert.equal(await panel.getByText(/warehouse\.example/).count(),0);
    await note("1–1 of 1",relations);await button("restricted_fk",relations).click();await note("Unavailable in snapshot",inspect);
    assert.equal(await inspect.getByText(/freight|carriers|Native definition/).count(),0);
    await tab("Schema snapshots").click();await open("empty"); await note("No tables were visible in this capture.");
    assert.equal(await panel.getByRole("combobox").count(),0);
    await page.setViewportSize({width:1440,height:900});await page.evaluate(()=>sessionStorage.setItem("er-connected","1"));await page.reload();
    await button("dispatch",page.getByRole("complementary",{name:"Workspace navigation"})).click();await button("Saved captures",snapshots).click();
    await note("Earlier connection revision",snapshots);await open("full");await note("Fixture staging · Revision 1",page.getByRole("tabpanel",{name:"Physical diagram"}));await note("Ordered column pairs",inspect);
    assert.equal(await page.evaluate(()=>window.erFixture.calls.filter(c=>c.command==="snapshot_start" || c.command.startsWith("query_execute")).length),0);
    console.log("Physical ER diagram passed · saved and earlier captures, composite pairs, external and hidden targets, preserved native text, stale detail, loops, bounded graph, keyboard, pagination, zoom, seven widths.");
  } finally {await page.close();}
}
