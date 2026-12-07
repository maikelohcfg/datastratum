import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function host(){
  const previous=window.__TAURI_INTERNALS__.invoke,sessions=new Map(),results=new Map(),jobs=new Map();
  const fixture=window.sqlserverFixture={calls:[],mode:"",error:{kind:"server",number:2627,state:1,severity:14,line:3,transaction:{depth:1,state:-1},connectionRetired:false,mayHaveEffects:true,completedBatches:1}};
  const outcome=(args,tx,sets=[],n=1)=>{
    const receipt={runId:args.runId ?? "retained-"+args.requestId,sets:sets.map(set=>({batchIndex:set.batchIndex,rows:String(set.rows.length),
      pages:Math.max(1,Math.ceil(set.rows.length/50)),limited:set.limited})),completedBatches:n,transaction:{...tx}};
    results.set(args.sessionId,{receipt,sets,sequence:args.sequence});
    return receipt;
  };
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(cmd==="workspaces_list")return {keys:["tds-window"],databaseParents:{},limit:32};
    if(!cmd.startsWith("sqlserver_") && !cmd.startsWith("query_export_") && cmd!=="export_job")return previous(cmd,a);
    fixture.calls.push({cmd,...a});
    if(cmd==="export_job")return jobs.get(a.jobId) ?? null;
    if(cmd==="query_export_release_destination")return;
    if(cmd.startsWith("query_export_")){
      const source=a.request.source;
      assertObject(source.sessionId===source.editorId && sessions.has(source.sessionId));
      const current=results.get(source.sessionId);
      if(a.request.kind==="retained")assertObject(current.receipt.runId===source.runId);
      const reviewSql=a.request.kind==="run"?(source.start===source.end?source.sql:source.sql.slice(source.start,source.end)):null;
      if(cmd==="query_export_options")return {
        formats:[{format:"csv",reason:null}],entireUnavailable:a.request.kind==="retained" && current.sets[source.result].limited?"Retention ended.":null,
        pageUnavailable:null,rows:a.request.kind==="retained"?"1050":null,pageRows:a.request.kind==="retained"?"50":null,
        database:"ds_fixture",role:"reader",reviewSql
      };
      if(cmd==="query_export_pick_destination")return {token:"tds-path",displayPath:"/tmp/tds-fixture.csv"};
      if(cmd==="query_export_start"){
        assertObject(a.destinationToken==="tds-path");
        if(a.request.kind==="run")outcome({...source,runId:a.jobId},sessions.get(source.sessionId),[
          {batchIndex:0,columns:[{name:"exported",nativeType:"int"}],rows:[[{kind:"int64",value:"2"}]],limited:false},
          {batchIndex:0,columns:[{name:"later",nativeType:"int"}],rows:[[{kind:"int64",value:"3"}]],limited:false}
        ]);
        const job={id:a.jobId,phase:"published",format:a.format,sourceTabId:source.editorId,connectionId:source.sessionId,connectionRevision:0,
          database:"ds_fixture",schema:"",table:"Query result",role:"reader",sessionId:source.sessionId,scope:a.scope,
          destination:"/tmp/tds-fixture.csv",rows:a.request.kind==="run"?"1":"50",bytes:"1280",startedAtMs:Date.now(),elapsedMs:5,message:null};
        jobs.set(job.id,job);
        return job;
      }
    }
    if(cmd==="sqlserver_launcher")return true;
    if(cmd==="sqlserver_open"){
      const n=fixture.calls.filter(c=>c.cmd===cmd).length,id="tds-"+n;
      sessions.set(id,{depth:0,state:0});return {sessionId:id,identity:{spid:49+n,database:"ds_fixture",login:"ds_login",databaseUser:"reader",version:"16",edition:"Developer Edition"}};
    }
    if(cmd==="sqlserver_format"){if(fixture.mode==="format-refusal")throw "T-SQL tokens changed.";return a.sql==="SELECT 2;"?"SELECT\n2;":"select\n  1;";}
    if(!sessions.has(a.sessionId))throw Error("Wrong session");
    const tx=sessions.get(a.sessionId);
    if(cmd==="sqlserver_objects"){
      if(a.exact){assertObject(a.afterId===0 && a.search==="later_table" && a.schema==="finance");return {items:[{id:90001,schema:a.schema,name:a.search,kind:"table"}],after:null};}
      if(a.search==="later")return {items:[{id:90001,schema:"finance",name:"later_table",kind:"table"}],after:null};
      if(a.search==="audit"){
        const start=a.afterId || 100;
        return {items:Array.from({length:50},(_,i)=>({id:start+i+1,schema:"logs",name:"audit_"+(start+i+1),kind:"view"})),after:start===100 ? 150 : null};
      }
      if(a.search || a.schema)return {items:[],after:null};
      return a.afterId===0?{items:[{id:17,schema:"sales",name:"orders",kind:"table"}],after:17}:{items:[{id:19,schema:"sales",name:"order_view",kind:"view"}],after:null};
    }
    if(cmd==="sqlserver_columns"){assertObject(a.objectId===17 || a.objectId===90001);return [{ordinal:1,name:"amount",typeSchema:"sys",nativeType:"decimal",maxLength:9,precision:18,scale:4,nullable:true}];}
    if(cmd==="sqlserver_close"){if(tx.depth && !a.discard)throw "Rollback required.";sessions.delete(a.sessionId);return;}
    if(cmd==="sqlserver_page"){
      const current=results.get(a.sessionId);
      assertObject(current?.receipt.runId===a.runId);
      const {rows,columns}=current.sets[a.result],size=a.size??50,first=a.index*size;
      return {columns,firstRow:String(first+1),pageCount:Math.max(1,Math.ceil(rows.length/size)),
        page:{rows:rows.slice(first,first+size),encodedBytes:0}};
    }
    if(cmd==="sqlserver_execution"){
      const current=results.get(a.sessionId);
      return current?.sequence===a.sequence?current.receipt:null;
    }
    if(cmd==="sqlserver_execute"){
      if(a.sql==="BEGIN TRANSACTION;"){Object.assign(tx,{depth:1,state:1});return outcome(a,tx);}
      if(a.sql==="ROLLBACK TRANSACTION;"){Object.assign(tx,{depth:0,state:0});return outcome(a,tx);}
      if(fixture.mode==="fail"){Object.assign(tx,fixture.error.transaction);throw fixture.error;}
      if(fixture.mode==="slow")return new Promise((_,reject)=>{fixture.cancel={id:a.requestId,sid:a.sessionId,reply:()=>reject({...fixture.error,kind:"cancelled",number:null,state:null,severity:null,line:null,transaction:tx,completedBatches:0})};});
      if(fixture.mode==="unknown")throw {...fixture.error,kind:"outcome_unknown",connectionRetired:true,transaction:null};
      if(fixture.mode==="capped")return outcome(a,tx,[{batchIndex:0,columns:[{name:"value",nativeType:"int"}],rows:[[{kind:"int64",value:"99"}]],limited:true}],1);
      return outcome(a,tx,[{batchIndex:0,columns:[{name:"amount",nativeType:"decimal"}],rows:Array.from({length:1050},(_,i)=>[
        {kind:"decimal",value:i===0?"-9007199254740993.0100":String(i+1)+".0000"}]),limited:false},
        {batchIndex:1,columns:[{name:"payload",nativeType:"varbinary"}],rows:[[{kind:"bytes",value:[0,255]}]],limited:true}],2);
    }
    if(cmd==="sqlserver_cancel"){assertObject(fixture.cancel.id===a.requestId && fixture.cancel.sid===a.sessionId);fixture.cancel.reply();return;}
    throw Error("Unexpected command "+cmd);
  };
  function assertObject(condition){if(!condition)throw Error("Wrong request binding");}
}
export async function verifySqlserver(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1280,height:780}});watch(p);
  const b=n=>p.getByRole("button",{name:n,exact:true}),doc=()=>p.getByRole("tabpanel").filter({visible:true});
  const mode=m=>p.evaluate(m=>window.sqlserverFixture.mode=m,m);
  const calls=kind=>p.evaluate(cmd=>window.sqlserverFixture.calls.filter(x=>x.cmd===cmd),kind);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,host].map(fn=>"("+fn.toString()+")();").join("")});await p.goto(origin);
    await b("Open SQL Server session").click();await b("Browse objects").click();await b("More objects").click();await b("sales.orders").click();
    await p.getByText("sys.decimal · NULL").waitFor();await b("sales.order_view").waitFor();
    const search=p.getByRole("searchbox",{name:"Search tables and views"}), beforeSearch=(await calls("sqlserver_columns")).length;
    await search.fill("later");await search.press("Enter");await b("finance.later_table").waitFor();
    assert.equal((await calls("sqlserver_columns")).length,beforeSearch);
    const discovery=(await calls("sqlserver_objects")).at(-1);
    assert.deepEqual([discovery.afterId,discovery.search,discovery.sessionId],[0,"later","tds-1"]);
    await b("finance.later_table").click();await p.getByText("sys.decimal · NULL").waitFor();
    await search.fill("audit");await search.press("Enter");await b("More objects").click();await b("More objects").waitFor({state:"detached"});
    assert((await p.getByRole("list",{name:"Tables and views"}).getByRole("button").count())<80);
    await p.locator(".tds-object-list [data-object-row]").first().press("End");
    await p.waitForFunction(()=>document.activeElement?.textContent==="logs.audit_200");
    await search.fill("missing");await search.press("Enter");await p.getByText("No matching tables or views.").waitFor();
    const area=doc().locator("textarea.inputarea").first(),source="select '🧊';\nGO\nSELECT 2;";
    await area.focus();await p.keyboard.insertText("SELECT t. FROM finance.later_table AS t");await p.keyboard.press("Home");
    for(let i=0;i<9;i++)await p.keyboard.press("ArrowRight");
    await p.keyboard.press("Control+Space");
    await p.locator(".suggest-widget.visible .monaco-list-row").filter({hasText:"amount"}).first().waitFor();
    const lookup=(await calls("sqlserver_objects")).find(call=>call.exact);
    assert.deepEqual([lookup.afterId,lookup.search,lookup.schema,lookup.sessionId],[0,"later_table","finance","tds-1"]);
    await p.keyboard.press("Escape");await p.keyboard.press("ControlOrMeta+a");
    await area.focus();await p.keyboard.insertText(source);await b("Run batch").click();
    const dispatch=(await calls("sqlserver_execute")).at(-1);assert.equal(dispatch.scope,"batch");assert.equal(dispatch.start,source.length);assert.equal(dispatch.sql,source);
    await b("Run all").click();await doc().getByRole("gridcell",{name:"-9007199254740993.0100"}).waitFor();
    const storedRun=(await calls("sqlserver_execute")).at(-1),runCount=(await calls("sqlserver_execute")).length;
    await doc().getByLabel("Rows per page").selectOption("1000");
    await doc().getByText("Page 1 of 2",{exact:true}).waitFor();
    await b("Next result page").click();await doc().getByRole("gridcell",{name:"1001.0000",exact:true}).waitFor();
    const page=(await calls("sqlserver_page")).at(-1);
    assert.deepEqual([page.sessionId,page.runId,page.result,page.index,page.size],["tds-1","retained-"+storedRun.requestId,0,1,1000]);
    assert.equal((await calls("sqlserver_execute")).length,runCount);
    await b("Export…").click();
    let exportDialog=p.getByRole("dialog",{name:"Export query result"});
    assert(await exportDialog.getByRole("radio",{name:/Entire result/}).isChecked());
    await exportDialog.getByRole("radio",{name:/Current page/}).check();
    await exportDialog.getByRole("button",{name:"Choose destination…"}).click();
    await exportDialog.getByRole("button",{name:"Start export"}).click();
    await doc().getByRole("status").filter({hasText:"Exported 50 rows."}).waitFor();
    const exportPage=(await calls("query_export_start")).at(-1);
    assert.equal(exportPage.scope,"page");
    assert.deepEqual(exportPage.request.source.page,{index:1,size:1000});
    assert.equal(exportPage.request.source.runId,page.runId);
    assert.equal((await calls("sqlserver_execute")).length,runCount);
    await doc().getByLabel("Result set").selectOption("1");await doc().getByText("Query completed. Showing the first row.",{exact:true}).waitFor();
    assert.equal(await doc().locator(".sql-warning:visible").count(),0);
    assert.equal(await b("Run and export all rows…").count(),0);
    await b("Inspect value").click();
    await p.getByRole("dialog",{name:"Inspect value"}).getByText("00 FF",{exact:true}).waitFor();await p.keyboard.press("Escape");
    await b("Export…").click();
    exportDialog=p.getByRole("dialog",{name:"Export query result"});
    await exportDialog.getByText("Retention ended.",{exact:true}).waitFor();
    assert(await exportDialog.getByRole("radio",{name:/Entire result/}).isDisabled());
    assert(await exportDialog.getByRole("radio",{name:/Current page/}).isEnabled());
    await exportDialog.getByRole("button",{name:"Back"}).click();
    await area.focus();await p.keyboard.press("End");await p.keyboard.press("Shift+Home");
    await b("Format selection").click();await doc().getByText("Formatted selection.",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_format")).at(-1).sql,"SELECT 2;");
    await b("Undo formatting").click();await b("Run selection").click();
    const selected=(await calls("sqlserver_execute")).at(-1);assert.equal(selected.scope,"selection");assert.equal(source.slice(selected.start,selected.end),"SELECT 2;");
    assert.ok(selected.sequence > dispatch.sequence && dispatch.sequence >= 1);
    await area.focus();await p.keyboard.press("End");await p.keyboard.press("Shift+Home");
    await b("Run batch and export first result set…").click();
    const runDialog=p.getByRole("dialog",{name:"Run and export"});
    await runDialog.getByText("SELECT 2;",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_execute")).length,runCount+1);
    await runDialog.getByRole("button",{name:"Choose destination…"}).click();
    await runDialog.getByRole("button",{name:"Run batch and export first result set",exact:true}).click();
    await doc().getByRole("gridcell",{name:"2",exact:true}).waitFor();
    await doc().getByLabel("Result set").selectOption("1");
    await doc().getByRole("gridcell",{name:"3",exact:true}).waitFor();
    const exportRun=(await calls("query_export_start")).at(-1);
    assert.equal(exportRun.request.kind,"run");
    assert.equal(exportRun.request.source.previousRunId,"retained-"+selected.requestId);
    assert.equal(exportRun.request.source.sql.slice(exportRun.request.source.start,exportRun.request.source.end),"SELECT 2;");
    assert.equal((await calls("sqlserver_execute")).length,runCount+1);
    await mode("capped");await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("SELECT 99;");
    await b("Run all").click();await doc().getByText("Query completed. Showing the first row.",{exact:true}).waitFor();
    await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("SELECT 42;");
    await b("Run and export all rows…").click();await runDialog.getByText("SELECT 99;",{exact:true}).waitFor();
    await runDialog.getByRole("button",{name:"Back"}).click();await mode("");
    await b("Transaction · Idle").click();await b("Begin transaction").click();await b("Transaction · Active").waitFor();await b("New SQL editor").click();
    await b("Transaction · Idle").waitFor();await p.getByRole("tab",{name:"Query 1",exact:true}).click();await b("Transaction · Active").waitFor();
    await mode("fail");await b("Run all").click();await doc().getByText(/Number 2627 · State 1 · Severity 14 · Line 3/).waitFor();
    await b("Transaction · Rollback required").click();assert(await b("Commit transaction").isDisabled());await b("Rollback transaction").click();await b("Transaction · Idle").waitFor();
    await mode("slow");await b("Run all").click();await b("Cancel").click();await doc().getByText(/Execution cancelled/).waitFor();
    assert.equal((await calls("sqlserver_execute")).at(-1).requestId,(await calls("sqlserver_cancel")).at(-1).requestId);
    await mode("unknown");await b("Run all").click();await b("Open fresh query").waitFor();assert(await b("Run all").isDisabled());
    await p.getByRole("tab",{name:"Query 2",exact:true}).click();await area.focus();await p.keyboard.insertText("select 1;");
    await mode("format-refusal");await b("Format document").click();await doc().getByText("T-SQL tokens changed.",{exact:true}).waitFor();
    await mode("");await b("Format document").click();await b("Undo formatting").click();await b("Run all").click();assert.equal((await calls("sqlserver_execute")).at(-1).sql,"select 1;");
    await b("Close Query 2").click();await b("Keep editor").click();await b("Close Query 2").click();await b("Close editor").click();
    assert.equal((await calls("sqlserver_close")).at(-1).sessionId,"tds-2");
    await p.setViewportSize({width:390,height:740});assert(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
    console.log("SQL Server renderer passed exact catalog paging/types, Unicode GO dispatch offsets, ordered result sets, paging beyond 1000 rows, retained and explicit-run exports, selection formatting, isolation across tabs, error fields, scoped cancellation, uncertain outcomes and guarded formatting with undo.");
  }finally{await p.close();}
}
