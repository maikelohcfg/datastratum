import assert from "node:assert/strict";

// IPC fixtures exercise the compiled workbench. The PostgreSQL and installed desktop
// acceptance suites verify the actual statistics permissions and native observation.
export function bridge() {
  window.isTauri = true;
  const target = {connectionId:"pg-A",connectionRevision:3,sessionId:"session-A",connectionName:"Staging database",
    database:"dispatch_db",schema:"dispatch",engine:"PostgreSQL",environment:"Staging",transaction:"Idle",host:"localhost",port:5432};
  const f = window.adminFixture = {target,connected:true,mode:"normal",role:"ds_reader",reads:[],id:0,denied:false,denyScopes:false,
    limited:false,ended:false,tableOid:123,started:"2026-12-01T14:10:34.456781Z",delay:false};
  window.__TAURI_INTERNALS__ = {async invoke(cmd,args={}) {
    if (cmd === "workbench_context") return f.connected ? {state:"connected",target:{...target}} : {state:"profile_closed",changed:true};
    if (["profiles_list","shell_ready","export_list","export_jobs_list"].includes(cmd)) return [];
    if (cmd === "schema_objects") return {schema:target.schema,context:{...target,operationId:"schema"},objects:[],nextAfter:null};
    if (cmd !== "pg_admin_observe") throw Error("Unexpected administration command " + cmd);
    const {source,previousObservationId} = args;
    for (const k of ["connectionId","connectionRevision","sessionId","database"]) if (source[k] !== target[k]) throw Error("Wrong authority " + k);
    if (Object.keys(source).length !== 4) throw Error("Unexpected authority field");
    f.reads.push({source:{...source},previousObservationId});
    const n = ++f.id;
    if (f.mode !== "normal" && f.mode !== "wrong") {
      throw {kind:f.mode === "denied" ? "denied" : f.mode === "stale" ? "stale" : "unavailable",
        sqlstate:f.mode === "denied" ? "42501" : null,message:"Could not read administration metadata.",
        retainForObservation:f.mode === "transient" || f.mode === "denied" ? previousObservationId : "another_observation"};
    }
    const backendPid = 4500+n;
    const mk = (pid,login,readable,state,waitType,waitEvent,startedAt) => ({pid,login,isSelf:pid === backendPid,readable,state,waitType,waitEvent,startedAt});
    const self = mk(backendPid,"ds_auth",true,"active",null,null,"2026-12-01T14:12:24.123455Z");
    const worker = f.role === "stats_reader" ? mk(4402,"ds_worker",true,"active","Timeout","PgSleep",f.started) : mk(4402,"ds_worker",false,null,null,null,null);
    const extra = Array.from({length:6},(_,i)=>mk(4800+i,"ds_batch",true,"idle","Client","ClientRead",f.started));
    const observedAt = "2026-12-01T14:" + String(10+n).padStart(2,"0") + ":24.127582Z";
    const sessions = [...(!f.ended ? [mk(4401,"ds_auth",true,"idle","Client","ClientRead",f.started)] : []),worker,self,...extra];
    const priv = (name,granted,columnGrant=false) => ({name,granted,columnGrant});
    const scopes = [{kind:"database",schema:null,oid:123,name:target.database,privileges:[priv("CONNECT",true),priv("CREATE",false),priv("TEMPORARY",false)]},
      {kind:"schema",schema:null,oid:102,name:"dispatch",privileges:[priv("USAGE",true),priv("CREATE",false)]},
      {kind:"table",schema:"dispatch",name:"orders",oid:f.tableOid,privileges:[priv("SELECT",true),priv("INSERT",false),priv("UPDATE",false,true),priv("DELETE",false)]}];
    const denied = {kind:"denied",message:"Access denied by PostgreSQL.",sqlstate:"42501"};
    const result = {source:{...source},observationId:"observation-"+n,data:{observedAt,backendPid,server:{database:target.database,
      login:"ds_auth",role:f.role,version:"16.16 (Debian)",versionNumber:"160016",encoding:"UTF8",timeZone:"UTC",startedAt:"2026-12-01T13:50:02Z",
      inRecovery:false,readOnly:true},sessions:f.denied ? [] : sessions,sessionsLimited:f.limited,sessionsError:f.denied ? denied : null,
      scopes:f.denyScopes ? [] : scopes,scopesLimited:f.limited,scopesError:f.denyScopes ? denied : null}};
    if (f.mode === "wrong") result.source.connectionRevision++;
    if (f.delay) { f.delay=false; await new Promise(resolve=>{f.release=resolve;}); }
    return result;
  }};
}
export async function verifyPostgresAdmin(browser,origin,watch) {
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page); await page.addInitScript(bridge);
  const panel = page.getByRole("region",{name:"PostgreSQL administration"});
  const nav = page.getByRole("complementary",{name:"Workspace navigation"});
  const roster = panel.getByRole("tabpanel",{name:"Sessions"});
  const grants = panel.getByRole("tabpanel",{name:"Privileges"});
  const inspector = roster.getByRole("complementary",{name:"Session details"});
  const b = (name,scope=panel)=>scope.getByRole("button",{name,exact:true});
  const section = (name)=>panel.getByRole("tab",{name,exact:true});
  const note = (str,scope=panel)=>scope.getByText(str,{exact:true}).first().waitFor();
  const set = (fields)=>page.evaluate(fields=>Object.assign(window.adminFixture,fields),fields);
  const count = ()=>page.evaluate(()=>window.adminFixture.reads.length);
  const refresh = async (fields={})=>{await set(fields);await b("Refresh").click();await page.waitForFunction(()=>!document.querySelector(".adm-reading"));};
  const reset = ()=>page.getByRole("button",{name:"Administration",exact:true}).click();
  try {
    await page.goto(origin); await b("dispatch_db",nav).click();await b("Open administration",page).click();
    await note("160016"); await note("UTF8"); await note("Read only"); await note("No"); await panel.locator(".adm-context").filter({hasText:"PostgreSQL 16.16 (Debian)"}).waitFor();
    assert.equal(await count(),1);
    await section("Server").focus();await page.keyboard.press("ArrowRight");await note("Database sessions",roster);
    await b("Inspect PID 4402",roster).press("Enter");await note("PID 4402",inspector);
    await inspector.getByRole("heading",{name:"PID 4402"}).and(page.locator(":focus")).waitFor();
    assert.equal(await inspector.getByText("Restricted",{exact:true}).count(),4);
    await b("Inspect PID 4501",roster).click();await note("None reported",inspector);await note("This backend was active while it read the metadata.",inspector);
    await roster.getByLabel("Session filter").selectOption("mine");await note("2 observed rows",roster);
    await roster.getByLabel("Session filter").selectOption("hidden");await note("1 observed row",roster);
    await roster.getByLabel("Session filter").selectOption("all");await roster.getByRole("searchbox").fill("DS_BATCH");
    await note("1–4 of 6",roster);await b("Next",roster).click();await note("5–6 of 6",roster);
    await roster.getByRole("searchbox").fill("missing");await note("No matching sessions",roster);
    await roster.getByRole("searchbox").fill("4401");
    const focused = await b("Inspect PID 4401",roster).evaluate(async button => {
      button.focus();
      button.click();
      // After React commits, the next keystroke must already reach the inspector.
      // A delayed focus can steal End from a user who moved back to the tabs.
      await Promise.resolve();
      return document.activeElement.textContent;
    });
    assert.equal(focused,"PID 4401");
    await section("Sessions").press("End");await note("Effective privileges",grants);
    await grants.getByLabel("Inspect scope").selectOption({label:"Schema · dispatch"});await note("USAGE",grants);
    await grants.getByLabel("Inspect scope").selectOption({label:"Table · dispatch.orders"});
    const update = grants.getByRole("row").filter({has:page.getByRole("cell",{name:"UPDATE",exact:true})});
    await note("Not granted",update); await note("One or more columns have an effective UPDATE privilege.",update);
    assert.equal(await count(),1,"Sections and paging must use one stable observation");
    await refresh({tableOid:124,limited:true});await note("Scope limit reached",grants);
    assert.equal(await grants.getByLabel("Inspect scope").locator("option:checked").innerText(),"Database · dispatch_db");
    await section("Privileges").press("ArrowLeft");await note("Observation limit reached",roster);await note("PID 4401",inspector);
    await refresh({started:"2026-12-01T14:10:34.456782Z"});await inspector.getByText(/identity could no longer be confirmed/).waitFor();
    await b("Inspect PID 4401",roster).click();await refresh({ended:true});await inspector.getByText(/identity could no longer be confirmed/).waitFor();
    await roster.getByRole("searchbox").fill("");await b("Inspect PID 4402",roster).click();await refresh();await inspector.getByText(/identity could no longer be confirmed/).waitFor();
    await roster.getByRole("searchbox").fill("ds_worker");await refresh({role:"stats_reader"});await note("PgSleep",roster);
    assert.equal(await roster.getByRole("searchbox").inputValue(),"");await b("Inspect PID 4402",roster).click();await note("Timeout",inspector);
    assert.equal(await inspector.getByText("Restricted").count(),0);
    for (const [width,height] of [[1440,900],[1100,700],[820,630],[760,500],[620,700],[390,844],[360,640]]) {
      await page.setViewportSize({width,height});
      for (const name of ["Server","Sessions","Privileges"]) {
        await section(name).click();
        const fits = await panel.evaluate(el=> {
          const scroll = el.querySelector(".snap-scroll");const bounds = scroll.getBoundingClientRect();
          const tab = el.querySelector('[role="tab"][aria-selected="true"]');
          return scroll.scrollWidth <= scroll.clientWidth+1 && bounds.right <= innerWidth+1 && tab.getBoundingClientRect().right <= bounds.right+1;
        });
        assert(fits,name+" overflows at "+width);
      }
    }
    await page.setViewportSize({width:1440,height:900});await section("Sessions").click();
    const observed = await panel.locator("time").getAttribute("datetime");
    await refresh({mode:"transient"});await note("Refresh unavailable");await note("PID 4402",inspector);
    assert.equal(await panel.locator("time").getAttribute("datetime"),observed);
    await refresh({mode:"unknown"});await note("Administration unavailable");assert.equal(await panel.locator("time").count(),0);assert.equal(await panel.getByText("ds_worker").count(),0);
    await refresh({mode:"normal",denied:true});await note("Session metadata denied",roster);await note("42501",roster);assert.equal(await roster.locator("tbody").count(),0);
    await section("Privileges").click();await note("CONNECT",grants);
    await refresh({denyScopes:true});await note("Privilege metadata denied",grants);assert.equal(await grants.getByRole("combobox").count(),0);
    await refresh({mode:"denied"});await note("Administration metadata denied");assert.equal(await panel.locator("time").count(),0);
    await refresh({mode:"wrong"});await note("Administration unavailable");assert.equal(await panel.getByText("ds_worker").count(),0);
    await refresh({mode:"stale"});await note("Connection changed");await b("Return to database").click();
    await set({mode:"normal",denied:false,denyScopes:false});await reset();await note("160016");
    await set({delay:true});await b("Refresh").click();await page.waitForFunction(()=>typeof window.adminFixture.release === "function");
    await page.evaluate(()=>{window.adminFixture.connected=false;window.dispatchEvent(new Event("focus"));});
    await note("Connection changed");await page.evaluate(()=>window.adminFixture.release());await note("No current observation");
    assert.equal(await panel.locator('[role="tab"]').count(),0);await b("Return to database").click();
    await note("Reconnect this PostgreSQL profile to open administration.",page);
    assert.equal(await b("Administration",nav).count(),0);
    const calls = await page.evaluate(()=>window.adminFixture.reads);
    assert.equal(calls[0].previousObservationId,null);assert.equal(calls[1].previousObservationId,"observation-1");
    console.log("PostgreSQL administration passed · server, restricted and monitoring views, effective privileges, native denial, bounded paging, retained or discarded refresh, reused and ended PIDs, target changes, keyboard and seven widths.");
  } finally {await page.close();}
}
