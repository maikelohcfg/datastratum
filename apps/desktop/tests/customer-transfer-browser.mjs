import assert from "node:assert/strict";

// The installed desktop test opens native databases. This bridge makes delayed
// renderer replies and each explicit recovery decision deterministic.
export function transferBridge() {
  window.isTauri = true;
  const source = {profileId:"source",revision:2,name:"Development",database:"postgres",schema:"public",table:"customers",role:"reader",host:"postgres.invalid",port:5432,version:"16.16"};
  const dest = {profileId:"dest",revision:3,name:"Reporting",database:"reporting",schema:"reporting",table:"",role:"writer",host:"mysql.invalid",port:3306,version:"8.4.13"};
  const target = {connectionId:source.profileId,connectionRevision:2,connectionName:source.name,database:source.database,schema:source.schema,host:source.host,port:5432,environment:"Development",engine:"PostgreSQL 16",sessionId:"session",transaction:"Idle"};
  const names=["id","name","email","credit_limit","joined_at","notes","phone"];
  const pg=["bigint","text","text","numeric(24,8)","timestamptz","text","text"], mysql=["BIGINT","TEXT","VARCHAR(254)","DECIMAL(24,8)","DATETIME(6)","TEXT","VARCHAR(32)"];
  const columns=names.map((name,i)=>({name,number:i+1,nativeType:pg[i],comparable:true,nullable:i>=5,hasDefault:false,generated:false,identity:false,insertable:true,updatable:true}));
  const table={connectionId:source.profileId,connectionRevision:2,schema:"public",name:"customers",tabId:"data-tab",kind:"table",role:source.role,columns,keyColumns:[1],foreignKeys:[],canInsert:false,canUpdate:false,canDelete:false,readOnlyReason:null};
  const state=window.transferFixture={calls:[],mode:"",verification:"resumable",delayTables:false};
  let prepared=new Map(), saved=JSON.parse(sessionStorage.getItem("xfer-records") ?? "{}");
  const counts={matched:100000,missing:0,different:0,destinationOnly:1,destinationOnlyUnchanged:true,sourceNullNotes:33333,sourceEmptyNotes:33333,sourceNullPhones:50000,targetNullNotes:33333,targetEmptyNotes:33333,targetNullPhones:50000,keyHash:"b".repeat(64),valueHash:"a".repeat(64),differences:[]};
  function store(s) {saved[s.id]=s; sessionStorage.setItem("xfer-records",JSON.stringify(saved)); return structuredClone(s);}
  state.phase=(phase)=>{const s=Object.values(saved).at(-1); s.phase=phase;s.approvalId=null;return store(s)};
  window.__TAURI_INTERNALS__={async invoke(command,args={}) {
    state.calls.push({command,args});
    if(command==="workbench_context")return {state:"connected",target};
    if(command==="profiles_list" || command==="export_list")return [];
    if(command==="schema_objects")return {context:{connectionId:"source",connectionRevision:2,sessionId:"session",operationId:"catalog"},schema:"public",nextAfter:null,objects:[{name:"customers",kind:"BASE TABLE"}]};
    if(command==="shell_ready" || command==="table_close")return;
    if(command==="table_open")return table;
    if(command==="table_draft")return {version:0,changes:[]};
    if(command==="table_page")return {rows:[],hasMore:false,nextCursor:null};
    if(["transfer_open","transfer_tables","transfer_prepare"].includes(command) && (args.sessionId!=="session" || args.tabId!=="data-tab"))throw Error("Lost table binding");
    if(command==="transfer_open")return {source,destinations:[dest,{...dest,profileId:"other",name:"Archive",database:"archive"}],receipts:Object.values(saved).map(s=>({id:s.id,phase:s.phase,destination:s.destination.name+" · "+s.destination.table}))};
    if(command==="transfer_tables"){
      if(args.destinationId==="other")return {tables:["archived_customers"],nextAfter:null};
      if(state.delayTables){await new Promise(r=>setTimeout(r,350)); state.delayTables=false;}
      return args.after ? {tables:["customers_legacy"],nextAfter:null} : {tables:["customers"],nextAfter:"next"};
    }
    if(command==="transfer_prepare"){
      const incompatible=args.table==="customers_legacy";
      const s={id:crypto.randomUUID(),source,destination:{...dest,table:args.table},phase:incompatible?"blocked":args.storeUtc?"ready":"mapping",approvalId:args.storeUtc?crypto.randomUUID():null,
        manifest:"a".repeat(64),keyHash:"b".repeat(64),rows:100000,chunks:100,acknowledgedRows:0,observedRows:0,completedChunks:0,existingRows:1,chunkRows:1000,chunkBytes:1048576,
        firstKey:"1",lastKey:"100000",recovery:null,unknownAttempts:0,message:incompatible?"Destination scale is too small":"",nativeCode:null,sqlstate:null,proof:null,conflict:null,storeUtc:args.storeUtc,
        mappings:names.map((column,i)=>({column,sourceType:pg[i],destinationType:incompatible&&i===3?"DECIMAL(12,2)":mysql[i],rule:["Primary key","UTF-8","Unique email","Exact decimal","UTC · 6 digits","Preserve NULL","Preserve NULL"][i],problem:incompatible&&i===3?"Scale too small":null,sample:i===4?"2024-01-01 00:02:00.000000":"2"}))};
      prepared.set(s.id,s);return structuredClone(s);
    }
    if(command==="transfer_close"){prepared.delete(args.id);return;}
    const s=saved[args.id]??prepared.get(args.id);
    if(!s && command==="transfer_status")return null;
    if(!s)throw Error("Transfer receipt does not exist");
    if(command==="transfer_status"){
      const copy=structuredClone(s);
      if(state.mode==="wrong-target"){copy.destination.profileId="wrong";state.mode="";}
      return copy;
    }
    if(command==="transfer_start" || command==="transfer_resume"){
      if(!s.approvalId || s.approvalId!==args.approvalId)throw Error("Wrong approval");
      if(state.mode==="expired-review") {
        prepared.delete(args.id);state.mode="";throw Error("The prepared review expired.");
      }
      const lost=state.mode==="lost-start";
      if(lost) s.unknownAttempts++;
      s.phase=lost?"unknown":"running";s.approvalId=null; s.message=lost?"Check the lost commit reply.":"Writing on MySQL.";store(s);
      if(lost){state.mode="";throw Error("Native reply lost");}return structuredClone(s);
    }
    if(command==="transfer_stop"){s.phase="paused";s.completedChunks=40;s.acknowledgedRows=40000;return store(s);}
    if(command==="transfer_verify"){
      s.phase=state.verification;s.message="Fresh independent comparison.";s.proof=counts;
      s.approvalId=["resumable","retryable"].includes(s.phase)?crypto.randomUUID():null;
      if(s.phase==="retryable"){
        s.recovery={chunk:41,firstKey:"40001",lastKey:"41000",matched:0,missing:1000,different:0};
        s.proof={...counts,matched:40000,missing:60000};
      }
      if(s.phase==="verified"){s.completedChunks=100;s.acknowledgedRows=100000;s.observedRows=0;}
      if(s.phase==="different"){s.proof={...counts,different:1,matched:99999,differences:[{key:"40500",column:"notes",expected:"",observed:"changed"}]};}
      return store(s);
    }
    throw Error("Unexpected command "+command);
  }};
}
export async function verifyCustomerTransfer(browser, origin, watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  watch(page); await page.addInitScript(transferBridge);
  const btn=(name)=>page.getByRole("button",{name,exact:true});
  const actionCount=(cmd)=>page.evaluate(cmd=>window.transferFixture.calls.filter(x=>x.command===cmd).length,cmd);
  const set=(k,v)=>page.evaluate(([k,v])=>window.transferFixture[k]=v,[k,v]);
  const panel=page.getByRole("region",{name:"PostgreSQL to MySQL transfer"});
  async function enter(){await btn("customers").click();await btn("Transfer to MySQL…").click();await panel.waitFor();}
  async function returnToReceipt(){await page.reload();await enter();await panel.getByRole("button",{name:/Reporting · customers/}).first().click();}
  try {
    await page.goto(origin);await enter();
    await set("delayTables",true);
    await page.getByLabel("Saved MySQL connection").selectOption("dest");
    await page.getByLabel("Saved MySQL connection").selectOption("other");
    await page.getByLabel("Existing MySQL table").selectOption("archived_customers");
    await page.waitForTimeout(370);
    assert.equal(await page.getByLabel("Existing MySQL table").inputValue(),"archived_customers");
    await page.getByLabel("Saved MySQL connection").selectOption("dest");
    await btn("More tables").click();await page.getByLabel("Existing MySQL table").selectOption("customers_legacy");
    await btn("Check mappings").click();await page.getByRole("heading",{name:"Transfer blocked"}).waitFor();
    assert.equal(await btn("Review transfer…").count(),0);
    await page.getByText("Change destination",{exact:true}).click();await page.getByLabel("Existing MySQL table").selectOption("customers");
    await btn("Check mappings").click();await btn("Inspect joined_at mapping").click();
    assert.equal(await btn("Review transfer…").count(),0);
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await page.setViewportSize({width,height});
      await panel.getByRole("heading",{name:"Column mapping"}).waitFor();
      assert.ok(await panel.evaluate(n=>n.scrollWidth<=n.clientWidth+1),"Transfer overflow at "+width);
    }
    await page.getByLabel("Timestamp interpretation").selectOption("utc");await btn("Review transfer…").click();
    const dialog=page.getByRole("dialog");
    assert.equal(await dialog.getByRole("button",{name:"Cancel"}).evaluate(n=>n===document.activeElement),true);
    assert.match(await dialog.innerText(),/reporting\.customers/);await page.keyboard.press("Escape");assert.equal(await actionCount("transfer_start"),0);
    await page.setViewportSize({width:1440,height:900});
    await set("mode","expired-review");await btn("Review transfer…").click();await btn("Start transfer to Reporting").click();
    await panel.getByText("The prepared review expired.",{exact:true}).waitFor();
    await btn("Read transfer receipt").click();await panel.getByText(/confirmed this review did not start a transfer/).waitFor();
    await btn("Check mappings").click();await page.getByLabel("Timestamp interpretation").selectOption("utc");
    await btn("Review transfer…").click();await set("mode","lost-start");await btn("Start transfer to Reporting").click();await page.getByText("Native reply lost",{exact:true}).waitFor();
    await set("mode","wrong-target");await btn("Read transfer receipt").click();await panel.getByText(/does not match this source/).waitFor();
    assert.equal(await btn("Review transfer…").isDisabled(),true);
    await btn("Read transfer receipt").click();await page.getByRole("heading",{name:"Commit acknowledgement lost"}).waitFor();
    await returnToReceipt();await page.getByRole("heading",{name:"Commit acknowledgement lost"}).waitFor();
    await set("verification","writer_active");await btn("Check uncertain chunk").click();await page.getByRole("heading",{name:"Original writer still active"}).waitFor();
    await set("verification","retryable");await btn("Check writer again").click();
    const range=panel.getByRole("region",{name:"Uncertain chunk observation"});
    await range.getByRole("heading",{name:"Chunk 41 · fresh observation"}).waitFor();
    assert.deepEqual(await range.locator("tbody td").allTextContents(), ["40001–41000","0","1,000","0"]);
    assert.equal(await panel.getByText("60,000",{exact:true}).count(),0);
    await btn("Review chunk…").click();
    assert.equal(await dialog.getByRole("button",{name:"Cancel"}).evaluate(n=>n===document.activeElement),true);
    await btn("Insert reviewed chunk").click();await btn("Stop after current chunk").click();await page.getByRole("heading",{name:"Paused at a checkpoint"}).waitFor();
    await set("verification","resumable");await btn("Check checkpoint").click();await btn("Review resume…").click();await btn("Resume transfer").click();
    assert.equal(await actionCount("transfer_resume"),2);await page.evaluate(()=>window.transferFixture.phase("transferred"));
    await set("verification","different");await btn("Reconcile transfer").click();await page.getByText("changed",{exact:true}).waitFor();
    await set("verification","verified");await btn("Check again").click();await page.getByRole("heading",{name:"100,000 customers reconciled"}).waitFor();
    await panel.getByText("The original commit acknowledgement remains unknown.",{exact:true}).waitFor();
    await panel.getByText("Key and value fingerprints",{exact:true}).click();await panel.getByText(/Observed values/).waitFor();
    await returnToReceipt();await page.getByRole("heading",{name:"100,000 customers reconciled"}).waitFor();
    assert.equal(await actionCount("transfer_start"),0);
    await page.evaluate(()=>{
      const runs=JSON.parse(sessionStorage.getItem("xfer-records"));
      const r=Object.values(runs)[0];
      Object.assign(r,{phase:"conflict",nativeCode:1062,sqlstate:"23000",proof:null,
        conflict:{key:"40500",column:"email",expected:"source@example.invalid",observed:"existing@example.invalid"},
        message:"MySQL confirmed rollback of the duplicate key chunk."});
      sessionStorage.setItem("xfer-records",JSON.stringify(runs));
    });
    await returnToReceipt();await panel.getByText("MySQL 1062 · SQLSTATE 23000",{exact:true}).waitFor();
    await btn("Inspect conflicting row").click();await panel.getByText("existing@example.invalid",{exact:true}).waitFor();
    await page.evaluate(()=>{
      const runs=JSON.parse(sessionStorage.getItem("xfer-records"));const r=Object.values(runs)[0];
      Object.assign(r,{phase:"unknown",unknownAttempts:0,observedRows:0,recovery:null,proof:null,
        nativeCode:null,sqlstate:null,message:"The desktop stopped while staging the chunk."});
      sessionStorage.setItem("xfer-records",JSON.stringify(runs));
    });
    await returnToReceipt();await panel.getByRole("heading",{name:"Chunk outcome needs verification"}).waitFor();
    assert.equal(await panel.getByText("The original commit acknowledgement remains unknown.",{exact:true}).count(),0);
    await page.evaluate(()=>{
      const runs=JSON.parse(sessionStorage.getItem("xfer-records"));const r=Object.values(runs)[0];
      r.source.revision=1;
      Object.assign(r,{phase:"resumable",approvalId:"old-approval",nativeCode:null,sqlstate:null});
      sessionStorage.setItem("xfer-records",JSON.stringify(runs));
    });
    await returnToReceipt();await panel.getByText(/Earlier source revision/).waitFor();
    assert.equal(await btn("Review resume…").isDisabled(),true);
  } finally {await page.close();}
  console.log("Customer transfer renderer passed · Table Data, seven viewport sizes, exact UTC approval, late tables, lost decisions, independent recovery and reconciliation.");
}
