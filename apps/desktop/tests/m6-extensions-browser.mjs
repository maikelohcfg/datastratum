import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {fileURLToPath} from "node:url";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
import {multiHost} from "./multi-connection-browser.mjs";

export function extensionsBridge(definition){
  const base=window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.metadata={currentWindow:{label:"main"},currentWebview:{label:"main"}};
  const info={id:"org.example.markdown",name:"Markdown table",version:"1.0",extension:"md",publisher:"Example Community",protocol:1,fingerprint:"a".repeat(64),signer:null};
  const plugin={plugin:info,enabled:true};
  const profile={id:"profile-sql",name:"Development",database:"fixture",revision:4,driver:"postgresql",environment:"development"};
  const ref={id:"ecommerce-development",driver:"postgresql",environment:"development",path:"connections/dev.yaml",mapping:profile,stale:false};
  const job={id:"daily-development-backup",name:"Daily development backup",path:"jobs/daily-backup.yaml",reference:ref.id};
  const digest=async t=>Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(t))),b=>b.toString(16).padStart(2,"0")).join("");
  const files=[{path:ref.path,kind:"reference",contents:"driver: postgresql\n"},{path:"datastratum.yaml",kind:"manifest",contents:"version: 1\n"},{path:job.path,kind:"job",contents:definition}];
  const workspace={id:"w",name:"Ecommerce",folder:"/local/Ecommerce",version:1,fingerprint:"",trusted:true,changed:false,files,references:[ref],queries:[],profiles:[profile],jobs:[job],problem:null,trustProblem:null,profilesAfter:null,profileProblem:null};
  const r={workspaceId:"w",folderIdentity:"folder",jobId:job.id,name:job.name,path:job.path,definition,workspaceFingerprint:"",jobFingerprint:"",reference:ref.id,schema:"public",cron:"0 18 * * *",timezone:"America/Cancun",profile,trusted:true,authorityId:"source"};
  const schedule={review:r,phase:"inactive",reason:null,nextAt:null,outputFolder:null,activationId:null,reviewId:null,runs:[]};
  const prepare=(async()=>{workspace.fingerprint=r.workspaceFingerprint=await digest((await Promise.all(files.map(async f=>f.path+"\0"+await digest(f.contents)+"\n"))).join(""));r.jobFingerprint=await digest(definition);})();
  const f=window.extensionsFixture={calls:[],installed:[],runs:new Map(),mode:"",schedule,
    occurrence(){schedule.runs=[{id:"run",occurrence:"2026-12-02T23:00:00Z",phase:"running",reason:null,startedAt:"2026-12-02T23:00:00Z",endedAt:null,archive:null,
      steps:[{id:"snapshot",phase:"completed",detail:"Captured public schema",sqlstate:null,exitCode:null},{id:"backup",phase:"running",detail:null,sqlstate:null,exitCode:null},{id:"verify",phase:"pending",detail:null,sqlstate:null,exitCode:null}]}];window.dispatchEvent(new Event("focus"));}};
  const key=cmd=>cmd.startsWith("schedule_")||cmd.startsWith("plugin_")||cmd.startsWith("portable_")||cmd==="workbench_window_close";
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={},options)=>{
    if(!key(cmd))return base(cmd,a,options);
    await prepare;f.calls.push({cmd,...a});
    if(cmd==="portable_choose" || cmd==="portable_state")return structuredClone(workspace);
    // DataStratum already asked natively: the page must show nothing.
    if(cmd==="schedule_closing")return f.mode==="asked-natively" ? null : f.mode==="already-finished" ? [] : ["run"];
    if(cmd==="schedule_close_pending")return null;
    if(cmd==="schedule_shutdown" || cmd==="workbench_window_close")return;
    if(cmd==="schedule_history_jobs")return a.after ? [] : [job,{...job,id:"retired",name:"Retired daily backup"}];
    if(cmd.startsWith("schedule_") && a.jobId==="retired"){
      f.old ??= {review:{...r,jobId:"retired",name:"Retired daily backup",trusted:false,authorityId:null},phase:"historical",activationId:null,outputFolder:"/local/backups",runs:[
        {id:"earlier-run",phase:"running",occurrence:"2026-12-01T23:00:00Z",startedAt:"2026-12-01T23:00:00Z",endedAt:null,reason:null,steps:[]}]};
      if(cmd==="schedule_run_review")return {...f.old.review,timezone:"Etc/UTC",name:"Saved original name"};
      if(cmd==="schedule_cancel")f.old.runs[0].phase="cancelled";
      if(cmd==="schedule_verify")f.old.runs[0].reason="Checked the earlier local archive.";
      if(!["schedule_view","schedule_run_review","schedule_cancel","schedule_verify"].includes(cmd))throw "Historical record cannot activate.";
      return structuredClone(f.old);
    }
    if(cmd.startsWith("schedule_")){
      if(a.workspaceId!=="w" || a.jobId!==job.id)throw "Wrong workspace";
      if(cmd==="schedule_run_review"){if(a.runId!=="run")throw "Unknown run";return {...r,name:"Original backup name",timezone:"Etc/UTC",definition:"# Historical definition\n"+definition};}
      if(cmd==="schedule_choose_output"){schedule.outputFolder="/local/backups";schedule.reviewId="review";}
      if(cmd==="schedule_enable"){
        if(a.reviewId!=="review" || !a.consent || a.fingerprint!==r.workspaceFingerprint)throw "Stale review";
        Object.assign(schedule,{phase:"active",activationId:"act",nextAt:"2026-12-02T23:00:00Z",reviewId:null});}
      if(cmd==="schedule_disable"){if(a.activationId!=="act")throw "Wrong activation";Object.assign(schedule,{phase:"disabled",activationId:null});}
      if(cmd==="schedule_cancel")schedule.runs[0].phase="cancelled";
      if(cmd==="schedule_verify")schedule.runs[0].reason="Archive readable; original worker exit unconfirmed.";
      return structuredClone(schedule);
    }
    if(cmd==="plugin_list")return structuredClone(f.installed);
    if(cmd==="plugin_choose")return {reviewId:"pkg",plugin:{...info}};
    if(cmd==="plugin_install"){
      if(!a.trustNative || a.reviewId!=="pkg" || a.fingerprint!==info.fingerprint)throw "Wrong package";
      f.installed=[plugin];return structuredClone(plugin);
    }
    if(cmd==="plugin_enable"){if(a.id!==info.id || a.fingerprint!==info.fingerprint)throw "Wrong plugin";plugin.enabled=a.enabled;return structuredClone(plugin);}
    if(cmd==="plugin_remove"){if(a.id!==info.id || a.fingerprint!==info.fingerprint)throw "Wrong plugin";f.installed=[];return null;}
    if(cmd==="plugin_destination"){
      const page=await base("editor_page",{...a,index:a.index});const w={reviewId:"dest",plugin:info,sessionId:a.sessionId,editorId:a.editorId,runId:a.runId,statement:a.statement,index:a.index,
        connectionId:"profile-sql",connectionRevision:4,firstRow:page.firstRow,rows:page.page.rows.length,columns:page.columns,inputBytes:156,destination:"/local/exports/orders.md"};
      if(f.mode==="wrong")w.index+=1;return w;
    }
    if(cmd==="plugin_start"){if(a.reviewId!=="dest" || a.fingerprint!==info.fingerprint)throw "Wrong input";const id=a.reviewId;
      const run={id,pluginId:info.id,phase:"running",bytes:0,rows:0,message:null};f.runs.set(id,run);if(f.mode==="lost-start")throw "Start receipt unavailable";return structuredClone(run);}
    if(cmd==="plugin_cancel")f.runs.get(a.runId).phase="cancelled";
    if(cmd==="plugin_status" || cmd==="plugin_cancel")return structuredClone(f.runs.get(a.runId));
    throw Error("Unexpected "+cmd);
  };
}

