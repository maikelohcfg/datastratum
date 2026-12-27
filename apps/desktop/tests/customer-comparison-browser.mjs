import assert from "node:assert/strict";

export function bridge() {
  window.isTauri=true;
  const source={profileId:"pg",revision:3,name:"Development",host:"PG.INVALID",port:5432,database:"postgres",schema:"public",table:"customers",role:"ds_reader",version:null};
  const mysql={profileId:"my",revision:2,name:"Reporting",host:"mysql.invalid",port:3306,database:"report",schema:"report",table:"customers",role:"ds_compare",version:null};
  const target={connectionId:"pg",connectionRevision:3,sessionId:"pg-session",schema:"public",database:"postgres",connectionName:"Development",environment:"Development",host:"pg.invalid",port:5432,engine:"PostgreSQL 16",transaction:"Idle"};
  const columns=[{name:"id",number:1,nativeType:"bigint",comparable:true,nullable:false,hasDefault:false,generated:false,identity:false,insertable:false,updatable:false}];
  const info={connectionId:"pg",connectionRevision:3,schema:"public",name:"customers",tabId:"pg-tab",kind:"table",role:"ds_reader",columns,keyColumns:[1],foreignKeys:[],canInsert:false,canDelete:false,canUpdate:false,readOnlyReason:null};
  const a={name:"Customer A",email:"a@example.invalid",creditLimit:"1000.17000001",joinedAt:"2024-01-01 12:45:00.000000",notes:null,phone:"+"};
  const make=(key,kind,mut={})=>({key,kind,source:kind==="target_only"?null:{...a},target:kind==="source_only"?null:{...a,...mut}});
  const examples=[make("-1","target_only"),make("17","changed",{creditLimit:"1000.17000002",notes:""}),make("42","changed",{name:"customer A"}),
    make("81","source_only"),make("913","source_only"),make("7111","changed",{joinedAt:"2024-01-01 12:45:00.000001"}),
    make("9007199254740993","changed",{phone:null}),make("9007199254740995","target_only")];
  const f=window.ccFixture={mode:"running",calls:[],delay:false,version:2,failStatus:false,lost:false};
  const jobs=new Map();
  function view(s) {
    const completed=["complete","limited","wrong-key"].includes(f.mode);
    const phase=s.cancelled?"cancelled":completed?"completed":f.mode==="denied"?"incomplete":"running";
    const r={equal:"99994",changed:"4",sourceOnly:"2",targetOnly:"2",exampleLimit:32,examples,examplesLimited:false};
    if(f.mode==="limited"){r.examples=examples.slice(0,3);r.exampleLimit=3;r.examplesLimited=true;}
    if(f.mode==="wrong-key")r.examples=[{...examples[0],key:9007199254740992},...examples.slice(1)];
    return {runId:s.runId,sessionId:s.sessionId,tabId:s.tabId,source:{...source,version:"16.16"},
      target:{...mysql,profileId:f.mode==="wrong-target"?"other":"my",revision:s.targetRevision,version:"8.4.13",role:f.mode==="opening"?"unrequested":f.mode==="wrong-role"?"other@%":f.mode==="wrong-grant"?"ds_compare@localhost":"ds_compare@%",schema:f.mode==="wrong-schema"?"other":"report"},
      phase,sourceRows:completed?"100000":"48000",targetRows:completed?"100000":"48001",sourceAt:"2026-01-04T14:12:08.101029Z",targetAt:f.mode==="opening"?null:f.mode==="wrong-time"?"2026-01-04T14:12:08.315121Z":"2026-01-04T14:12:08.315120Z",
      rowSecurityActive:true,error:phase==="incomplete"?{engine:"mysql",message:"Access to credit_limit denied",nativeCode:1143,sqlstate:"42000"}:null,result:phase==="completed"?r:null};
  }
  window.__TAURI_INTERNALS__={async invoke(cmd,args={}) {
    f.calls.push({cmd,args:{...args}});
    if(cmd==="workbench_context")return {state:"connected",target};
    if(["profiles_list","shell_ready","export_list","table_close"].includes(cmd))return [];
    if(cmd==="schema_objects")return {context:{connectionId:"pg",connectionRevision:3,sessionId:"pg-session",operationId:"catalog"},schema:"public",objects:[{name:"customers",kind:"BASE TABLE"}],nextAfter:null};
    if(cmd==="table_open")return info;
    if(cmd==="table_draft")return {version:1,changes:f.dirty?[{id:"insert",action:"insert",fields:[],original:null,defaultValues:true}]:[]};
    if(cmd==="table_page")return {rows:[],hasMore:false,nextCursor:null};
    if(!cmd.startsWith("customer_compare_"))throw Error("Unsupported fixture command "+cmd);
    if(args.sessionId!=="pg-session" || args.tabId!=="pg-tab") throw Error("Wrong owner");
    if(cmd==="customer_compare_open")return {source:f.wrongSource?{...source,host:"another.invalid"}:source,targets:[{...mysql,revision:f.version}]};
    if(cmd==="customer_compare_close"){jobs.delete(args.runId);return;}
    if(cmd==="customer_compare_start"){
      if(!args.interpretUtc || args.targetId!==mysql.profileId || args.targetRevision!==f.version || !args.runId || jobs.has(args.runId)) throw Error("Wrong start");
      jobs.set(args.runId,args);if(f.lost){f.lost=false;throw Error("Reply lost");}
    }
    const run=jobs.get(args.runId);if(!run)throw Error("Run unavailable");
    if(cmd==="customer_compare_cancel") run.cancelled=true;
    const reply=structuredClone(view(run));
    if(cmd==="customer_compare_status"){
      if(f.failStatus)throw Error("Selected profile changed.");
      if(f.delay){f.delay=false;await new Promise(r=>setTimeout(r,700));}
    }
    return reply;
  }};
}
export async function verifyCustomerComparison(browser,origin,watch) {
  const p=await browser.newPage({viewport:{width:1440,height:900}});
  watch(p);await p.addInitScript(bridge);
  const btn=n=>p.getByRole("button",{name:n,exact:true});
  const panel=p.getByRole("region",{name:"PostgreSQL and MySQL customer comparison"});
  const heading=n=>panel.getByRole("heading",{name:n,exact:true});
  const alter=(k,v)=>p.evaluate(([k,v])=>window.ccFixture[k]=v,[k,v]);
  const count=cmd=>p.evaluate(cmd=>window.ccFixture.calls.filter(c=>c.cmd===cmd).length,cmd);
  const tab=n=>p.getByRole("tab",{name:n,exact:true});
  const utc=p.getByRole("checkbox",{name:/Interpret target DATETIME/});
  async function prepare() {await p.getByLabel("Target connection").selectOption("my");await utc.check();}
  async function newRun(mode) {await alter("mode",mode);await prepare();await btn("Start comparison").click();}
  try {
    await p.goto(origin);await btn("customers").click();await btn("Compare with MySQL…").click();
    await heading("Review comparison").waitFor();
    assert.equal(await btn("Start comparison").isDisabled(),true);
    await prepare();await tab("public.customers").click();await alter("version",3);await tab("Data comparison").click();
    await p.waitForFunction(()=>document.querySelector(".cc-pick select")?.value==="");
    assert.equal(await btn("Start comparison").isDisabled(),true);
    await prepare();await btn("Start comparison").click();await heading("Reading customer keys").waitFor();
    await panel.getByText("48,000 source rows read · 48,001 target rows read").waitFor();
    await btn("Cancel comparison").click();await heading("Comparison cancelled").waitFor();
    await panel.getByText("The partial scan has no final classification. Start a new comparison to read two fresh snapshots.").waitFor();
    assert.equal(await panel.locator(".cc-totals").count(),0);
    await btn("Review new comparison…").click();await newRun("denied");
    await heading("Comparison incomplete").waitFor();assert.match(await panel.innerText(),/1143 · SQLSTATE 42000/);
    await btn("Review new comparison…").click();await alter("lost",true);await newRun("complete");
    await heading("Comparison unavailable").waitFor();const starts=await count("customer_compare_start");await btn("Read comparison status").click();
    await heading("Differences by key").waitFor();assert.equal(await count("customer_compare_start"),starts);
    const details=panel.getByRole("complementary",{name:"Row details"}), fields=details.getByRole("table",{name:"Field values"});
    assert.match(await panel.locator(".cc-totals").innerText(),/100,002 distinct keys/);
    assert.deepEqual(await fields.locator("tbody tr").count(),2);
    for(const label of ["1000.17000001","1000.17000002","NULL","Empty string"])await details.getByText(label,{exact:true}).waitFor();
    await details.getByLabel("Include equal fields").check();assert.equal(await fields.locator("tbody tr").count(),7);
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      assert.equal(await panel.evaluate(e=>e.scrollWidth<=e.clientWidth+1 && [...e.querySelectorAll(".cc-split,.cc-table")].every(n=>n.scrollWidth<=n.clientWidth+1)),true,"Comparison overflow at "+width);
    }
    await btn("Next").click();await btn("7111").click();await details.getByText("2024-01-01 12:45:00.000001").waitFor();
    await p.waitForFunction(()=>document.activeElement?.textContent==="id 7111");
    await panel.getByLabel("Find").fill("9007199254740993");await btn("9007199254740993").click();await heading("id 9007199254740993").waitFor();
    await panel.getByLabel("Find").fill("");await panel.getByLabel("Difference filter").selectOption("target_only");await btn("-1").click();
    assert.equal(await fields.getByLabel("Row absent").count(),7);
    await panel.getByLabel("Difference filter").selectOption("source_only");await btn("81").click();
    await details.getByText("The target snapshot contains no row for this key.").waitFor();
    await panel.getByRole("tab",{name:"Differences"}).focus();await p.keyboard.press("End");
    await heading("Mapping and snapshot scope").waitFor();assert.equal(await panel.getByRole("table",{name:"Customer comparison mapping"}).locator("tbody tr").count(),7);
    await panel.getByText(/Policies that use volatile functions can return different rows on a later read/).waitFor();
    await p.keyboard.press("Home");await heading("Differences by key").waitFor();
    await tab("public.customers").click();await alter("mode","wrong-target");await tab("Data comparison").click();
    await heading("Comparison unavailable").waitFor();assert.equal(await panel.locator(".cc-totals").count(),0);
    await alter("mode","wrong-key");await btn("Read comparison status").click();await panel.getByText(/desktop reply did not match/).waitFor();
    for(const mode of ["wrong-role","wrong-grant","wrong-schema","wrong-time","opening"]) {
      await alter("mode",mode);await btn("Read comparison status").click();await panel.getByText(/desktop reply did not match/).waitFor();
      assert.equal(await panel.locator(".cc-totals").count(),0);
    }
    await alter("mode","complete");await btn("Read comparison status").click();await heading("Differences by key").waitFor();
    await btn("New comparison…").click();await newRun("limited");await panel.getByText("Example limit reached",{exact:true}).waitFor();
    await panel.getByLabel("Find").fill("7111");await panel.getByText("No retained keys match this filter.").waitFor();assert.match(await panel.innerText(),/3 of 8 differences/);
    await tab("public.customers").click();await alter("delay",true);const statuses=await count("customer_compare_status");await tab("Data comparison").click();
    await p.waitForFunction(n=>window.ccFixture.calls.filter(c=>c.cmd==="customer_compare_status").length>n,statuses);
    await p.getByRole("button",{name:"Close comparison for public.customers"}).click();await btn("Compare with MySQL…").click();
    await heading("Review comparison").waitFor();await p.waitForTimeout(750);assert.equal(await panel.locator(".cc-totals").count(),0);
    assert.ok(await count("customer_compare_close")>=4);
    await tab("public.customers").click();await alter("wrongSource",true);await tab("Data comparison").click();
    await heading("Comparison unavailable").waitFor();assert.equal(await btn("Start comparison").count(),0);
    const origins=panel.getByLabel("Compared tables");await origins.getByText("Development",{exact:true}).waitFor();
    await origins.getByText("No target selected",{exact:true}).waitFor();
    await p.getByRole("button",{name:"Close comparison for public.customers"}).click();
    await p.getByRole("button",{name:"Close public.customers",exact:true}).click();
    await alter("dirty",true);await btn("customers").click();assert.equal(await btn("Compare with MySQL…").isDisabled(),true);
  } finally {await p.close();}
  console.log("Customer comparison renderer passed · seven viewport sizes, UTC, cancellation, lost reply, exact values and keys, all rows, limited evidence, stale and retired reads.");
}
