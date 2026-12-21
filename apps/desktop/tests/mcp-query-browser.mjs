import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";
import { button,calls,editor,inspector,kind,statement,write } from "../scripts/sql-parameters-browser.mjs";
import { mcpEventFixture } from "./mcp-event-fixture.mjs";

function sharedQueryHost(){
  const native=window.__TAURI_INTERNALS__,base=native.invoke.bind(native);
  native.invoke=async(cmd,a={},options)=>{
    const workspace=options?.headers?.["datastratum-workspace"];
    if(cmd==="workspaces_list")return {keys:["development","other"],limit:32,databaseParents:{}};
    if(cmd==="workbench_window_start")return null;
    if(cmd==="workbench_context" && workspace==="other")return {state:"disconnected"};
    if(a.sessionId==="catalog-sql" && workspace!=="development")throw "Wrong connection workspace";
    if(cmd==="connection_databases" || cmd==="connection_schemas")return {names:[cmd==="connection_databases"?"fixture":"public"],next:null,limited:false,message:null};
    return base(cmd,a,options);
  };
}

function queryBridge(){
  const native=window.__TAURI_INTERNALS__,base=native.invoke.bind(native);
  const client={id:"review-client",label:"Codex CLI",keyFingerprint:"a".repeat(64),clientKeyFingerprint:null,status:"paired",connected:true,grant:null};
  const state={pending:[],clients:[client],activity:[],message:"",configuration:null};
  const columns=[["id","bigint"],["status","text"],["flag","boolean"],["other","bigint"]].map(([name,nativeType])=>({name,nativeType,nullable:name!=="id"}));
  const scope={id:"scope",database:"fixture",connectionName:"Workbench QA",connectionRevision:"4",schema:"public",table:"type_cases",role:"ds_mcp_reader",primaryKey:"id",columns};
  const f=window.queryFixture={calls:[],order:[],client,n:0,mode:"",used:new Set(),adopted:new Set(),adoptionChecks:[],pending:null,review:null,sql:"",
    terminal(status){client.query.status=status;Object.assign(client.query.review,{sql:"",resultJson:"",afterKey:""});window.dispatchEvent(new Event("focus"));},
    request(id){window.emitMcpFixture("mcp-query-editor-request",id);}};
  native.invoke=async(cmd,a={},options)=>{
    if(cmd==="table_open")return {connectionId:"profile-sql",connectionRevision:4,tabId:"fixture-table",kind:"table",role:"reader",schema:"public",name:a.name,
      columns:columns.map((c,i)=>({...c,number:i+1,comparable:true,hasDefault:false,generated:false,identity:false,insertable:false,updatable:false})),
      keyColumns:[1],foreignKeys:[],canInsert:false,canUpdate:false,canDelete:false,readOnlyReason:null};
    if(cmd==="table_draft")return {version:1,changes:[]};
    if(cmd==="table_page")return {rows:[],hasMore:false,nextCursor:null};
    if(cmd==="editor_attached" && a.onlyAdopted){
      f.adoptionChecks.push(a.editorId);
      return f.adopted.has(a.editorId);
    }
    if(cmd==="mcp_clients_state"){f.order.push(cmd);return structuredClone(state);}
    if(!cmd.startsWith("mcp_query_"))return base(cmd,a,options);
    f.calls.push({cmd,...a});
    switch(cmd){
      case "mcp_query_scope":
        if(a.clientId!==client.id || a.sessionId!=="catalog-sql" || a.table!==scope.table || a.schema!==scope.schema)throw "Wrong source";
        client.query=null;scope.id="scope-"+ ++f.n;return structuredClone(scope);
      case "mcp_query_review":{
        if(a.scopeId!==scope.id || a.columns[0]!=="id")throw "Wrong projection";
        if(f.mode==="limit")throw "The complete estimate exceeds the 4 KiB disclosure limit.";
        const sql='SELECT '+a.columns.map(n=>'"'+n+'"').join(", ")+'\nFROM ONLY "public"."type_cases"\nWHERE "id" OPERATOR(pg_catalog.>) $1::pg_catalog.int8\nORDER BY "id" ASC\nLIMIT 5;';
        const resultJson=JSON.stringify({nodes:[{depth:0,type:"Limit",startupCost:"0.28",totalCost:"0.47",rows:"5",width:"15"},
          {depth:1,type:"Index Scan",startupCost:"0.28",totalCost:"148.42",rows:"4008",width:"15"}]});
        f.sql=sql;f.review={id:"review-"+ ++f.n,scope,columns:a.columns,afterKey:a.afterKey,sql,resultJson,nodeCount:2};return structuredClone(f.review);
      }
      case "mcp_query_grant":
        if(a.reviewId!==f.review.id || !a.consent)throw "Stale consent";client.query={id:"grant-"+f.n,review:structuredClone(f.review),expiresAt:"2099-01-01T00:00:00Z",allowEditor:a.allowEditor,status:"active"};break;
      // The revoke answers nothing; the page reads the state after it.
      case "mcp_query_revoke":f.terminal(client.query.status==="pendingEditor" ? "uncertainEditor" : "revoked");f.order.push(cmd);return null;
      case "mcp_query_take":{
        if(client.query?.status!=="delivered" || !client.query.allowEditor || f.used.has(a.requestId))throw "Grant ended";
        f.used.add(a.requestId);
        const digest=await crypto.subtle.digest("SHA-256",new TextEncoder().encode(f.sql));
        const hex=Array.from(new Uint8Array(digest),b=>b.toString(16).padStart(2,"0")).join("");
        const editor=await base("editor_open",{sessionId:"catalog-sql"},options);
        f.pending=editor;
        return {sql:f.sql,sqlFingerprint:f.mode==="wrong-hash" ? "e".repeat(64) : hex,sessionId:f.mode==="old-session" ? "previous" : "catalog-sql",
          connectionId:"profile-sql",connectionRevision:4,editor};
      }
      case "mcp_query_opened":{
        const host=document.getElementById("sql-panel-"+a.editorId);
        if(a.editorId!==f.pending.editorId || !host || host.hidden || !host.contains(document.activeElement))throw Error("Editor not genuinely visible and focused");
        f.visibleAtAck=host.querySelector(".monaco-editor")!==null;
        if(f.mode==="refused"){await base("editor_close",{sessionId:"catalog-sql",editorId:a.editorId});throw "Revoked";}
        if(f.mode==="paused"){
          await new Promise(r=>{f.resume=r;});
          f.completeAdoption=()=>{f.adopted.add(a.editorId);f.terminal("opened");};
          throw Error("Acknowledgement reply was lost during adoption");
        }
        f.adopted.add(a.editorId);f.terminal("opened");return;
      }
      default:throw Error(cmd);
    }
    return structuredClone(state);
  };
}

