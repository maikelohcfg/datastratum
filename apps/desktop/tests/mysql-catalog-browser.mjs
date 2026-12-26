import assert from "node:assert/strict";
import { assertCatalogFocus } from "./compact-grid-browser.mjs";
import { mysqlProfileHost } from "./mysql-profile-browser.mjs";

function catalogHost() {
  const profile = window.mysqlProfiles, original = window.__TAURI_INTERNALS__.invoke;
  const fixture = window.mysqlCatalog = { calls:[], list:"fixture", listError:null, columnError:null, retired:null };
  let sequence = 0, listed = null;
  const fault = (kind, message, code = null, sqlstate = null) => ({kind,message,code,sqlstate});
  fixture.retire = (kind, expire) => {
    if (expire && profile.target) profile.expire(profile.target.connectionId);
    fixture.retired = kind; profile.target = null; listed = null;
  };
  function objects() {
    const table = name => ({name,objectType:"BASE TABLE",engine:"InnoDB"});
    if (fixture.list === "empty") return [];
    if (fixture.list === "spaces") return ["sales  totals","sales totals","tax\t rate","tax\trate"].map(table);
    if (fixture.list === "pages") return [...Array.from({length:26},(_,index) => table("sim_account_" + String(index+1).padStart(2,"0"))),
      {name:"sim_visible_totals",objectType:"VIEW",engine:null}];
    return [table("fixture_type_samples")];
  }
  function columns(object, maria) {
    if (object.name === "sales  totals") return ["unit  price","unit price"].map((name,index) => ({ordinal:index+1,name,nativeType:"decimal(12,2)",nullable:false,primaryKeyOrdinal:null}));
    if (object.name === "sim_account_01") return Array.from({length:53}, (_,index) =>
      ({ordinal:index+1,name:"field_" + String(index+1).padStart(2,"0"),nativeType:"int",nullable:true,primaryKeyOrdinal:index < 2 ? 2-index : null}));
    const schema = object.objectType === "VIEW" ? [["visible_total","decimal(38,18)",true,null]]
      : [["id",maria ? "int(11)" : "int",false,1],["unsigned_value",maria ? "bigint(20) unsigned" : "bigint unsigned",false,null],
        ["exact_value","decimal(38,18)",false,null],["binary_value","varbinary(8)",true,null],["local_time","datetime(6)",false,null],["notes","varchar(40)",true,null]];
    return schema.map(([name,nativeType,nullable,primaryKeyOrdinal],index) => ({ordinal:index+1,name,nativeType,nullable,primaryKeyOrdinal}));
  }
  window.__TAURI_INTERNALS__.invoke = async (command, args={}) => {
    if (command === "workbench_context" && fixture.retired && !profile.target) return {state:"profile_closed",changed:fixture.retired==="revised"};
    if (command !== "mysql_catalog_objects" && command !== "mysql_catalog_columns") {
      const result = await original(command,args);
      if (command === "profile_connect" && result.state === "connected") {fixture.retired=null;listed=null;}
      return result;
    }
    fixture.calls.push({command,args:structuredClone(args)});
    const {source,after} = args, target = profile.target;
    if (!target || target.connectionId !== source?.connectionId || target.connectionRevision !== source.connectionRevision
      || target.sessionId !== source.sessionId || target.database !== source.database) throw fault("closed","The owning session ended.");
    const listing = command === "mysql_catalog_objects";
    const error = listing ? fixture.listError : fixture.columnError;
    if (error) {
      if (error.kind === "closed" || error.kind === "revised") fixture.retire(error.kind,false);
      throw structuredClone(error);
    }
    let result;
    if (listing) {
      const remaining = objects().filter(row=>after===null || row.name>after), rows=remaining.slice(0,25);
      listed = {pageId:"page-"+ ++sequence,objects:rows};
      result = {source,...listed,after,nextAfter:remaining.length>rows.length ? rows.at(-1).name : null};
    } else {
      const object = listed?.objects.find(row=>row.name===args.objectName);
      if (listed?.pageId !== args.pageId || !object) throw fault("stale_page","This listed object is no longer current.");
      const remaining = columns(object,target.mysqlIdentity.family === "mariadb").filter(row=>row.ordinal>(after??0)), rows=remaining.slice(0,50);
      result = {source,pageId:listed.pageId,object,after,nextAfter:remaining.length>rows.length ? rows.at(-1).ordinal : null,columns:rows};
    }
    if (fixture.corrupt === "source") result.source={...source,database:"another_database"};
    if (fixture.corrupt === "page") result.pageId="another-page";
    if (fixture.corrupt === "object") result.object={...result.object,name:"another_object"};
    if (fixture.corrupt === "order") result.columns[1].ordinal=result.columns[0].ordinal;
    if (fixture.defer === command) {
      fixture.defer=null;
      await new Promise(resolve=>{fixture.release=()=>{fixture.release=null;resolve();};});
    }
    return structuredClone(result);
  };
}
export async function openMysqlCatalogSession(page, origin, family, user = "ds_profile_reader", environment) {
  await page.addInitScript({content:"("+mysqlProfileHost.toString()+")();("+catalogHost.toString()+")();"});
  await page.goto(origin);
  const button=name=>page.getByRole("button",{name,exact:true});
  await button("New connection").click(); await button(family).click();
  await page.getByLabel("Profile name",{exact:true}).fill("Fixture development");
  if(environment)await page.getByLabel("Environment",{exact:true}).selectOption(environment);
  await page.getByLabel("Database host",{exact:true}).fill("fixture.local");
  await page.getByLabel("Target database",{exact:true}).fill("datastratum_fixture");
  await page.getByLabel("Database user",{exact:true}).fill(user);
  await button("Enter password…").click();
  await page.getByText("Credential ready for this draft",{exact:true}).waitFor();
  await button("Save profile").click(); await button("Connect").click();
  await page.getByRole("heading",{name:"Database connection",exact:true}).waitFor();
}
async function exercise(browser, origin, watch, family) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);
  try {
    await openMysqlCatalogSession(page,origin,family);
    const button=name=>page.getByRole("button",{name,exact:true}), tab=name=>page.getByRole("tab",{name,exact:true});
    const heading=name=>page.getByRole("heading",{name,exact:true});
    const pagerButton=(group,name)=>page.getByRole("group",{name:group,exact:true}).getByRole("button",{name,exact:true});
    const text=(id,value)=>page.waitForFunction(([id,value])=>document.getElementById(id)?.textContent===value,[id,value]);
    const focus=id=>page.waitForFunction(id=>document.activeElement.id===id,id);
    const set=value=>page.evaluate(value=>Object.assign(window.mysqlCatalog,value),value);
    const calls=()=>page.evaluate(()=>window.mysqlCatalog.calls);
    const table=name=>page.getByRole("table",{name:"Column structure of "+name,exact:true});
    const read=button("Browse objects"), refresh=button("Refresh catalog"), sample=button("Inspect table fixture_type_samples");
    const list=page.locator(".mc-object-content"), detail=page.locator(".mc-detail");
    const source=await page.evaluate(()=>{
      const {connectionId,connectionRevision,sessionId,database}=window.mysqlProfiles.target;
      return {connectionId,connectionRevision,sessionId,database};
    });
    assert.deepEqual(await calls(),[]);
    assert.equal(await tab("Database catalog").count(),0);
    await read.click(); await sample.waitFor(); await text("detail-title","Select an object");
    assert.deepEqual(await calls(),[{command:"mysql_catalog_objects",args:{source,after:null}}]);
    await assertCatalogFocus(tab("Database catalog"),sample);
    await sample.click(); await table("fixture_type_samples").waitFor(); await focus("detail-title");
    assert.deepEqual(await page.locator(".mc-type").allTextContents(),[family==="MariaDB"?"int(11)":"int",family==="MariaDB"?"bigint(20) unsigned":"bigint unsigned",
      "decimal(38,18)","varbinary(8)","datetime(6)","varchar(40)"]);
    assert.deepEqual(await page.locator("tbody .mc-null").allTextContents(),["No","No","No","Yes","No","Yes"]);
    assert.deepEqual(await page.locator("#object-facts dd").allTextContents(),["BASE TABLE","InnoDB"]);
    assert.equal(await page.getByRole("img",{name:"PRIMARY KEY · position 1"}).count(),1);
    await text("column-count","6 visible columns · Page 1");await text("object-count","1 object · Page 1");
    for(const [width,height] of [[1440,900],[1100,760],[820,640],[760,500],[690,500],[390,844],[360,640]]){
      await page.setViewportSize({width,height});
      assert.ok(await page.locator("#mysql-catalog").evaluate(el=>{
        const boxes=[el,...el.querySelectorAll(".mc-header,.mc-detail,.mc-objects,.mc-columns,table,.mc-object-row")].filter(e=>e.getClientRects().length);
        return document.documentElement.scrollWidth<=innerWidth+1 && document.documentElement.scrollHeight<=innerHeight+1
          && boxes.every(e=>e.scrollWidth<=e.clientWidth+2);
      }),"Catalog fits "+width+"×"+height);
      if(width<=690) {
        assert.ok(await page.locator(".mc-compact-info").first().isVisible());
        assert.equal(await page.getByRole("img",{name:"PRIMARY KEY · position 1"}).count(),1);
        await button("Objects").click(); await sample.waitFor();
        await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="Inspect table fixture_type_samples");
        await sample.click(); await table("fixture_type_samples").waitFor();
      }
    }
    await page.setViewportSize({width:1440,height:900});
    if(family==="MariaDB"){
      await tab("Connection").click();await button("Connection profile").click();await button("Disconnect").click();await button("Connect").waitFor();
      await button("Close connection setup").click();assert.equal(await page.locator(".mysql-shell").count(),0);
      return;
    }
    await set({list:"pages"}); await refresh.click(); await text("object-count","25 objects · Page 1");
    assert.equal(await page.locator(".mc-object-row").count(),25);assert.ok(await button("Previous objects").isDisabled());
    await button("Inspect table sim_account_01").click(); await text("column-count","50 visible columns · Page 1");
    assert.equal(await page.getByRole("img",{name:"PRIMARY KEY · position 2"}).count(),1);
    await list.evaluate(el=>{el.scrollTop=155;}); await detail.evaluate(el=>{el.scrollTop=250;});
    const scroll=[await list.evaluate(el=>el.scrollTop),await detail.evaluate(el=>el.scrollTop)];assert.ok(scroll.every(v=>v>0));
    const beforeTabs=(await calls()).length;
    await tab("Database catalog").press("Home"); await tab("Connection").waitFor(); await read.click(); await table("sim_account_01").waitFor();
    assert.deepEqual([await list.evaluate(el=>el.scrollTop),await detail.evaluate(el=>el.scrollTop)],scroll);
    await tab("Database catalog").press("ArrowLeft"); await tab("Connection").press("ArrowRight"); await table("sim_account_01").waitFor();
    assert.equal((await calls()).length,beforeTabs);
    await pagerButton("50 visible columns · Page 1","Next columns").click();await text("column-count","3 visible columns · Page 2");assert.equal(await page.locator("tbody .mc-order").first().textContent(),"51");
    assert.ok(await pagerButton("3 visible columns · Page 2","Next columns").isDisabled());await button("Previous columns").click();await text("column-count","50 visible columns · Page 1");
    await pagerButton("25 objects · Page 1","Next objects").click();await text("object-count","2 objects · Page 2");await text("detail-title","Select an object");
    assert.ok(await pagerButton("2 objects · Page 2","Next objects").isDisabled());await button("Inspect view sim_visible_totals").click();await table("sim_visible_totals").waitFor();
    assert.deepEqual(await page.locator("#object-facts dd").allTextContents(),["VIEW","Not reported"]);
    await button("Previous objects").click();await text("object-count","25 objects · Page 1");assert.equal(await page.locator("tbody").count(),0);
    const held=()=>page.waitForFunction(()=>!!window.mysqlCatalog.release);
    const release=()=>page.evaluate(()=>window.mysqlCatalog.release());
    await set({defer:"mysql_catalog_objects"}); await refresh.click(); await held();
    await page.locator("#mysql-catalog-query").focus(); await release();
    await text("object-count","25 objects · Page 1");
    assert.equal(await page.evaluate(()=>document.activeElement.id),"mysql-catalog-query");
    await set({defer:"mysql_catalog_columns"}); await button("Inspect table sim_account_01").click(); await held();
    const nextRow=button("Inspect table sim_account_02");
    await nextRow.focus(); await release(); await table("sim_account_01").waitFor();
    assert.ok(await nextRow.evaluate(row=>row===document.activeElement));
    await set({defer:"mysql_catalog_columns"});await button("Inspect table sim_account_01").click();await held();
    await button("Inspect table sim_account_02").click();await table("sim_account_02").waitFor();await release();
    await text("detail-title","sim_account_02");assert.equal(await page.locator("tbody tr").count(),6);
    for(const bad of ["object","page","source","order"]){
      await set({corrupt:bad});await button("Inspect table sim_account_01").click();await heading("Metadata read unavailable").waitFor();
      assert.equal(await table("sim_account_01").count(),0);
    }
    await set({corrupt:null});const fault=(kind,code=null,sqlstate=null)=>({kind,code,sqlstate,message:"Fixture scoped diagnostic."});
    for(const [kind,label] of [["gone","Object no longer visible"],["stale_page","Object listing changed"],["limit","Column definition exceeds the limit"],["denied","Metadata request denied"]]){
      await set({columnError:fault(kind,kind==="denied"?1142:null,kind==="denied"?"42000":null)});
      await button("Inspect table sim_account_01").click();await heading(label).waitFor();assert.equal(await page.locator("tbody").count(),0);
      if(kind==="gone"||kind==="stale_page"){
        await button("Reload objects").click();await text("detail-title","Select an object");
      }
      if(kind==="denied") await page.getByText("1142 · SQLSTATE 42000",{exact:true}).waitFor();
    }
    await set({list:"empty",columnError:null}); await refresh.click();await heading("No visible objects").waitFor();assert.equal(await page.locator(".mc-object-row").count(),0);
    await set({list:"spaces"});await refresh.click();
    const spacedRow=button(/^Inspect table sales\s+totals · 2 spaces at character 6$/), ordinaryRow=button("Inspect table sales totals");
    await spacedRow.waitFor();
    assert.equal(await ordinaryRow.count(),1,"The ordinary one-space action has its own accessible name");
    assert.equal(await spacedRow.count(),1,"The two-space action can be selected by its accessible name alone");
    await button(/^Inspect table tax\s+rate · tab at character 4, space at character 5$/).waitFor();
    await button(/^Inspect table tax\s+rate · tab at character 4$/).waitFor();
    const widths = locator => locator.evaluateAll(nodes => nodes.map(node => {
      const range=document.createRange();range.selectNodeContents(node);return range.getBoundingClientRect().width;
    }));
    const names=await widths(list.locator("bdi"));assert.ok(names[0]>names[1],"Two spaces remain visible in a listed object name");
    await spacedRow.click();
    await heading(/^sales\s+totals · 2 spaces at character 6$/).waitFor();
    const spacedTable=page.getByRole("table",{name:/^Column structure of sales\s+totals · 2 spaces at character 6$/});
    await spacedTable.getByRole("rowheader",{name:/^unit\s+price · 2 spaces at character 5$/}).waitFor();
    assert.equal(await spacedTable.getByRole("rowheader",{name:"unit price",exact:true}).count(),1);
    const fields=await widths(page.locator("tbody .mc-field bdi"));assert.ok(fields[0]>fields[1],"Two spaces remain visible in a column name");
    const spaceWidths=await page.locator("#detail-title bdi").evaluate(node=>{
      const text=node.firstChild, start=text.textContent.indexOf("  ");
      return [start,start+1].map(offset=>{const range=document.createRange();range.setStart(text,offset);range.setEnd(text,offset+1);return range.getBoundingClientRect().width;});
    });assert.ok(spaceWidths.every(width=>width>0),"The structure heading preserves both spaces");
    assert.equal((await calls()).at(-1).args.objectName,"sales  totals");
    await ordinaryRow.click();await heading("sales totals").waitFor();await table("sales totals").waitFor();
    assert.equal((await calls()).at(-1).args.objectName,"sales totals");
    await set({listError:fault("denied",1142,"42000")});await refresh.click();await heading("Metadata request denied").waitFor();await page.getByText("1142 · SQLSTATE 42000",{exact:true}).waitFor();
    await set({listError:fault("limit")});await refresh.click();await heading("Object metadata exceeds the limit").waitFor();
    await set({list:"fixture",listError:null,defer:"mysql_catalog_objects"});const beforeRead=(await calls()).length;
    await refresh.click(); await held(); assert.ok(await refresh.isDisabled());
    await tab("Connection").click();await read.click();assert.equal((await calls()).length,beforeRead+1);
    await page.evaluate(()=>{window.mysqlCatalog.retire("revised",true);window.dispatchEvent(new Event("focus"));});
    await heading("Saved profile changed").waitFor();await release();assert.ok(await refresh.isDisabled());assert.equal(await page.locator(".mc-object-row,tbody").count(),0);
    await page.getByText("Previously reported · MySQL 8.4.13",{exact:true}).waitFor();
    await button("Open saved profile").click();await page.getByText("Profile revision 2",{exact:true}).waitFor();
    await button("Enter password…").click();await button("Save profile").click();await button("Connect").click();
    await heading("Database connection").waitFor();assert.equal(await tab("Database catalog").count(),0);
    const afterReconnect=(await calls()).length;await read.click();await sample.waitFor();
    assert.equal((await calls()).length,afterReconnect+1);
    await set({columnError:fault("closed",3024,"HY000")});await sample.click();await heading("Connection closed").waitFor();await heading("Structure unavailable").waitFor();
    await page.getByText("3024 · SQLSTATE HY000",{exact:true}).waitFor();await list.getByText("Fixture scoped diagnostic.",{exact:true}).waitFor();
    assert.equal(await page.locator(".mc-object-row,tbody").count(),0);assert.ok(await refresh.isDisabled());
    await button("Open saved profile").click();await page.getByRole("dialog",{name:"Edit connection"}).waitFor();
    assert.ok((await calls()).every(({command,args})=>Object.keys(args).sort().join(",") === (command==="mysql_catalog_objects"?"after,source":"after,objectName,pageId,source")));
  }finally{await page.close();}
}
export async function verifyMysqlCatalog(browser, origin, watch) {
  for(const family of ["MySQL","MariaDB"]) await exercise(browser,origin,watch,family);
  console.log("MySQL and MariaDB catalog passed · explicit saved-session reads, exact native columns and keys, independent paging, retired sources, and seven responsive layouts");
}