async function verifySharedSchedules(browser,origin,watch,definition){
  const page=await browser.newPage({viewport:{width:760,height:640}});watch(page);
  try{
    await page.addInitScript({content:[multiHost,mcpEventFixture].map(fn=>"("+fn.toString()+")();").join("")+"("+extensionsBridge.toString()+")("+JSON.stringify(definition)+");"});
    await page.goto(origin);
    const explorer=page.getByRole("complementary",{name:"Explorer"});
    const tabs=page.getByRole("tablist",{name:"Workspace documents"});
    const prod=explorer.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({has:page.getByRole("button",{name:/^Orders prod/})});
    await prod.getByRole("button",{name:/^Orders prod/}).click();
    await prod.getByRole("button",{name:"orders",exact:true}).click();
    await explorer.getByRole("button",{name:"New SQL for selected database"}).click();
    await tabs.getByRole("tab",{name:/query-1.sql.*Orders prod/}).waitFor();
    const scope=await tabs.getByRole("tab",{selected:true}).getAttribute("aria-controls");
    await page.getByRole("button",{name:"Find a command",exact:true}).click();
    await page.getByRole("dialog",{name:"Command palette"}).getByRole("button",{name:"Open workspace…",exact:true}).click();
    const portal=page.locator(".connection-pane:not([hidden])").getByRole("tabpanel",{name:/Workspace/});
    await portal.getByRole("heading",{name:"Ecommerce",exact:true}).waitFor();
    assert.equal(await tabs.getByRole("tab",{selected:true}).getAttribute("aria-controls"),scope);
    assert(await portal.locator(".port-scroll").evaluate(el=>el.scrollWidth<=el.clientWidth+1));
    // No schedule data is read before the schedules are opened. The page only asks once,
    // when it starts, whether a scheduled-run close question is open for this window.
    assert.equal(await page.evaluate(()=>window.extensionsFixture.calls.filter(call=>call.cmd.startsWith("schedule_") && call.cmd!=="schedule_close_pending").length),0);
    assert.equal(await page.evaluate(()=>window.extensionsFixture.calls.filter(call=>call.cmd==="schedule_close_pending").length),1);

    const entry=portal.getByRole("button",{name:"Jobs and schedules",exact:true});
    await entry.press("Enter");
    await page.getByRole("heading",{name:"Daily development backup",exact:true}).waitFor();
    await page.getByText("Workspace / Ecommerce / Jobs and schedules",{exact:true}).waitFor();
    assert.equal(await tabs.getByRole("tab",{selected:true}).getAttribute("aria-controls"),scope);
    const schedules=tabs.getByRole("tab",{name:/Jobs and schedules.*Orders prod/});
    await schedules.waitFor();
    assert(await schedules.evaluate(tab=>tab===document.activeElement));
    await tabs.getByRole("tab",{name:/^Workspace.*Orders prod/}).click();
    await entry.click();
    assert.equal(await schedules.count(),1);
    assert.equal(await schedules.getAttribute("aria-selected"),"true");
    // The close-question check the page made when it started is counted above.
    const native=await page.evaluate(()=>window.extensionsFixture.calls.filter(call=>(call.cmd.startsWith("schedule_") && call.cmd!=="schedule_close_pending") || call.cmd==="portable_connect"));
    assert(native.some(call=>call.cmd==="schedule_view" && call.jobId==="daily-development-backup"));
    assert(native.every(call=>["schedule_history_jobs","schedule_view"].includes(call.cmd) && call.workspaceId==="w"));
    assert.equal(await page.evaluate(()=>window.host.calls.filter(call=>call.cmd==="workspace_open").length),0);
    console.log("Shared portable workspace opens and reselects its schedules without allocating a workspace or activating a job.");
  }finally{await page.close();}
}

