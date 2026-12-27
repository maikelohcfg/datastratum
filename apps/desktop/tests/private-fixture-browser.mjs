import assert from "node:assert/strict";

// Synthetic native replies exercise the compiled renderer. The native and installed
// suites separately exercise the key vault, database permissions and file writer.
export function bridge() {
  window.isTauri=true;
  const source={connectionId:"source",connectionRevision:3,sessionId:"owned-session",database:"postgres",schema:"public",
    connectionName:"Development",environment:"Development",engine:"PostgreSQL 16",host:"pg.invalid",port:5432,transaction:"Idle",environmentLaunched:false};
  const keys=[{id:"support",label:"Support fixtures"}],runs=new Map();
  const f=window.pfFixture={source,calls:[],vault:true,mode:"normal",lost:false,failStatus:false,verified:"verified",cancelPick:false,fileNumber:0,recovery:null,previous:[]};
  let number=0,lastPreview=null, file=null;
  const rows=(preset)=>{
    const parents=f.mode==="empty"?0:preset==="standard"?6:3;
    const make=(n)=>n.toString(16).padStart(8,"0")+"ab".repeat(28);
    const customers=Array.from({length:parents},(_,i)=>({reference:make(i+1),displayName:"Customer "+make(i+1).slice(0,8),email:make(i+1)+"@example.invalid"}));
    const orders=Array.from({length:parents*2},(_,i)=>({reference:make(50+i),customerReference:make(parents-i%parents),orderDate:"2024-02-29",totalCents:101+i}));
    if(f.mode==="leak")customers[0].displayName="raw customer sentinel";
    return {customers,orders,moreCustomers:parents>0,moreOrders:parents>0};
  };
  window.__TAURI_INTERNALS__={async invoke(cmd,a={}) {
    if(cmd==="workbench_context")return {state:"connected",target:source};
    if(["profiles_list","export_list","shell_ready"].includes(cmd))return [];
    if(cmd==="schema_objects")return {context:source,schema:"public",objects:[],nextAfter:null};
    if(!cmd.startsWith("private_fixture_"))throw Error("Unexpected command "+cmd);
    const name=cmd.slice("private_fixture_".length);
    f.calls.push([name,{...a}]);
    if(a.sessionId!==source.sessionId)throw Error("Wrong session");
    if(name==="keys"){
      return a.before?{keys:[{id:"older",label:"Archive key"}],next:null}:{keys,next:keys.at(-1).id};
    }
    if(name==="history") {
      const older={...f.recovery,id:"old-run",phase:"unverified",destinationName:"older.sqlite"};
      runs.set(older.id,older);
      return {receipts:[older],next:null};
    }
    if(name==="open")return {keysNext:"key-cursor",historyNext:f.historyCursor ?? null,source:f.mode==="wrong"?{...source,connectionRevision:4}:source,sourceRole:"ds_fixture_reader",deviceKeysAvailable:f.vault,keys,recovery:f.recovery,previous:f.previous};
    if(name==="key"){const k={id:"key"+(++number),label:a.label};keys.push(k);return k;}
    if(name==="choose"){
      if(f.pause){f.pause=false;await new Promise(res=>f.resume=res);}
      if(f.cancelPick)return null;
      return file={id:"file"+(++f.fileNumber),name:"support-"+f.fileNumber+".sqlite",folder:"Development fixtures"};
    }
    if(name==="preview"){
      if(a.destinationId!==file.id || !keys.some(k=>k.id===a.keyId))throw Error("Wrong choice");
      if(f.mode==="denied")throw "Permission denied for required key column. SQLSTATE 42501";
      return lastPreview={id:"preview"+(++number),key:keys.find(k=>k.id===a.keyId),destination:file,preset:a.preset,rows:rows(a.preset)};
    }
    if(name==="discard"){if(lastPreview?.id===a.previewId)lastPreview=null;return;}
    if(name==="release")return;
    if(name==="create"){
      if(lastPreview?.id!==a.previewId || runs.has(a.previewId))throw Error("Review already used");
      const p=lastPreview;
      const r={id:p.id,phase:f.mode==="writing"?"writing":f.mode==="occupied"?"occupied":"published",keyLabel:p.key.label,
        destinationName:file.name,destinationFolder:file.folder,customers:p.rows.customers.length,orders:p.rows.orders.length,message:"The host recorded the fixture outcome."};
      runs.set(r.id,r);f.recovery=r;
      if(f.lost)throw Error("Lost reply");
      return r;
    }
    const r=runs.get(a.runId);
    if(!r || name==="status" && f.failStatus)throw Error("Receipt temporarily unavailable");
    if(name==="verify") {
      if(f.mode==="wrong-file")return {...r,destinationFolder:"Another folder",phase:"verified"};
      r.phase=f.verified;r.message=f.verified==="verified"?"Exact file matched.":"The selected file differs from the reviewed fixture.";
    }
    if(name==="cancel" && r.phase==="writing")r.phase="cancelled";
    return r;
  }};
}
export async function verifyPrivateFixture(browser,origin,watch) {
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);await p.addInitScript(bridge);
  const panel=p.getByRole("region",{name:"Private customer and order fixture"});
  const b=(name)=>p.getByRole("button",{name,exact:true}),heading=(name)=>panel.getByRole("heading",{name,exact:true});
  const tab=(name)=>p.getByRole("tab",{name,exact:true});
  const option=(k,v)=>p.evaluate(([k,v])=>{window.pfFixture[k]=v;},[k,v]);
  const count=(k)=>p.evaluate(k=>window.pfFixture.calls.filter(([name])=>name===k).length,k);
  const pick=()=>b("Choose destination…").click(),review=()=>b("Preview transformed rows").click();
  async function publish() {await b("Create SQLite file…").click();await b("Create fixture").click();}
  async function start() {await b("Create private fixture…").click();await heading("Prepare fixture").waitFor();}
  try {
    await p.goto(origin);await b("postgres").click();await option("vault",false);await start();
    assert(await b("Create device key…").isDisabled());await option("vault",true);await b("Check device keys").click();
    await b("Earlier keys").click();
    assert.equal(await panel.getByRole("option",{name:"Archive key"}).count(),1);
    await b("Recent keys").click();
    await panel.getByRole("option",{name:"Support fixtures"}).waitFor({state:"attached"});
    await b("Create device key…").click();const dialog=p.getByRole("dialog");await dialog.getByLabel("Key label").fill("Support fixtures");
    await b("Create key").click();await dialog.getByText("A saved key already uses this label.").waitFor();
    await dialog.getByLabel("Key label").fill("QA fixtures");await b("Create key").click();
    assert.equal(await panel.getByLabel("Saved in the system vault").inputValue(),"key1");
    await option("cancelPick",true);await pick();assert(await b("Preview transformed rows").isDisabled());await option("cancelPick",false);
    await pick();await option("mode","denied");await review();await panel.getByText(/42501/).waitFor();
    await option("mode","leak");await review();await panel.getByText(/native reply does not match/).waitFor();assert(!(await panel.innerText()).includes("raw customer sentinel"));
    await option("mode","normal");await review();await heading("Transformed preview").waitFor();
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      assert(await panel.evaluate(n=>n.scrollWidth<=n.clientWidth+1 && [...n.querySelectorAll(".pf-table,.pf-grid,.pf-board")].every(x=>x.scrollWidth<=x.clientWidth+1)),"Fixture overflow "+width);
    }
    await tab("Customers · 6").focus();await p.keyboard.press("ArrowRight");await tab("Orders · 12").waitFor();
    await panel.getByRole("button",{name:/Inspect parent customer/}).click();await panel.getByText("4–6 of 6").waitFor();
    await panel.getByText("Full pseudonym").click();const value=await panel.locator("details code").textContent();assert.equal(value.length,64);
    await tab("Customers · 6").press("End");await panel.getByRole("table",{name:"Transformation rules"}).waitFor();await tab("Rules").press("Home");
    await b("Create SQLite file…").click();assert(await b("Cancel").evaluate(el=>el===document.activeElement));await p.keyboard.press("Escape");assert.equal(await count("create"),0);
    await b("Change settings").click();assert.equal(await count("discard"),1);await panel.getByLabel("Maximum rows").selectOption("small");
    await option("mode","empty");await review();await panel.getByText("No visible customers in this sample.").waitFor();assert.equal(await tab("Orders · 0").count(),1);
    await b("Change settings").click();await option("mode","writing");await review();await publish();await heading("Writing private temporary file").waitFor();
    await b("Cancel creation").click();await heading("Cancelled before publication").waitFor();await b("Review settings").click();assert(await b("Preview transformed rows").isDisabled());
    await option("mode","occupied");await pick();await review();await publish();await heading("Destination already exists").waitFor();await b("Choose another file…").click();
    await pick();await option("mode","normal");await review();await option("lost",true);await option("failStatus",true);await publish();
    await heading("Publication unconfirmed").waitFor();assert.equal(await b("Create fixture").count(),0);
    await option("failStatus",false);await b("Read publication receipt").click();await heading("File published").waitFor();const created=await count("create");
    await option("mode","wrong-file");await b("Verify selected file").click();await panel.getByText(/native reply does not match/).waitFor();
    await option("mode","normal");await option("verified","unverified");await b("Verify selected file").click();await heading("Publication unconfirmed").waitFor();
    await panel.getByText("The selected file differs from the reviewed fixture.").waitFor();
    await b("Close private fixture").click();await b("Create private fixture…").click();await heading("Publication unconfirmed").waitFor();
    await option("verified","verified");await b("Verify selected file").click();await heading("Verification receipt").waitFor();await panel.getByText("All 6 child keys resolve · 0 orphan orders").waitFor();
    assert.equal(await count("create"),created);
    await b("New fixture…").click();await option("pause",true);await pick();await b("Close private fixture").click();
    const released=await count("release");await p.evaluate(()=>window.pfFixture.resume());
    await p.waitForFunction(previous=>window.pfFixture.calls.filter(([n])=>n==="release").length>previous,released);
    await option("historyCursor","previous-run");
    await b("Create private fixture…").click();await heading("Verification receipt").waitFor();
    await b("Earlier pending receipts").click();
    await panel.getByRole("button",{name:/older\.sqlite/}).click();await heading("Publication unconfirmed").waitFor();
    assert.equal(await count("create"),created);
    await b("Close private fixture").click();
    await option("mode","wrong");await b("Create private fixture…").click();await panel.getByText(/native reply does not match/).waitFor();assert.equal(await b("Create SQLite file…").count(),0);
  } finally {await p.close();}
  console.log("Private fixture renderer passed · saved database entry, device keys, seven widths, exact parent navigation, empty/denied reads, cancellation, collision, lost receipt, independent verification and recovery.");
}
