import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function host(){
  const previous=window.__TAURI_INTERNALS__.invoke,sessions=new Map();
  const fixture=window.sqlserverFixture={calls:[],mode:"",error:{kind:"server",number:2627,state:1,severity:14,line:3,transaction:{depth:1,state:-1},connectionRetired:false,mayHaveEffects:true,completedBatches:1}};
  const outcome=(tx,sets=[],n=1)=>({sets,completedBatches:n,transaction:{...tx}});
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(!cmd.startsWith("sqlserver_"))return previous(cmd,a);
    fixture.calls.push({cmd,...a});
    if(cmd==="sqlserver_launcher")return true;
    if(cmd==="sqlserver_open"){
      const n=fixture.calls.filter(c=>c.cmd===cmd).length,id="tds-"+n;
      sessions.set(id,{depth:0,state:0});return {sessionId:id,identity:{spid:49+n,database:"ds_fixture",login:"ds_login",databaseUser:"reader",version:"16",edition:"Developer Edition"}};
    }
    if(cmd==="sqlserver_format"){if(fixture.mode==="format-refusal")throw "T-SQL tokens changed.";return "select\n  1;";}
    if(!sessions.has(a.sessionId))throw Error("Wrong session");
    const tx=sessions.get(a.sessionId);
    if(cmd==="sqlserver_objects"){
      if(a.exact){assertObject(a.afterId===0 && a.search==="later_table" && a.schema==="finance");return {items:[{id:90001,schema:a.schema,name:a.search,kind:"table"}],after:null};}
      if(a.search || a.schema)return {items:[],after:null};
      return a.afterId===0?{items:[{id:17,schema:"sales",name:"orders",kind:"table"}],after:17}:{items:[{id:19,schema:"sales",name:"order_view",kind:"view"}],after:null};
    }
    if(cmd==="sqlserver_columns"){assertObject(a.objectId===17 || a.objectId===90001);return [{ordinal:1,name:"amount",typeSchema:"sys",nativeType:"decimal",maxLength:9,precision:18,scale:4,nullable:true}];}
    if(cmd==="sqlserver_close"){if(tx.depth && !a.discard)throw "Rollback required.";sessions.delete(a.sessionId);return;}
    if(cmd==="sqlserver_execute"){
      if(a.sql==="BEGIN TRANSACTION;"){Object.assign(tx,{depth:1,state:1});return outcome(tx);}
      if(a.sql==="ROLLBACK TRANSACTION;"){Object.assign(tx,{depth:0,state:0});return outcome(tx);}
      if(fixture.mode==="fail"){Object.assign(tx,fixture.error.transaction);throw fixture.error;}
      if(fixture.mode==="slow")return new Promise((_,reject)=>{fixture.cancel={id:a.requestId,sid:a.sessionId,reply:()=>reject({...fixture.error,kind:"cancelled",number:null,state:null,severity:null,line:null,transaction:tx,completedBatches:0})};});
      if(fixture.mode==="unknown")throw {...fixture.error,kind:"outcome_unknown",connectionRetired:true,transaction:null};
      return outcome(tx,[{batchIndex:0,columns:[{name:"amount",nativeType:"decimal"}],rows:[[{kind:"decimal",value:"-9007199254740993.0100"}]],truncated:false},
        {batchIndex:1,columns:[{name:"payload",nativeType:"varbinary"}],rows:[[{kind:"bytes",value:[0,255]}]],truncated:true}],2);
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
    await doc().getByLabel("Result set").selectOption("1");await doc().getByText(/Result truncated/).waitFor();await b("Inspect value").click();
    await p.getByRole("dialog",{name:"Inspect value"}).getByText("00 FF",{exact:true}).waitFor();await p.keyboard.press("Escape");
    await area.focus();await p.keyboard.press("End");await p.keyboard.press("Shift+Home");await b("Run selection").click();
    const selected=(await calls("sqlserver_execute")).at(-1);assert.equal(selected.scope,"selection");assert.equal(source.slice(selected.start,selected.end),"SELECT 2;");
    assert.ok(selected.sequence > dispatch.sequence && dispatch.sequence >= 1);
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
    console.log("SQL Server renderer passed exact catalog paging/types, Unicode GO dispatch offsets, ordered result sets, isolation across tabs, error fields, scoped cancellation, uncertain outcomes and guarded formatting with undo.");
  }finally{await p.close();}
}
