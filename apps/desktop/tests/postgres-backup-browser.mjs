import assert from "node:assert/strict";

// Native integration exercises the binaries. This fixture controls delayed and
// interrupted IPC replies and checks how the WebView binds them to its decisions.
function backupBridge() {
  window.isTauri = true;
  const source = {profileId:"development",name:"Development",revision:2,host:"db.invalid",port:5432,database:"orders_dev",role:"ds_backup",version:"16.16"};
  const target = {...source,profileId:"recovery",name:"Recovery",database:"orders_recovery",role:"ds_restore",revision:1};
  const occupied = {...target,profileId:"occupied",database:"orders_existing"};
  const current = {...target,profileId:"recovery-tls",name:"Recovery TLS",revision:3};
  const tools = {dumpPath:"/usr/bin/pg_dump",restorePath:"/usr/bin/pg_restore",version:"16.16"};
  const launch = sessionStorage.getItem("bk-launch") === "recovery" ? target : source;
  const wp = {connectionId:launch.profileId,connectionRevision:launch.revision,sessionId:"session",connectionName:launch.name,database:launch.database,schema:"dispatch",
    engine:"PostgreSQL 16.16",host:source.host,port:source.port,environment:"Development",transaction:"Idle"};
  const state = window.backupFixture = {calls:[], unavailable:false, cancel:false, lose:false, wrong:false, delay:false, changed:false, proof:"verified", through:"verified"};
  const records = JSON.parse(sessionStorage.getItem("bk-receipts") ?? "{}");
  const row = (label,expected,observed=expected) => ({label,expected,observed,matched:observed===expected});
  const summary = [row("Tables","2"),row("Rows","7")];
  const samples = [{relation:"dispatch.invoices",keyColumns:["id"],keys:['["101"]','["102"]'],total:"145"}];
  function store(s) {records[s.id]=structuredClone(s);sessionStorage.setItem("bk-receipts",JSON.stringify(records));return structuredClone(s);}
  const holding = (s,phase) => s.operation==="restore" && ["restoring","restored","failed","unknown","writer_active","unavailable"].includes(phase);
  function update(id,phase,data={}) {return store({...records[id],phase,stage:phase,message:"Native fixture · "+phase,holdsTarget:holding(records[id],phase),...data});}
  // The window's close question listens for its event and reports unfinished work.
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {unregisterListener() {}};
  let callbackId = 0;
  window.__TAURI_INTERNALS__ = {metadata:{currentWindow:{label:"main"},currentWebview:{label:"main"}}, transformCallback() {return ++callbackId;}, async invoke(cmd,args={}) {
    state.calls.push({cmd,args});
    if (cmd==="plugin:event|listen") return args.handler;
    if (["plugin:event|unlisten","workbench_window_changes"].includes(cmd)) return;
    if (cmd==="workbench_context") return {state:"connected",target:wp};
    if (["profiles_list","export_list"].includes(cmd)) return [];
    if (cmd==="shell_ready") return;
    if (cmd==="schema_objects") return {context:{...wp,operationId:"catalog"},schema:"dispatch",nextAfter:null,objects:[{name:"customers",kind:"BASE TABLE"}]};
    if (["backup_open","backup_choose"].includes(cmd)) {
      if (args.sessionId!==wp.sessionId) throw Error("Lost session binding");
      if (cmd==="backup_open") {
        const list=Object.values(records).filter(s => s.source.profileId === launch.profileId || s.phase === "saved" || s.target?.profileId === launch.profileId);
        const split=launch.profileId===target.profileId && list.length>1;
        const items=split ? args.after==="more" ? list.slice(0,-1) : list.slice(-1) : list;
        return {source:launch,utilities:state.unavailable?null:tools,estimatedBytes:"73728",message:"Compatible utilities unavailable",
          destinations:[source,target,occupied,current], nextReceipt:split && !args.after ? "more" : null,
          receipts:items.map(s=>({id:s.id,source:s.source,label:s.operation==="restore"?"Restore receipt · "+s.target.database:"Backup · orders_dev",phase:s.phase,operation:s.operation}))};
      }
      if (state.cancel) return null;
      return store({id:crypto.randomUUID(),operation:"backup",archiveId:null,phase:"selected",stage:"Preflight",source,target:null,
        archivePath:"/Backups/orders.dump",archiveBytes:null,archiveHash:null,baselineHash:null,utilities:tools,estimatedBytes:"73728",approvalId:null,
        message:"",exitCode:null,sqlstate:null,unknownOutcome:false,updatedMs:"1",checks:[],differences:[],baselineSamples:[],targetSamples:[]});
    }
    const prior=records[args.id]; if (!prior) throw Error("No saved utility receipt");
    if (cmd==="backup_start") return update(args.id,"dumping");
    if (cmd==="backup_status") {
      if (state.wrong) {state.wrong=false;return {...prior,source:target};}
      if (prior.phase==="dumping") return update(args.id,"saved",{archiveBytes:"3578",archiveHash:"a".repeat(64),baselineHash:"b".repeat(64),exitCode:0,checks:summary});
      if (prior.phase==="restoring") return update(args.id,"restored",{exitCode:0,approvalId:null});
      return structuredClone(prior);
    }
    if (cmd==="backup_prepare") {
      const t=[source,target,occupied].find(t=>t.profileId===args.profileId && t.revision===args.revision);
      if (!t || prior.operation!=="backup") throw Error("Wrong archive or target");
      if (state.delay) {state.delay=false;await new Promise(r=>setTimeout(r,350));}
      const blocked=t.profileId!==target.profileId || state.changed;
      return store({...prior,id:crypto.randomUUID(),archiveId:prior.id,target:t,operation:"restore",phase:blocked?"blocked":"ready",
        stage:"Preflight",message:state.changed?"Archive fingerprint changed":t===source?"This is the backup source":"The target contains user objects",
        exitCode:null,approvalId:blocked?null:crypto.randomUUID(),checks:[row("Separate database","Distinct identity"),row("Empty restore target","Empty")]});
    }
    if (cmd==="backup_restore") {
      if (prior.phase!=="ready" || prior.approvalId!==args.approvalId || !args.approvalId || prior.archiveHash!==args.trustedArchiveHash) throw Error("Wrong approval");
      if (state.lose) {state.lose=false;update(args.id,"unknown",{unknownOutcome:true,exitCode:0,approvalId:null});throw Error("Native reply interrupted");}
      return update(args.id,"restoring",{exitCode:0,approvalId:null});
    }
    if (cmd==="backup_stop") return update(args.id,prior.operation==="backup"?"incomplete":"unknown",{unknownOutcome:prior.operation==="restore",exitCode:1});
    if (cmd==="backup_verify_through") {
      const t=[source,target,occupied,current].find(t=>t.profileId===args.profileId && t.revision===args.revision);
      if (!t || !prior.holdsTarget) throw Error("This restore does not hold its target. Verify it with its own profile.");
      if (state.through==="refused") return update(args.id,"unavailable",{message:"The chosen profile reaches a different PostgreSQL database or role."});
      if (state.through==="writer_active") return update(args.id,"writer_active",{message:"Wait for the original PostgreSQL writer to finish before verifying."});
      return update(args.id,"verified",{target:{...t,database:prior.target.database,version:prior.target.version},checks:summary,baselineSamples:samples,targetSamples:samples,differences:[]});
    }
    if (cmd==="backup_verify") return update(args.id,state.proof,{checks:summary,baselineSamples:samples,targetSamples:samples,differences:state.proof==="different"?
      [{object:"Invoice 102 · total",expected:"-0.00000001",observed:"0.00000000"}]:[]});
    throw Error("Unexpected command "+cmd);
  }};
}
export async function verifyPostgresBackup(browser, origin, watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  watch(page); await page.addInitScript(backupBridge);
  const button=name=>page.getByRole("button",{name,exact:true});
  const heading=name=>page.getByRole("heading",{name,exact:true});
  const panel=page.getByRole("region",{name:"PostgreSQL backup and restore"});
  const select=page.getByLabel("Saved target database");
  const set=(k,v)=>page.evaluate(([k,v])=>{window.backupFixture[k]=v;},[k,v]);
  const calls=name=>page.evaluate(name=>window.backupFixture.calls.filter(x=>x.cmd===name).length,name);
  // The window's unfinished-work mark, as the native close and quit questions see it.
  const unfinished=pending=>page.waitForFunction(pending=>window.backupFixture.calls.filter(x=>x.cmd==="workbench_window_changes").at(-1)?.args.pending===pending,pending);
  async function enter(database="orders_dev") {await button(database).click();await button("Back up database…").click();await panel.waitFor();}
  async function choose(id) {await select.selectOption(id);await button("Check target").click();}
  async function submit() {
    await button("Review restore…").click();
    const restore = button("Restore to orders_recovery");
    assert.equal(await restore.isDisabled(),true);
    await page.getByRole("checkbox",{name:"I trust the creators of this archive’s database objects."}).check();
    await restore.click();
  }
  try {
    await page.goto(origin);
    await page.getByRole("button",{name:"Collapse database",exact:true}).click();
    assert.equal(await button("customers").isVisible(),false);
    await button("Expand database").click();await button("customers").waitFor();
    await set("unavailable",true);await enter();await heading("Compatible PostgreSQL utilities required").waitFor();
    assert(await button("Create archive").isDisabled());await set("unavailable",false);await button("Check utilities again").click();
    await set("cancel",true);await button("Choose file…").click();await panel.getByText("No file chosen").waitFor();
    await set("cancel",false);await button("Choose file…").click();await button("Create archive").click();await heading("Backup progress").waitFor();
    await unfinished(true);
    await button("Stop backup").click();await heading("Backup incomplete").first().waitFor();
    await unfinished(false);
    await panel.getByText("Redacted activity log").click();await panel.getByText("PostgreSQL utility exit · 1").waitFor();await button("Prepare new backup").click();
    await button("Choose file…").click();await button("Create archive").click();await heading("Archive created").waitFor();
    await button("Restore to another database…").click();await choose("development");await panel.getByText("This is the backup source",{exact:true}).waitFor();
    assert(await button("Review restore…").isDisabled());await choose("occupied");await panel.getByText("The target contains user objects",{exact:true}).waitFor();
    await set("changed",true);await choose("recovery");await panel.getByText("Archive fingerprint changed",{exact:true}).waitFor();
    await set("changed",false);await set("delay",true);await choose("recovery");await select.selectOption("occupied");await page.waitForTimeout(400);
    assert.equal(await select.inputValue(),"occupied");assert(await button("Review restore…").isDisabled());await choose("recovery");
    for (const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await page.setViewportSize({width,height});await panel.getByRole("heading",{name:"Destination checks"}).waitFor();
      assert(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Backup panel width "+width);
      await button("Review restore…").click();const dialog=page.getByRole("dialog");
      assert(await dialog.getByRole("button",{name:"Cancel"}).evaluate(e=>e===document.activeElement));
      assert.match(await dialog.innerText(),/Revision 1/);assert.match(await dialog.innerText(),/ds_restore/);
      assert(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      await page.keyboard.press("Escape");assert(await button("Review restore…").evaluate(e=>e===document.activeElement));
    }
    assert.equal(await calls("backup_restore"),0);
    await page.setViewportSize({width:1440,height:900});await set("lose",true);await submit();
    await heading("Decision not confirmed").waitFor();assert(await button("Review restore…").isDisabled());
    await set("wrong",true);await button("Read utility receipt").click();await panel.getByText(/does not match the selected database/).waitFor();
    await button("Read utility receipt").click();await heading("Restore outcome unknown").waitFor();
    const observed=panel.getByText("The original restore outcome remains unknown.",{exact:true});await observed.waitFor();
    const another=button("Verify with another saved profile…");
    async function through(mode) {
      await set("through",mode);await another.click();const dialog=page.getByRole("dialog");
      assert(await dialog.getByRole("button",{name:"Cancel"}).evaluate(e=>e===document.activeElement));
      assert.match(await dialog.innerText(),/Original cluster\s+db\.invalid · 5432/);
      assert.match(await dialog.innerText(),/Original database\s+orders_recovery/);assert.match(await dialog.innerText(),/Original role\s+ds_restore/);
      assert.equal(await dialog.getByLabel("Saved PostgreSQL profile").inputValue(),"");
      const development=dialog.getByRole("option",{name:"Development · orders_dev · ds_backup · r2 · different role"});
      assert(await development.evaluate(o=>o.disabled),await development.evaluate(o=>o.outerHTML));assert(!(await dialog.getByRole("option",{name:/Recovery TLS/}).isDisabled()));assert.equal(await dialog.getByText("Checks cluster").count(),0);
      const verify=dialog.getByRole("button",{name:"Verify",exact:true});assert(await verify.isDisabled());
      const profile=dialog.getByLabel("Saved PostgreSQL profile");await profile.selectOption("recovery-tls@3");await dialog.getByText("Checks cluster").waitFor();
      assert.match(await dialog.innerText(),/Checks cluster\s+db\.invalid · 5432\s+Checks database\s+orders_recovery\s+Checks as role\s+ds_restore/);
      await profile.focus();
      await page.keyboard.press("Tab");await page.keyboard.press("Tab");assert(await verify.evaluate(e=>e===document.activeElement));
      await page.keyboard.press("Enter");await dialog.waitFor({state:"detached"});
    }
    await another.click();await page.getByRole("dialog").getByText("Recovery TLS · orders_recovery · ds_restore · r3").waitFor({state:"attached"});
    await page.keyboard.press("Escape");assert(await another.evaluate(e=>e===document.activeElement));
    assert.equal(await calls("backup_verify_through"),0);
    await through("refused");await heading("Verification unavailable").waitFor();
    await panel.getByText("The chosen profile reaches a different PostgreSQL database or role.").first().waitFor();
    await through("writer_active");await heading("Original writer still active").waitFor();
    await through("verified");await heading("Archived contents observed").waitFor();assert.equal(await another.count(),0);
    await panel.getByText(/Recovery TLS · PostgreSQL 16\.16 · ds_restore · Revision 3/).first().waitFor();
    const sent=await page.evaluate(()=>window.backupFixture.calls.filter(x=>x.cmd==="backup_verify_through").map(x=>x.args));
    assert.equal(sent.length,3);assert(sent.every(x=>x.id===sent[0].id && x.profileId==="recovery-tls" && x.revision===3));
    for (const [phase,title] of [["writer_active","Original writer still active"],["unavailable","Verification unavailable"],["partial","Restore verification is partial"],["different","Restored contents differ"]]) {
      await set("proof",phase);await button("Check on fresh connection").click();await heading(title).waitFor();await observed.waitFor();
    }
    await panel.getByText("0.00000000",{exact:true}).waitFor();assert.equal(await calls("backup_restore"),1);
    await page.reload();await enter();await panel.getByRole("button",{name:/Restore receipt · orders_recovery Restored contents differ/}).click();
    await panel.getByText("0.00000000",{exact:true}).waitFor();await observed.waitFor();assert.equal(await calls("backup_restore"),0);
    await button("View archive receipt").click();await button("Restore to another database…").click();await choose("recovery");
    await submit();await heading("Restore acknowledged").waitFor();await set("proof","verified");await button("Verify restored database").click();
    await heading("Archived contents verified").waitFor();await panel.getByText("Independent comparison",{exact:true}).waitFor();assert.equal(await observed.count(),0);
    await panel.getByText("2 of 145 rows").first().click();await panel.getByText('["102"]',{exact:true}).first().waitFor();
    await page.evaluate(()=>sessionStorage.setItem("bk-launch","recovery"));
    await page.reload();await enter("orders_recovery");await button("More receipts").click();
    await panel.getByRole("button",{name:/Backup · orders_dev Archive created/}).click();await heading("Archive created").waitFor();
    await panel.getByText("Saved archive from Development / orders_dev · Opened from Recovery / orders_recovery").waitFor();
    assert.equal(await calls("backup_restore"),0);assert.equal(await calls("backup_choose"),0);assert.equal(await calls("backup_start"),0);
    await button("Restore to another database…").click();await choose("recovery");await button("Review restore…").click();
    await page.getByRole("dialog").getByText("orders_dev · Development",{exact:true}).waitFor();
    await page.keyboard.press("Escape");assert.equal(await calls("backup_restore"),0);
  } finally {await page.close();}
  console.log("PostgreSQL backup and restore renderer passed native file cancellation, utility progress, seven viewports, bound decisions, lost replies, verification through another saved profile, reattachment from a recovery profile, partial coverage and independent comparison.");
}