async function verifySharedMcpQuery(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  const b=name=>button(p,name),h=name=>p.getByRole("heading",{name,exact:true});
  try{
    await p.addInitScript({content:[installSqlFixture,sharedQueryHost,mcpEventFixture,queryBridge].map(fn=>"("+fn.toString()+")();").join("")});
    await p.goto(origin);
    const strip=p.getByRole("tablist",{name:"Workspace documents"});
    const explorer=p.getByRole("complementary",{name:"Explorer"});
    await explorer.getByRole("button",{name:/^Workbench QA/}).click();
    await explorer.getByRole("button",{name:"fixture",exact:true}).click();
    await explorer.getByRole("button",{name:"public",exact:true}).click();
    await explorer.getByRole("button",{name:"New SQL for selected database"}).click();
    await write(p,"SELECT 'operator draft';");
    await explorer.getByRole("button",{name:"type_cases",exact:true}).click();
    await b("Find a command").click();
    await p.getByRole("dialog",{name:"Command palette"}).getByRole("button",{name:"AI integrations",exact:true}).click();
    await p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Codex CLI/}).click();
    await b("Review query plan").click();
    await p.getByRole("checkbox",{name:/status · text/}).check();
    await p.getByLabel("Start after id").fill("9007199254740992");
    await b("Preview estimate locally").click();
    await p.getByRole("checkbox",{name:"Also allow opening this SQL as an unsent desktop draft."}).check();
    await p.getByRole("checkbox",{name:"Share this exact estimate with Codex CLI."}).check();
    await b("Grant access").click();
    await h("Query grant active").waitFor();
    await p.evaluate(()=>window.queryFixture.terminal("delivered"));
    await h("Estimate delivered").waitFor();
    await p.evaluate(()=>{window.queryFixture.mode="paused";window.queryFixture.request("shared-adopt");});
    await p.waitForFunction(()=>!!window.queryFixture.resume);
    const tab=strip.getByRole("tab",{selected:true,name:/query-2.sql.*Workbench QA/});
    const panel=p.getByRole("tabpanel",{name:/query-2.sql.*Workbench QA/});
    assert.match(await tab.getAttribute("id"),/^document-development-sql-tab-/);
    assert.equal(await panel.getAttribute("aria-labelledby"),await tab.getAttribute("id"));
    assert(await panel.getByRole("button",{name:"Run all",exact:true}).isDisabled());
    await p.evaluate(()=>window.queryFixture.resume());
    await p.waitForFunction(()=>!!window.queryFixture.completeAdoption);
    await p.evaluate(()=>window.queryFixture.completeAdoption());
    await panel.locator("button:enabled").filter({hasText:/^Run all$/}).waitFor();
    await strip.getByRole("tab",{name:/query-1.sql.*Workbench QA/}).click();
    await p.locator(".sql-document:visible .view-lines").filter({hasText:"operator draft"}).waitFor();
    assert.equal((await calls(p,"editor_start")).length,0);
    console.log("MCP query acknowledges a focused, locked draft through its scoped shared document tab and preserves the operator draft.");
  }finally{await p.close();}
}

