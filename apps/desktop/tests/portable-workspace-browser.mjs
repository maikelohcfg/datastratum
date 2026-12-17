import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function portableBridge(files){
  const original=window.__TAURI_INTERNALS__.invoke;
  const reference={id:"ecommerce-development",path:"connections/development.yaml",driver:"postgresql",environment:"development",mapping:null,stale:false};
  const profile={id:"profile-sql",name:"Workbench QA",database:"fixture",revision:4,driver:"postgresql",environment:"development"};
  const filePath="queries/monthly-revenue.sql";
  const view={id:"workspace",name:"Ecommerce",folder:"/fixtures/ecommerce",version:1,fingerprint:"",trusted:false,changed:false,files,
    queries:[{path:filePath,reference:reference.id}],references:[reference],problem:null,profilesAfter:"prev",profileProblem:null,trustProblem:null,profiles:[{...profile,id:"aaa",environment:"staging"}]};
  const hash=async text=>Array.from(new Uint8Array(await crypto.subtle.digest("SHA-256",new TextEncoder().encode(text))),b=>b.toString(16).padStart(2,"0")).join("");
  const f=window.portableFixture={calls:[],view,mode:"",connected:false,n:0,adopted:[],pending:null,
    async digest(){const lines=await Promise.all([...view.files].sort((a,b)=>a.path<b.path ? -1 : a.path>b.path ? 1 : 0).map(async f=>f.path+"\0"+await hash(f.contents)+"\n"));return hash(lines.join(""));},
    async update(sql){view.trusted=false;view.changed=true;view.files.find(f=>f.path===filePath).contents=sql;view.fingerprint=await this.digest();window.dispatchEvent(new Event("focus"));}};
  const ready=f.digest().then(d=>{view.fingerprint=d;});
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(cmd==="workbench_context" && !f.connected)return {state:"disconnected"};
    if(cmd==="editor_attached" && a.onlyAdopted)return f.adopted.includes(a.editorId);
    if(!cmd.startsWith("portable_"))return original(cmd,a);
    await ready;f.calls.push({cmd,...a});
    if(cmd==="portable_choose"){
      if(f.mode==="cancel")return null;
      if(f.mode==="incompatible")return {...view,id:"bad",version:2,trusted:false,problem:"Version 2 is unsupported."};
      if(f.mode==="bad-view")return {...view,fingerprint:"0".repeat(64)};
    }
    if(a.workspaceId==="bad")return {...view,id:"bad",version:2,trusted:false,problem:"Version 2 is unsupported."};
    if(cmd==="portable_profiles")return {profiles:[profile],after:null};
    if(cmd==="portable_map"){
      if(a.reference!==reference.id || a.profileId!==profile.id || a.revision!==profile.revision || a.fingerprint!==view.fingerprint)throw "Wrong mapping";
      reference.mapping={...profile};reference.stale=false;
    }
    if(cmd==="portable_trust"){if(a.fingerprint!==view.fingerprint || !a.consent)throw "Stale consent";view.trusted=true;view.changed=false;}
    if(cmd==="portable_forget")view.trusted=false;
    if(cmd==="portable_connect"){
      if(!view.trusted || reference.stale || !reference.mapping || a.fingerprint!==view.fingerprint)throw "Unreviewed target";
      f.connected=true;return (await original("workbench_context",{})).target;
    }
    if(cmd==="portable_draft"){
      if(!f.connected || !view.trusted || a.fingerprint!==view.fingerprint || a.path!==filePath || a.sessionId!=="catalog-sql")throw "Unreviewed draft";
      const editor=await original("editor_open",{sessionId:a.sessionId});
      const sql=view.files.find(v=>v.path===filePath).contents,requestId="handoff-"+ ++f.n;
      f.pending={requestId,editor};
      return {requestId,open:{editor,sql:f.mode==="altered" ? sql+" " : sql,sqlFingerprint:await hash(sql),sessionId:a.sessionId,connectionId:profile.id,connectionRevision:profile.revision}};
    }
    if(cmd==="portable_release"){if(f.pending?.requestId===a.requestId)f.pending=null;return;}
    if(cmd==="portable_opened"){
      if(a.requestId!==f.pending?.requestId || a.editorId!==f.pending.editor.editorId || a.sqlFingerprint!==await hash(view.files.find(v=>v.path===filePath).contents))throw "Wrong editor";
      f.visibleAtAck=!!document.querySelector('.sql-document:not([hidden]) .monaco-editor') && document.querySelector('.editor-tabs [aria-selected=true]')?.textContent.includes('monthly-revenue.sql');
      if(f.mode==="hold")await new Promise(resolve=>f.resume=resolve);
      f.adopted.push(a.editorId);f.pending=null;return;
    }
    return structuredClone(view);
  };
}
export async function verifyPortableWorkspace(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  const folder=new URL("../../../docs/design/portable-workspace-v1/example/ecommerce-database/",import.meta.url);
  const files=[["datastratum.yaml","manifest"],["connections/development.yaml","reference"],["queries/monthly-revenue.sql","sql"]].map(([path,kind])=>({path,kind,contents:readFileSync(new URL(path,folder),"utf8")}));
  files.push(...["\u{10000}","\ue000"].map((name,i)=>({path:"queries/"+name+".sql",kind:"sql",contents:"SELECT "+i+";\n"})));
  const b=name=>p.getByRole("button",{name,exact:true}),h=name=>p.getByRole("heading",{name,exact:true});
  const scope=p.locator(".port-scroll:visible"),check=p.getByRole("checkbox",{name:"Trust these reviewed workspace files on this device."});
  const choose=p.getByRole("region",{name:"Portable workspaces"}).getByRole("button",{name:"Open workspace…",exact:true}),draft=b("Open as SQL draft"),approve=b("Trust reviewed files");
  const mode=str=>p.evaluate(v=>window.portableFixture.mode=v,str);
  const trust=async()=>{await b("Review workspace trust…").click();await check.check();await approve.click();};
  const calls=cmd=>p.evaluate(c=>window.portableFixture.calls.filter(x=>x.cmd===c),cmd);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture].map(fn=>"("+fn.toString()+")();").join("")+"("+portableBridge.toString()+")("+JSON.stringify(files)+");"});
    await p.goto(origin);
    await mode("cancel");await choose.click();await h("Open a workspace").waitFor();
    await mode("incompatible");await choose.click();await h("Workspace cannot be opened").waitFor();assert.equal(await check.count(),0);
    await mode("");await choose.click();await h("Ecommerce").waitFor();assert(await draft.isDisabled());
    assert.equal(await scope.locator("pre").textContent(),files[2].contents);
    await b("Review workspace trust…").click();assert(await approve.isDisabled());await check.check();await b("Keep inspecting").click();
    await b("Review workspace trust…").click();assert(await approve.isDisabled());await check.check();
    const changed="\uFEFFselect '💾';\rselect 20;\r\nselect 30;\n";await p.evaluate(sql=>window.portableFixture.update(sql),changed);
    await scope.getByText(/Workspace contents changed/).waitFor();assert.equal(await approve.count(),0);
    await trust();await b("Resolve connection…").click();const sel=p.getByLabel("Local profile",{exact:true});
    assert(await b("Save local mapping").isDisabled());assert.equal(await sel.locator("option:disabled").count(),1);
    await b("Load more profiles").click();await sel.selectOption(JSON.stringify(["profile-sql",4]));await b("Save local mapping").click();
    assert.equal((await calls("portable_connect")).length,0);await b("Connect saved profile").click();
    await h("Ecommerce").waitFor();await draft.waitFor();assert(await draft.isEnabled());
    await mode("altered");await draft.click();await scope.getByText(/receipt did not match/).waitFor();assert.equal((await calls("portable_opened")).length,0);
    assert.equal((await calls("portable_release")).length,1);
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]){
      await p.setViewportSize({width,height});
      await p.waitForFunction(()=>{const el=document.querySelector(".port-scroll");return el && el.scrollWidth<=el.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1;},null,{timeout:2500,polling:"raf"});
      const measure=await scope.evaluate(el=>({panel:el.scrollWidth,space:el.clientWidth,document:document.documentElement.scrollWidth,window:innerWidth,overflow:[...el.querySelectorAll("*")].filter(n=>n.getBoundingClientRect().right>el.getBoundingClientRect().right+2).slice(0,6).map(n=>[n.tagName,n.className,n.clientWidth])}));
      assert(measure.panel<=measure.space+1 && measure.document<=measure.window+1,JSON.stringify(measure));
    }
    await p.setViewportSize({width:1440,height:900});await mode("hold");await draft.click();
    await p.waitForFunction(()=>typeof window.portableFixture.resume==="function");const panel=p.locator(".sql-document:visible");
    assert(await panel.getByRole("button",{name:"Run all",exact:true}).isDisabled());assert(await p.evaluate(()=>window.portableFixture.visibleAtAck));
    await p.evaluate(()=>window.portableFixture.resume());await p.waitForFunction(()=>window.portableFixture.adopted.length===1);
    await p.waitForFunction(()=>!document.querySelector(".sql-document:not([hidden]) button[title^='Run all']")?.disabled);
    assert.equal(await p.evaluate(()=>window.sqlCalls.filter(c=>["editor_start","editor_estimate"].includes(c.command)).length),0);
    const sql=changed.slice(1),input=panel.locator("textarea.inputarea").first();
    await input.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.press("ArrowLeft");
    await p.keyboard.press("ArrowDown");await p.keyboard.press("Home");await p.keyboard.press("Shift+End");
    await panel.getByRole("button",{name:/^Run selection/}).click();await p.waitForFunction(()=>window.sqlCalls.some(c=>c.command==="editor_start"));
    const submitted=await p.evaluate(()=>window.sqlCalls.find(c=>c.command==="editor_start").args);
    assert.equal(submitted.source,sql);assert.equal(submitted.start,sql.indexOf("select 20"));assert.equal(submitted.end,submitted.start+"select 20;".length);
    await panel.getByRole("button",{name:"Run all",exact:true}).click();
    await p.waitForFunction(s=>window.sqlCalls.some(c=>c.command==="editor_start" && c.args.scope==="all" && c.args.source===s),sql);
    await input.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.press("ArrowLeft");
    await panel.getByRole("button",{name:"Format SQL",exact:true}).click();await panel.getByRole("button",{name:"Undo formatting"}).click();
    await p.waitForFunction(s=>window.sqlCalls.filter(c=>c.command==="editor_describe_parameters").at(-1)?.args.source===s,sql);
    const formatted=await p.evaluate(()=>window.sqlCalls.filter(c=>c.command==="editor_validate_format").at(-1).args);
    assert.equal(formatted.source,sql);
    await input.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.press("ArrowLeft");await p.keyboard.press("ArrowDown");
    await p.keyboard.press("End");await p.keyboard.insertText(" -- edited");
    await p.waitForFunction(s=>window.sqlCalls.filter(c=>c.command==="editor_describe_parameters").at(-1)?.args.source===s,sql.replace("select 20;","select 20; -- edited"));
    await p.getByRole("tab",{name:"Workspace",exact:true}).click();await b("Forget workspace trust").click();assert(await draft.isDisabled());
    await p.evaluate(()=>{window.portableFixture.view.references[0].stale=true;window.dispatchEvent(new Event("focus"));});
    await scope.getByText(/Local profile changed/).waitFor();await b("Resolve connection…").click();assert(await b("Save local mapping").isDisabled());await b("Back to workspace").click();
    await p.evaluate(()=>{window.portableFixture.view.trustProblem="Another desktop owns the trust store.";window.dispatchEvent(new Event("focus"));});
    await scope.getByText("Another desktop owns the trust store.").waitFor();assert(await b("Review workspace trust…").isDisabled());
    await scope.getByRole("button",{name:"datastratum.yaml Manifest"}).click();assert.equal(await scope.locator("pre").textContent(),files[0].contents);
    await mode("bad-view");await choose.click();await scope.getByText(/receipt did not match/).waitFor();
    assert.equal((await calls("portable_opened")).length,1);
    console.log("Portable workspace renderer passed exact files, changed trust and stale mapping, disabled incompatible profiles, explicit connect, released altered draft, visible mixed-EOL/BOM Monaco handoff, no automatic execution, exact Run selection/Run all and formatting undo across seven widths.");
  }finally{await p.close();}
}