export async function verifyM6Extensions(browser,origin,watch){
  const def=readFileSync(new URL("../../../examples/workspaces/ecommerce-jobs/jobs/daily-backup.yaml",import.meta.url),"utf8");
  await verifySharedSchedules(browser,origin,watch,def);
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  const b=n=>p.getByRole("button",{name:n,exact:true}),h=n=>p.getByRole("heading",{name:n,exact:true});
  const calls=cmd=>p.evaluate(s=>window.extensionsFixture.calls.filter(x=>x.cmd===s),cmd);
  const capture=async name=>{if(process.env.DATASTRATUM_CAPTURE_PLUGINS!=="1")return;await p.evaluate(async()=>{await document.fonts.ready;await new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve)));});await p.screenshot({path:fileURLToPath(new URL("../../../target/plugin-captures/"+name,import.meta.url)),animations:"disabled"});};
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture].map(fn=>"("+fn.toString()+")();").join("")+"("+extensionsBridge.toString()+")("+JSON.stringify(def)+");"});
    await p.goto(origin);await p.getByRole("region",{name:"Portable workspaces"}).getByRole("button",{name:"Open workspace…",exact:true}).click();await h("Ecommerce").waitFor();await b("Jobs and schedules").click();await h("Daily development backup").waitFor();
    const choices=p.getByRole("combobox",{name:"Workspace job",exact:true});
    await choices.selectOption("retired");await h("Retired daily backup").waitFor();assert.equal(await b("Review activation…").count(),0);
    await b("View receipt").click();await p.getByText("Saved original name",{exact:true}).waitFor();
    await b("Cancel run…").click();await b("Cancel run").click();await p.waitForFunction(()=>window.extensionsFixture.old.runs[0].phase==="cancelled");
    await p.evaluate(()=>{window.extensionsFixture.old.runs[0].phase="uncertain";window.dispatchEvent(new Event("focus"));});
    await b("Check output").click();await p.getByText("Checked the earlier local archive.").waitFor();
    await choices.selectOption("daily-development-backup");await h("Daily development backup").waitFor();
    await b("Review activation…").click();assert(await b("Enable schedule").isDisabled());await b("Choose local folder…").click();
    const consent=p.getByRole("checkbox",{name:/Allow this job to run/});await consent.check();await b("Enable schedule").click();await b("Disable schedule…").waitFor();
    assert.equal((await calls("schedule_enable")).length,1);assert.equal((await calls("schedule_cancel")).filter(c=>c.jobId!=="retired").length,0);
    await p.evaluate(()=>window.extensionsFixture.occurrence());await b("View receipt").click();await p.getByText("Original backup name",{exact:true}).waitFor();await p.getByText("Etc/UTC",{exact:true}).waitFor();
    await p.getByText("Portable job definition",{exact:true}).click();await p.getByText(/# Historical definition/).waitFor();await b("Cancel run…").click();await b("Go back").click();
    assert.equal((await calls("schedule_cancel")).filter(c=>c.jobId!=="retired").length,0);await b("Cancel run…").click();await b("Cancel run").click();await b("Back to schedule").click();
    await p.evaluate(()=>{window.extensionsFixture.schedule.runs[0].phase="uncertain";window.dispatchEvent(new Event("focus"));});
    await b("View receipt").click();await b("Check output").click();await p.getByText(/original worker exit unconfirmed/).waitFor();
    await b("Back to schedule").click();await b("Disable schedule…").click();await b("Disable schedule").click();await b("Review activation…").waitFor();
    await p.evaluate(()=>window.emitMcpFixture("schedule-close-request",{ticket:"ticket-1"}));await b("Keep desktop open").click();
    assert.equal((await calls("schedule_closing")).at(-1).ticket,"ticket-1");
    const kept=(await calls("schedule_shutdown")).at(-1);assert.equal(kept.ticket,"ticket-1");assert.equal(kept.mode,"keep_open");
    await p.evaluate(()=>{window.extensionsFixture.mode="asked-natively";window.emitMcpFixture("schedule-close-request",{ticket:"ticket-2"});});
    await p.waitForFunction(()=>window.extensionsFixture.calls.some(x=>x.cmd==="schedule_closing" && x.ticket==="ticket-2"));await p.waitForTimeout(200);assert.equal(await b("Keep desktop open").count(),0);
    await p.evaluate(()=>{window.extensionsFixture.mode="already-finished";window.emitMcpFixture("schedule-close-request",{ticket:"ticket-3"});});
    await p.waitForFunction(()=>window.extensionsFixture.calls.some(x=>x.cmd==="workbench_window_close"));assert.equal(await b("Keep desktop open").count(),0);
    await b("Export formatters").click();await b("Choose plugin package…").click();const trust=p.getByRole("checkbox",{name:"I trust this native formatter on this device."});
    await trust.waitFor();assert(await b("Install formatter").isDisabled());await p.getByText("Unsigned package").waitFor();await p.getByText("Publisher named by the package",{exact:true}).waitFor();await capture("installation.png");
    await trust.check();await b("Install formatter").click();await b("Disable formatter").click();await b("Enable formatter").click();await b("Remove formatter…").click();await b("Keep formatter").click();
    await b("New SQL editor").click();const editor=p.locator(".sql-document:visible textarea.inputarea").first();await editor.focus();await p.keyboard.insertText("SELECT 1;");
    await p.getByRole("button",{name:"Run all",exact:true}).click();
    await p.getByRole("combobox",{name:"Rows per page"}).selectOption("250");
    await p.getByRole("button",{name:"Export page with plugin…"}).click();
    let dialog=p.getByRole("dialog",{name:"Export this result page"});
    await p.evaluate(()=>window.extensionsFixture.mode="wrong");await b("Choose output file…").click();await dialog.getByRole("status").waitFor();
    assert.equal((await calls("plugin_start")).length,0);await p.evaluate(()=>window.extensionsFixture.mode="");await b("Choose output file…").click();
    await b("Export reviewed page").waitFor();await dialog.getByText("Included columns").click();await capture("page.png");
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]){
      await p.setViewportSize({width,height});assert(await dialog.evaluate(el=>el.scrollWidth<=el.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1),width);
      if(width===390)await capture("compact.png");
    }
    await p.evaluate(()=>window.extensionsFixture.mode="lost-start");await b("Export reviewed page").click();await b("Cancel export").click();await p.getByText("Cancelled",{exact:true}).last().waitFor();await b("Close receipt").click();
    await p.setViewportSize({width:1440,height:900});await p.getByRole("tab",{name:"Export formatters",exact:true}).click();await h("Plugin exports").waitFor();
    assert.equal((await calls("plugin_start")).length,1);const dest=(await calls("plugin_destination")).at(-1);
    assert.deepEqual(Object.keys(dest).sort(),["cmd","id","fingerprint","sessionId","editorId","runId","statement","index","pageSize"].sort());
    assert.equal(dest.pageSize,250);
    await b("Remove formatter…").click();await b("Remove formatter").click();await p.getByText("No local export plugins installed.").waitFor();
    console.log("M6 renderer passed schedule activation, cancel, verification, disable and shutdown, package trust, enable/remove, cached result page export, mismatched destination rejection, cancellation and seven widths.");
  }finally{await p.close();}
}