export async function verifyMcpQuery(browser,origin,watch){
  await verifySharedMcpQuery(browser,origin,watch);
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  const b=name=>button(p,name),h=name=>p.getByRole("heading",{name,exact:true}), cb=name=>p.getByRole("checkbox",{name});
  const consent=cb("Share this exact estimate with Codex CLI."),optional=cb("Also allow opening this SQL as an unsent desktop draft.");
  const after=p.getByLabel("Start after id"),previous="SELECT 'operator draft';";
  const request=id=>p.evaluate(id=>window.queryFixture.request(id),id);
  const mode=v=>p.evaluate(v=>{window.queryFixture.mode=v;},v);
  const terminal=v=>p.evaluate(v=>window.queryFixture.terminal(v),v);
  const queryCalls=op=>p.evaluate(op=>window.queryFixture.calls.filter(c=>c.cmd===op),op);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,queryBridge].map(fn=>"("+fn.toString()+")();").join("")});
    await p.goto(origin);await b("New SQL editor").click();await write(p,previous);await b("type_cases").click();await b("AI integrations").click();
    await p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Codex CLI/}).click();
    await b("Review query plan").click();await h("Review the generated query").waitFor();await cb(/status · text/).check();
    await after.fill("9223372036854775808");await b("Preview estimate locally").click();await p.getByRole("alert").getByText(/signed 64-bit/).waitFor();
    await after.fill("9007199254740992");await mode("limit");await b("Preview estimate locally").click();await p.getByRole("alert").getByText(/4 KiB/).waitFor();
    await mode("");await b("Preview estimate locally").click();await h("Review query plan access").waitFor();
    await p.getByText("Exact client response · 203 UTF-8 bytes",{exact:true}).click();
    const raw=await p.locator(".mr-layout details pre").textContent();assert.equal(JSON.parse(raw).nodes[1].rows,"4008");
    assert.equal(raw.includes("9007199254740992"),false);assert.equal(raw.includes("type_cases"),false);
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]){
      await p.setViewportSize({width,height});assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1),"Overflow at "+width);
    }
    await p.setViewportSize({width:1440,height:900});assert(await b("Grant access").isDisabled());await consent.check();await optional.check();assert(!(await consent.isChecked()));
    await optional.uncheck();await consent.check();await b("Grant access").click();await h("Query grant active").waitFor();
    await terminal("pendingEstimate");await h("Sending estimate").waitFor();assert(await b("Revoke grant…").isEnabled());assert.equal(await b("Review another estimate").count(),0);
    await terminal("delivered");await h("Estimate delivered").waitFor();await request("denied");assert.equal((await queryCalls("mcp_query_opened")).length,0);
    await b("Review another estimate").click();await after.fill("9007199254740992");await cb(/status · text/).check();await b("Preview estimate locally").click();
    await optional.check();await consent.check();await b("Grant access").click();await h("Query grant active").waitFor();
    await b("Revoke grant…").click();assert.equal(await p.evaluate(()=>document.activeElement.textContent),"Cancel");await p.keyboard.press("Escape");
    await terminal("delivered");await h("Estimate delivered").waitFor();
    for(const test of ["wrong-hash","old-session","refused"]){
      await mode(test);await request(test);
      await p.waitForFunction(test=>window.queryFixture.calls.some(c=>c.cmd===(test==="refused"?"mcp_query_opened":"mcp_query_take") && c.requestId===test),test);
      if(test==="refused")await p.waitForFunction(()=>window.sqlCalls.some(c=>c.command==="editor_attached"));
      assert.equal(await p.locator(".sql-doc-tab").count(),1);
    }
    const sql=await p.evaluate(()=>window.queryFixture.sql);
    await p.evaluate(item=>{window.sqlBindingCases=[item];},statement(sql,["$1","pg_catalog.int8"]));
    await mode("paused");await request("adopt");await p.waitForFunction(()=>!!window.queryFixture.resume);
    const id=await p.evaluate(()=>window.queryFixture.pending.editorId),panel=p.locator("#sql-panel-"+id);
    assert(await panel.getByRole("button",{name:"Run all",exact:true}).isDisabled());
    assert(await panel.getByRole("button",{name:"Parameters",exact:false}).isDisabled());
    await p.evaluate(()=>window.queryFixture.resume());await p.waitForFunction(id=>window.queryFixture.adoptionChecks.includes(id),id);
    assert(await panel.getByRole("button",{name:"Run all",exact:true}).isDisabled());
    await p.evaluate(()=>window.queryFixture.completeAdoption());await p.waitForFunction(()=>window.queryFixture.client.query.status==="opened");
    await p.waitForFunction(sql=>window.sqlCalls.some(c=>c.command==="editor_describe_parameters" && c.args.source===sql),sql);
    await panel.getByRole("button",{name:/^Parameters/}).click();await inspector(p).waitFor();assert.equal(await kind(inspector(p),"$1").inputValue(),"unset");
    assert.equal((await calls(p,"editor_start")).length,0);assert.equal((await calls(p,"editor_estimate")).length,0);
    assert(await p.evaluate(()=>window.queryFixture.visibleAtAck));assert.equal((await queryCalls("mcp_query_opened")).filter(c=>c.requestId==="adopt").length,1);
    await request("adopt");await request("duplicate");assert.equal(await p.locator(".sql-doc-tab").count(),2);
    await p.getByRole("tab",{name:"query-1.sql",exact:true}).click();await editor(p,1).waitFor();
    await p.locator(".sql-document:visible .view-lines").filter({hasText:"operator"}).waitFor();
    await p.getByRole("tab",{name:"AI integrations",exact:true}).click();await h("SQL draft opened").waitFor();
    for(const [status,title] of [["uncertainEditor","Handoff unconfirmed"],["uncertainEstimate","Plan delivery unconfirmed"],["changed","Review required"],["expired","Query grant expired"]]){
      await terminal(status);await h(title).waitFor();assert.equal(await b("Grant access").count(),0);
    }
    await b("Review another estimate").click();await after.fill("0");await b("Preview estimate locally").click();await consent.check();await b("Grant access").click();
    await b("Revoke grant…").click();await b("Revoke query access").click();await h("Query grant revoked").waitFor();
    await b("Review another estimate").click();await after.fill("0");await b("Preview estimate locally").click();await optional.check();await consent.check();await b("Grant access").click();
    await terminal("pendingEditor");await h("Opening SQL draft").waitFor();assert.equal(await b("Review another estimate").count(),0);
    await b("Revoke grant…").click();await b("Revoke query access").click();await h("Handoff unconfirmed").waitFor();
    await request("after revoke");assert.equal(await p.locator(".sql-doc-tab").count(),2);
    assert.equal((await queryCalls("mcp_query_revoke")).length,2);
    const order=await p.evaluate(()=>window.queryFixture.order);
    assert.deepEqual(order.flatMap((c,i)=>c==="mcp_query_revoke"?[order[i+1]]:[]),["mcp_clients_state","mcp_clients_state"]);
    console.log("MCP query renderer passed 7 viewports, projection limits, exact plan, separate consent, fresh visible Monaco tab, empty binding, denied duplicate and unchanged previous editor.");
  }finally{await p.close();}
}
