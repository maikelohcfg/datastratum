import { checkSqlRoom } from "./sql-room.mjs";
import { assertColumnLookup } from "./compact-grid-browser.mjs";
import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
import {closeReviewHost} from "../scripts/table-data-browser.mjs";

export function savedProfileHost(){
  const previous=window.__TAURI_INTERNALS__.invoke;
  const main="sqlserver-parent",child="sqlserver-child";
  const calls=window.savedSqlServerCalls=[];
  const fields={name:"",environment:"development",host:"",port:1433,database:"",username:"",storage:"session",ssh:null,sqlserver:{ca:null}};
  let draft={draftId:"sqlserver-draft",profileId:null,revision:0,fields,credentialAttached:false,vaultAvailable:true,
    credentialSessionOverride:false,credentialPending:false,credentialOutcomeUnconfirmed:false,pinnedFingerprint:null};
  let parent=null,secondary=null;
  const target=(database,sessionId)=>({connectionId:"sqlserver-profile",connectionRevision:1,environmentLaunched:false,sessionId,connectionName:"Reporting",
    environment:"Development",database,schema:"",host:"localhost",port:1433,engine:"SQL Server 16 · verified TLS",transaction:"Idle",keyUsername:null,mysqlUsername:null,mysqlIdentity:null});
  const context=target=>target ? {state:"connected",target} : {state:"disconnected"};
  window.__TAURI_INTERNALS__.invoke=async(command,args={},options={})=>{
    const scoped=options.headers instanceof Headers ? options.headers.get("datastratum-workspace") : options.headers?.["datastratum-workspace"];
    calls.push({command,args,workspace:scoped});
    if(command==="sqlserver_launcher") return false;
    if(command==="workspaces_list") return {keys:secondary?[main,child]:[main],databaseParents:secondary?{[child]:main}:{},limit:32};
    if(command==="workbench_window_start") return null;
    if(command==="workbench_context") return context(scoped===child?secondary:parent);
    if(command==="profiles_list") return draft.profileId?[{id:draft.profileId,revision:draft.revision,fields:draft.fields,credentialAttached:true}]:[];
    if(command==="profile_open") {
      if(!args.profileId && args.engine!=="sqlserver") throw "Wrong profile engine";
      return structuredClone(draft);
    }
    if(command==="profile_credential") {
      draft={...draft,fields:args.fields,credentialPending:true,credentialAttached:true};
      return structuredClone(draft);
    }
    if(command==="profile_test") return {status:"ok",message:"SQL Server 16 connected over verified TLS. The test session closed.",sqlstate:null,presentedFingerprint:null,pinnedFingerprint:null};
    if(command==="profile_save") {
      draft={...draft,profileId:"sqlserver-profile",revision:1,fields:args.fields,credentialPending:false};
      return structuredClone(draft);
    }
    if(command==="profile_connect") { parent=target(args.fields.database||"master","base-catalog"); return context(parent); }
    if(command==="profile_connect_saved") {
      if(scoped!==main || args.profileId!=="sqlserver-profile")throw "Reconnect the lost server in its own workspace";
      parent=target("master","base-catalog");return context(parent);
    }
    if(command==="profile_discard") return;
    if(command==="connection_databases") return {names:["master","finance"],next:null,limited:false,message:null};
    if(command==="workspace_open_database") {
      if(scoped!==main || args.sessionId!==parent.sessionId || args.database!=="finance")throw "Unexpected database target";
      secondary=target(args.database,"finance-catalog");
      return {workspaceKey:child,context:context(secondary)};
    }
    if(command==="sqlserver_objects") {
      if(window.loseParent && scoped===main && args.sessionId===parent?.sessionId) {
        parent=null;
        throw "The connection closed while listing tables.";
      }
      if(scoped===main && args.workspaceKey===main && args.sessionId===parent?.sessionId)return {items:[],after:null};
      if(args.sessionId!==secondary?.sessionId || args.workspaceKey!==child || scoped!==child)throw "Unexpected catalog target";
      if(window.failObjectList) {
        window.failObjectList=false;
        throw "SQL Server could not allocate enough memory for the request (number 701).";
      }
      return {items:[{id:31,schema:"sales",name:"orders",kind:"table"}],after:null};
    }
    if(command==="sqlserver_open") {
      const selected=args.workspaceKey===child?secondary:parent;
      if(!selected || args.catalogSession!==selected.sessionId)throw "Unexpected editor target";
      return {sessionId:`editor-${selected.database}`,identity:{spid:62,database:selected.database,login:"reader",databaseUser:"reader",version:"16",edition:"Developer Edition"}};
    }
    return previous(command,args,options);
  };
}

export async function verifySavedSqlserver(browser,origin,watch){
  const page=await browser.newPage({viewport:{width:1280,height:780}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try{
    await page.addInitScript({content:[installSqlFixture,mcpEventFixture,savedProfileHost].map(fn=>`(${fn.toString()})();`).join("")});
    await page.goto(origin);
    await button("New connection").click();
    await button("SQL Server").click();
    await page.getByLabel("Profile name").fill("Reporting");
    await page.getByLabel("Database host").fill("localhost");
    await page.getByLabel("SQL login",{exact:true}).fill("reader");
    await button("Enter password…").click();
    await button("Test connection").click();
    await page.getByText("SQL Server 16 connected over verified TLS. The test session closed.",{exact:true}).waitFor();
    await button("Save profile").click();
    await page.getByText(/Choose Connect to open SQL Server\./).waitFor();
    await button("Connect").click();
    await page.getByRole("region",{name:"Connected Home"}).getByRole("heading",{name:"Connected to master",exact:true}).waitFor();
    await button("finance").waitFor();
    assert.equal(await page.getByRole("button",{name:/^Reporting SQL Server/}).getAttribute("aria-expanded"),"true");
    assert.equal(await button("master").getAttribute("aria-expanded"),"true");
    await button("master").click();
    await button("finance").click();
    const home = page.getByRole("region",{name:"Connected Home"});
    await home.getByRole("heading",{name:"Connected to finance",exact:true}).waitFor();
    await button("Open data for sales.orders").waitFor();
    await button("sales.orders").waitFor();
    // A metadata error can leave this session usable. Check just that database
    // without reconnecting, replaying the search or switching the target.
    const before=await page.evaluate(()=>{window.failObjectList=true;return window.savedSqlServerCalls.length;});
    await page.getByRole("searchbox",{name:"Search tables and views"}).fill("ord");
    const note=page.getByRole("listitem").getByRole("status").filter({hasText:/could not allocate enough memory/});
    await note.waitFor();
    assert.equal(await note.getByRole("button").count(),0,"The Retry action stays outside the live message");
    await page.waitForFunction(n=>window.savedSqlServerCalls.slice(n).some(call=>call.command==="workbench_context"),before,{timeout:5000});
    const checks=await page.evaluate(n=>window.savedSqlServerCalls.slice(n).filter(call=>call.command==="workbench_context")
      .map(call=>[call.workspace,call.args.retry]),before);
    assert.deepEqual(checks,[["sqlserver-child",false]]);
    await button("Retry").press("Enter");
    await button("sales.orders").waitFor();
    assert(await page.getByRole("searchbox",{name:"Search tables and views"}).evaluate(e=>e===document.activeElement),
      "Retry returns to the current search when the button disappears");
    await button("New SQL for selected database").click();
    await page.getByRole("tab",{name:/Query 1/}).waitFor();
    await page.getByRole("group",{name:"Run on Reporting / finance · Development",exact:true}).waitFor();
    const opens=await page.evaluate(()=>window.savedSqlServerCalls.filter(call=>call.command==="sqlserver_open"));
    assert(opens.some(call=>call.args.workspaceKey==="sqlserver-child" && call.args.catalogSession==="finance-catalog"));
    await page.evaluate(()=>{window.loseParent=true;});
    await button("master").press("Enter");
    await button("master").locator("../..").getByRole("searchbox").fill("verify");
    const saved=button("Connect to Reporting");
    await saved.waitFor();
    assert(await saved.evaluate(e=>e===document.activeElement),"Return to the saved profile after losing the focused server");
    const kept = page.getByRole("list",{name:"Database sessions"});
    await kept.getByRole("button",{name:/^finance Reporting/}).press("Enter");
    await kept.getByRole("button",{name:"sales.orders",exact:true}).waitFor();
    await button("Disconnect database Reporting / finance").click();
    const close = page.getByRole("dialog",{name:"Disconnect Reporting / finance?"});
    await close.getByRole("button",{name:"Keep editing"}).click();
    await kept.getByRole("button",{name:"sales.orders",exact:true}).waitFor();
    assert.deepEqual(await page.evaluate(()=>window.savedSqlServerCalls
      .filter(call=>["profile_connect","workspace_open_database","workspace_close"].includes(call.command))
      .map(call=>call.command)),["profile_connect","workspace_open_database"],"Browsing an existing session never implicitly reopens the server");
    // Choosing the kept database in a transfer never signs the lost server in again.
    const signIns=()=>page.evaluate(()=>window.savedSqlServerCalls.filter(call=>
      ["profile_connect_saved","profile_credential"].includes(call.command)).length);
    const signedIn=await signIns();
    await button("Transfer data…").click();
    const copy=page.getByRole("region",{name:"Transfer data",exact:true});
    const sourceConnection=copy.getByLabel("Source connection",{exact:true});
    const reporting=sourceConnection.locator("option",{hasText:"Reporting"});
    await reporting.waitFor({state:"attached"});
    await sourceConnection.selectOption({label:await reporting.innerText()});
    await copy.getByLabel("Source database",{exact:true}).locator("option[value=finance]").waitFor({state:"attached"});
    assert.equal(await signIns(),signedIn,"Picking a kept session resolves no credential");
    await page.evaluate(()=>{window.loseParent=false;});
    await saved.click();
    await kept.waitFor({state:"detached"});
    // The server reconnects in place and keeps its database expanded.
    assert.equal(await page.getByRole("button",{name:/^Reporting SQL Server/}).getAttribute("aria-expanded"),"true");
    await button("finance").click();
    await button("sales.orders").waitFor();
    assert.equal(await page.evaluate(()=>window.savedSqlServerCalls.filter(call=>call.command==="workspace_open_database").length),1,
      "Restoring the same root reuses the open database");
    assert.equal(await page.evaluate(()=>window.savedSqlServerCalls.filter(call=>call.command==="profile_credential").length),1);
  }finally{await page.close();}
}

export function host(){
  const previous=window.__TAURI_INTERNALS__.invoke,sessions=new Map(),results=new Map(),jobs=new Map();
  let gridVersion=0, gridReview=null, pendingCount=null, gridShown=null;
  const fixture=window.sqlserverFixture={calls:[],mode:"",error:{kind:"server",number:2627,state:1,severity:14,line:3,transaction:{depth:1,state:-1},connectionRetired:false,mayHaveEffects:true,completedBatches:1}};
  const outcome=(args,tx,sets=[],n=1)=>{
    const receipt={runId:args.runId ?? "retained-"+args.requestId,sets:sets.map(set=>({batchIndex:set.batchIndex,rows:String(set.rows.length),
      pages:Math.max(1,Math.ceil(set.rows.length/50)),limited:set.limited})),completedBatches:n,transaction:{...tx}};
    results.set(args.sessionId,{receipt,sets,sequence:args.sequence});
    return receipt;
  };
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(cmd==="workspaces_list")return {keys:["tds-window"],databaseParents:{},limit:32};
    if(cmd.startsWith("data_movement_")) {
      fixture.calls.push({cmd,...a});
      if(cmd==="data_movement_history" || cmd==="data_movement_setups_list")return [];
      if(cmd==="data_movement_endpoints")return [
        {id:{workspaceId:"tds-window",sessionId:"tds-1"},engine:"sqlserver",name:"SQL Server source",database:"ds_fixture",environment:"development",writeBlocker:null},
        {id:{workspaceId:"destination-window",sessionId:"destination-session"},engine:"postgres",name:"Destination",database:"target",environment:"development",writeBlocker:null},
      ];
      if(cmd==="data_movement_objects")return {objects:[{schema:"sales",name:"orders"}],nextAfter:null};
    }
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
    if(cmd.startsWith("sqlserver_grid_")){
      const sample=(rowStart=0)=>({version:++gridVersion,hasNext:rowStart<200,hasPrevious:rowStart>0,limited:false,rowStart,fromEnd:false,estimate:"200",seekLimit:4294967295,
        rows:(rowStart===3?[3]:Array.from({length:rowStart===200?4:3},(_,i)=>rowStart+i)).map(n=>({rowId:`grid-row-${gridVersion}-${n}`,hasEditIdentity:true,values:[
          {kind:"int64",value:String(9007199254740993n+BigInt(n))},{kind:"decimal",value:`${n+1}.0100`},{kind:"bytes",value:[0,0,0,0,0,0,0,n]},
          {kind:"temporal",value:"2024-11-03T01:30:00.1234567-04:00"},
        ]}))});
      if(cmd==="sqlserver_grid_open"){
        assertObject(a.sessionId==="tds-1" && a.objectId===17);
        const column=(number,name,nativeType,generated=false,identity=false)=>({number,name,nativeType,generated,identity,
          comparable:true,nullable:false,hasDefault:false,insertable:!generated&&!identity,updatable:!generated&&!identity});
        return {table:{tabId:"tds-grid",connectionId:a.sessionId,connectionRevision:0,schema:"sales",name:"orders",kind:"table",role:"reader",
          columns:[column(1,"id","bigint",false,true),column(2,"amount","decimal(38,4)"),column(3,"rv","rowversion",true),column(4,"recorded_at","datetimeoffset(7)")],
          keyColumns:[1],foreignKeys:[],canInsert:true,canUpdate:true,canDelete:true,readOnlyReason:null},
          identity:{spid:82,database:"ds_fixture",login:"ds_login",databaseUser:"reader",version:"16",edition:"Developer Edition"},
          valueTypes:["bigint","decimal","timestamp","datetimeoffset"],page:gridShown=sample()};
      }
      assertObject(a.sessionId==="tds-grid");
      if(cmd==="sqlserver_grid_page"){
        assertObject(a.version===gridVersion);
        if(a.direction==="seek" && a.offset>200)throw "No rows remain at that position. Select First to return to the beginning.";
        if(fixture.mode==="slow-page"){
          const shown=gridShown;
          return new Promise(resolve=>{pendingCount={resolve:()=>resolve(shown),requestId:a.requestId};});
        }
        // Last reads backwards from the end and has no position until a count places it.
        if(a.direction==="last")return gridShown={...sample(200),rowStart:0,fromEnd:true};
        // A page reached by key has no known position.
        if(a.direction==="key")return gridShown={...sample(a.key?.[0]?.value==="9007199254740996"?3:0),rowStart:null};
        return gridShown=sample(a.direction==="seek"?a.offset:a.direction==="next"?3:0);
      }
      if(cmd==="sqlserver_grid_count"){
        assertObject(a.version===gridVersion && a.requestId);
        return fixture.mode==="slow-count"
          ? new Promise(resolve=>{pendingCount={resolve,requestId:a.requestId};})
          : "204";
      }
      if(cmd==="sqlserver_grid_cancel_count"){
        assertObject(pendingCount?.requestId===a.requestId);
        pendingCount.resolve(null);
        pendingCount=null;
        return;
      }
      if(cmd==="sqlserver_grid_review"){
        assertObject(a.version===gridVersion);
        gridReview={id:"tds-grid-review",tabId:a.sessionId,version:a.version,statements:a.changes.map(change=>({
          changeId:change.rowId ?? change.changeId,sql:`${change.kind.toUpperCase()} [sales].[orders]`,parameters:(change.fields??[]).map(field=>({label:"amount",nativeType:"decimal(38,4)",value:field.value})),
        }))};
        return gridReview;
      }
      if(cmd==="sqlserver_grid_apply"){
        assertObject(a.reviewId===gridReview?.id);
        if(fixture.gridConflict){
          fixture.gridConflict=false;
          return {reviewId:a.reviewId,state:"conflict",affectedRows:0,error:null,connectionRetired:false,canVerify:false,journalError:false};
        }
        return {reviewId:a.reviewId,state:"committed",affectedRows:gridReview.statements.length,error:null,connectionRetired:false,canVerify:false,journalError:false};
      }
      if(cmd==="sqlserver_grid_close"){
        if(fixture.holdGridClose)await new Promise(resolve=>{fixture.finishGridClose=resolve;});
        return;
      }
    }
    if(!sessions.has(a.sessionId))throw Error("Wrong session");
    const tx=sessions.get(a.sessionId);
    if(cmd==="sqlserver_objects"){
      if(a.exact){
        assertObject(a.afterId===0 && a.search==="later_table" && a.schema==="finance");
        if(fixture.holdCompletion){
          fixture.holdCompletion=false;
          await new Promise(resolve=>{fixture.finishCompletion=resolve;});
        }
        return {items:[{id:90001,schema:a.schema,name:a.search,kind:"table"}],after:null};
      }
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
      if(fixture.mode==="busy")throw {kind:"busy",number:null,state:null,severity:null,line:null,transaction:null,connectionRetired:false,mayHaveEffects:false,completedBatches:0};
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
    await p.addInitScript(closeReviewHost);
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,host].map(fn=>"("+fn.toString()+")();").join("")});await p.goto(origin);
    await b("Open SQL Server session").click();
    const area=doc().locator("textarea.inputarea").first(),source="select '🧊';\nGO\nSELECT 2;";
    const unsent="SELECT 901;";
    await p.waitForFunction(()=>document.activeElement?.matches("textarea.inputarea"));
    await p.keyboard.insertText(unsent);
    await checkSqlRoom(p, true);
    await b("Browse objects").click();await b("More objects").click();await b("sales.order_view").waitFor();
    await b("sales.orders").click();
    assert.equal((await calls("sqlserver_columns")).length,0);
    await doc().getByRole("gridcell",{name:"id · 9007199254740993",exact:true}).waitFor();
    await p.setViewportSize({width:760,height:500});
    await assertVisibleRows(doc().locator(".mt-grid-clip"),{minimum:2});
    await p.getByRole("button",{name:"sales.orders",exact:true}).waitFor({state:"hidden"});
    await assertColumnLookup(p, "amount");
    await b("Toggle side panel").click();
    await b("sales.orders").waitFor();
    await b("Toggle side panel").click();
    await p.setViewportSize({width:1280,height:780});
    assert.equal(await b("sales.orders").getAttribute("aria-current"),"true");
    await b("Toggle side panel").click();
    await b("Reveal in Explorer").click();
    await p.waitForFunction(()=>document.activeElement?.textContent==="sales.orders");
    await b("sales.orders").click({button:"right"});
    await p.getByRole("menuitem",{name:"Show in diagram",exact:true}).waitFor();
    await p.keyboard.press("Escape");
    assert.equal((await calls("sqlserver_open")).length,1);
    await b("Next row page").click();await doc().getByRole("gridcell",{name:"id · 9007199254740996",exact:true}).waitFor();
    await b("Previous row page").click();await doc().getByRole("gridcell",{name:"id · 9007199254740993",exact:true}).waitFor();
    assert.equal((await calls("sqlserver_grid_count")).length,0);
    // A keyed table reads Last backwards without a count.
    assert.equal(await b("Last row page").isEnabled(),true);
    await p.getByText("about 200 rows",{exact:true}).waitFor();
    const pageNumber=p.getByRole("textbox",{name:"Page number",exact:true});
    await pageNumber.fill("6");
    await pageNumber.press("Enter");
    await p.getByRole("alert").filter({hasText:"No rows remain at that position"}).waitFor();
    await doc().getByRole("gridcell",{name:"id · 9007199254740993",exact:true}).waitFor();
    await p.evaluate(()=>{window.sqlserverFixture.mode="slow-count";});
    await b("Count matching rows").click();
    await b("Cancel count").click();
    await p.getByRole("alert").filter({hasText:"Count cancelled."}).waitFor();
    await p.evaluate(()=>{window.sqlserverFixture.mode="";});
    await b("Count matching rows").click();
    await p.getByText("1–3 of 204",{exact:true}).waitFor();
    await b("Last row page").click();
    await p.getByText("201–204 of 204",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_grid_page")).at(-1).direction,"last");
    await b("First row page").click();
    await p.getByText("1–3 of 204",{exact:true}).waitFor();
    await p.getByRole("textbox",{name:"Go to id",exact:true}).fill("9007199254740996");
    await b("Go to key value").click();
    await doc().getByRole("gridcell",{name:"id · 9007199254740996",exact:true}).waitFor();
    assert.deepEqual((await calls("sqlserver_grid_page")).at(-1).key,[{kind:"int64",value:"9007199254740996"}]);
    assert.equal(await pageNumber.inputValue(),"","a page reached by key shows no page number");
    assert.equal(await b("Last row page").isEnabled(),true,"Last stays available after going to a key");
    await b("First row page").click();
    await p.getByText("1–3 of 204",{exact:true}).waitFor();
    // A slow page read offers Keep waiting, then Cancel stops it and keeps the page.
    await p.evaluate(()=>{window.sqlserverFixture.mode="slow-page";});
    await b("Next row page").click();
    await b("Keep waiting").waitFor({timeout:9000});
    await b("Keep waiting").click();
    await p.getByRole("button",{name:"Cancel",exact:true}).waitFor({timeout:9000});
    await p.getByRole("button",{name:"Cancel",exact:true}).click();
    await p.getByRole("alert").filter({hasText:"The read was cancelled. The previous page is still shown."}).waitFor();
    assert.equal((await calls("sqlserver_grid_cancel_count")).at(-1).requestId,(await calls("sqlserver_grid_page")).at(-1).requestId);
    await p.evaluate(()=>{window.sqlserverFixture.mode="";});
    await p.getByText("1–3 of 204",{exact:true}).waitFor();
    await pageNumber.fill("2");
    await pageNumber.press("Enter");
    await p.getByText("101–103 of 204",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_grid_page")).at(-1).offset,100);
    await b("First row page").click();
    await p.getByRole("combobox",{name:"Rows per page",exact:true}).selectOption("1000");
    assert.equal((await calls("sqlserver_grid_page")).at(-1).query.limit,1000);
    await b("Count matching rows").waitFor();
    await b("Filter").click();
    await p.getByRole("textbox",{name:"Filter value 1"}).fill("9007199254740993");await b("Apply filter").click();
    assert.deepEqual((await calls("sqlserver_grid_page")).at(-1).query.filters[0].value,{kind:"int64",value:"9007199254740993"});
    await b("Sort").click();await b("Sort column 1").click();
    await p.getByRole("combobox",{name:"Search sort column 1",exact:true}).fill("amount");
    await p.getByRole("option",{name:/^amount /}).click();await b("Apply sort").click();
    assert.equal((await calls("sqlserver_grid_page")).at(-1).query.order[0].column,2);
    await doc().getByRole("gridcell",{name:"recorded_at · 2024-11-03T01:30:00.1234567-04:00",exact:true}).first().press("F2");
    const recorded=doc().getByRole("textbox",{name:"Value for recorded_at",exact:true});
    await doc().getByLabel("Value for recorded_at time picker",{exact:true}).filter({visible:true}).fill("12:14");
    assert.equal(await recorded.inputValue(),"2024-11-03T12:14:00.1234567-04:00");
    await recorded.press("Escape");
    await recorded.waitFor({state:"hidden"});
    assert.equal((await calls("sqlserver_grid_review")).length+(await calls("sqlserver_grid_apply")).length,0);
    await doc().getByRole("gridcell",{name:"amount · 1.0100",exact:true}).press("F2");
    const amount=doc().getByRole("textbox",{name:"Value for amount"});
    await amount.fill("9007199254740993.0100");await amount.press("Enter");await amount.press("Tab");
    assert.equal((await calls("sqlserver_grid_review")).length,0);
    // The open editor names its table, column and row key. Paging and filtering wait for it.
    assert.equal(await doc().locator("h1").innerText(),"sales.orders");
    await doc().getByRole("region",{name:"amount",exact:true}).getByText("id = 9007199254740993",{exact:true}).waitFor();
    for(const control of [p.getByRole("button",{name:/^Filter/}),b("Next row page"),p.getByRole("combobox",{name:"Rows per page",exact:true})])
      assert(await control.isDisabled());
    // Another document tab, window close and closing the tab keep the open cell. The unsent query in
    // Query 1 also holds the window's pending flag here, so the flag alone does not isolate the cell.
    await p.getByRole("tab",{name:"Query 1",exact:true}).click();await p.getByRole("tab",{name:"sales.orders",exact:true}).click();
    assert.equal(await amount.inputValue(),"9007199254740993.0100");
    await p.waitForFunction(()=>window.closeReview.pending()===true);
    await p.evaluate(()=>window.closeReview.trigger({ticket:"sqlserver-cell",quit:false,windows:1}));
    await p.getByRole("dialog",{name:"Close this window?",exact:true}).getByRole("button",{name:"Keep editing",exact:true}).click();
    assert.deepEqual(await p.evaluate(()=>window.closeReview.decisions()),[{ticket:"sqlserver-cell",discard:false}]);
    await b("Close sales.orders").click();
    await p.getByRole("dialog",{name:"Close Table Data?",exact:true}).getByRole("button",{name:"Keep tab",exact:true}).click();
    assert.equal(await amount.inputValue(),"9007199254740993.0100");
    assert.equal((await calls("sqlserver_grid_review")).length+(await calls("sqlserver_grid_close")).length,0);
    await amount.focus();await p.keyboard.press(process.platform==="darwin"?"Meta+Enter":"Control+Enter");
    await p.getByText("SQL Server committed 1 change.",{exact:true}).waitFor();
    await b("Next row page").waitFor({state:"visible"});
    assert.deepEqual((await calls("sqlserver_grid_review")).at(-1).changes[0].fields,[{column:2,value:"9007199254740993.0100"}]);
    // Save cell reviewed one update bound to the captured row handle and page version, then applied that review.
    const saved=(await calls("sqlserver_grid_review")).at(-1);
    assert.deepEqual([saved.changes.length,saved.changes[0].kind,typeof saved.version],[1,"update","number"]);
    assert.match(saved.changes[0].rowId,/^grid-row-\d+-0$/);
    assert.deepEqual((await calls("sqlserver_grid_apply")).map(call=>call.reviewId),["tds-grid-review"]);
    await doc().getByRole("checkbox",{name:"Select row id = 9007199254740994",exact:true}).click();
    await doc().getByRole("checkbox",{name:"Select row id = 9007199254740995",exact:true}).click({modifiers:["Shift"]});
    await b("Delete 2 rows").click();await b("Stage deletion").click();
    await b("Insert row").click();
    await p.getByRole("textbox",{name:"amount value",exact:true}).fill("3.3000");
    await p.getByRole("textbox",{name:"recorded_at value",exact:true}).fill("2024-11-04T08:00:00-04:00");await b("Review insert").click();
    await p.getByRole("dialog",{name:"Review staged changes"}).waitFor();
    assert.equal((await calls("sqlserver_grid_apply")).length,1);
    const gridBatch=(await calls("sqlserver_grid_review")).at(-1);
    assert.deepEqual(gridBatch.changes.map(change=>change.kind),["delete","delete","insert"]);
    await b("Apply 3 changes").click();await p.getByText("SQL Server committed 3 changes.",{exact:true}).waitFor();
    // Another writer changed the row: SQL Server rolls back and keeps the change staged. It is not retried
    // or overwritten; Discard then Refresh rows reads the current row.
    const appliedBeforeConflict=(await calls("sqlserver_grid_apply")).length;
    await p.evaluate(()=>{window.sqlserverFixture.gridConflict=true;});
    // This fixture reuses one review id, so read the committed rows explicitly before the next edit.
    await b("Refresh rows").click();
    await p.waitForFunction(()=>[...document.querySelectorAll(".tds-grid-workspace button")].some(button=>button.textContent==="Edit row" && !button.disabled));
    await doc().getByRole("gridcell",{name:"amount · 1.0100",exact:true}).press("F2");
    await amount.fill("5.5000");await amount.focus();await p.keyboard.press(process.platform==="darwin"?"Meta+Enter":"Control+Enter");
    await p.getByText("A captured row changed or disappeared. SQL Server rolled back the batch.",{exact:true}).waitFor();
    await doc().getByRole("gridcell",{name:"amount · 1.0100, staged 5.5000",exact:true}).waitFor();
    for(const control of [b("Review changes"),b("Refresh rows")])assert(await control.isDisabled());
    assert.equal((await calls("sqlserver_grid_apply")).length,appliedBeforeConflict+1);
    await b("Discard change").click();await b("Refresh rows").click();
    await doc().getByRole("gridcell",{name:"amount · 1.0100",exact:true}).waitFor();
    assert.equal((await calls("sqlserver_grid_apply")).length,appliedBeforeConflict+1);
    await p.evaluate(()=>{window.sqlserverFixture.holdGridClose=true;});
    await b("Close sales.orders").click();
    await p.waitForFunction(()=>typeof window.sqlserverFixture.finishGridClose==="function");
    const search=p.getByRole("searchbox",{name:"Search tables and views"}), beforeSearch=(await calls("sqlserver_columns")).length;
    await p.evaluate(()=>{
      // Focus search as soon as the native close and its modal settle, before the editor's next frame.
      const observer=new MutationObserver(()=>{
        if(!document.getElementById("tds-tab-tds-1")?.matches('[aria-selected="true"]') || document.querySelector("dialog[open]"))return;
        const input=document.querySelector(".tds-object-search input");
        input?.focus();
        observer.disconnect();
        window.searchAfterGridClose=document.activeElement===input;
      });
      observer.observe(document.body,{attributes:true,childList:true,subtree:true});
      window.sqlserverFixture.finishGridClose();
    });
    await p.getByRole("tab",{name:"Query 1",exact:true,selected:true}).waitFor();
    await p.waitForFunction(()=>window.searchAfterGridClose===true);
    await p.evaluate(()=>new Promise(resolve=>requestAnimationFrame(()=>requestAnimationFrame(resolve))));
    await p.keyboard.insertText("later");
    assert.equal(await search.inputValue(),"later");
    assert.equal(await doc().locator(".view-line").first().textContent().then(text=>text.replaceAll("\u00a0"," ")),unsent);
    assert.equal((await calls("sqlserver_grid_close")).at(-1).sessionId,"tds-grid");
    await search.press("Enter");await b("finance.later_table").waitFor();
    assert.equal((await calls("sqlserver_columns")).length,beforeSearch);
    const discovery=(await calls("sqlserver_objects")).at(-1);
    assert.deepEqual([discovery.afterId,discovery.search,discovery.sessionId],[0,"later","tds-1"]);
    await b("finance.later_table").press("Shift+F10");
    await p.getByRole("menuitem",{name:"Inspect columns",exact:true}).click();
    await p.getByText("sys.decimal · NULL").waitFor();await b("Open Table Data").waitFor();
    await search.fill("audit");await search.press("Enter");await b("More objects").click();await b("More objects").waitFor({state:"detached"});
    assert((await p.getByRole("list",{name:"Tables and views"}).locator("[data-object-row]").count())<80);
    await p.locator(".tds-object-list [data-object-row]").first().press("End");
    await p.waitForFunction(()=>document.activeElement?.textContent==="logs.audit_200");
    await search.fill("missing");await search.press("Enter");await p.getByText("No matching tables or views.").waitFor();
    await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("SELECT t. FROM finance.later_table AS t");await p.keyboard.press("Home");
    for(let i=0;i<9;i++)await p.keyboard.press("ArrowRight");
    await p.keyboard.press("Control+Space");
    await p.locator(".suggest-widget.visible .monaco-list-row").filter({hasText:"amount"}).first().waitFor();
    const lookup=(await calls("sqlserver_objects")).find(call=>call.exact);
    assert.deepEqual([lookup.afterId,lookup.search,lookup.schema,lookup.sessionId],[0,"later_table","finance","tds-1"]);
    const catalogSql="SELECT t.amount FROM finance.later_table AS t";
    const waitingForCatalog=()=>doc().getByText("Waiting for the catalog lookup. Edits to the draft apply to future runs.",{exact:true});
    const beginHeldCompletion=async()=>{
      await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText(catalogSql);
      await p.keyboard.press("Home");
      for(let i=0;i<9;i++)await p.keyboard.press("ArrowRight");
      await p.evaluate(()=>{window.sqlserverFixture.holdCompletion=true;window.sqlserverFixture.finishCompletion=null;});
      await p.keyboard.press("Control+Space");
      await p.waitForFunction(()=>typeof window.sqlserverFixture.finishCompletion==="function");
    };
    await p.keyboard.press("Escape");
    await beginHeldCompletion();
    const previousRuns=(await calls("sqlserver_execute")).length;
    const previousCancels=(await calls("sqlserver_cancel")).length;
    await b("Run all").click();
    await waitingForCatalog().waitFor();
    assert.equal((await calls("sqlserver_execute")).length,previousRuns);
    await b("Cancel").press("Space");
    await doc().getByText("Execution cancelled before submission.",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_cancel")).length,previousCancels);
    await b("Run all").click();
    await waitingForCatalog().waitFor();
    await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("SELECT 902;");
    await p.evaluate(()=>window.sqlserverFixture.finishCompletion());
    await doc().getByRole("gridcell",{name:"-9007199254740993.0100"}).waitFor();
    await checkSqlRoom(p, false);
    const queuedRuns=await calls("sqlserver_execute");
    assert.equal(queuedRuns.length,previousRuns+1);
    assert.equal(queuedRuns.at(-1).sql,catalogSql,"only the explicitly requested SQL is dispatched");
    await p.keyboard.press("Escape");await p.keyboard.press("ControlOrMeta+a");
    await area.focus();await p.keyboard.insertText(source);await b("Run batch").click();
    const dispatch=(await calls("sqlserver_execute")).at(-1);assert.equal(dispatch.scope,"batch");assert.equal(dispatch.start,source.length);assert.equal(dispatch.sql,source);
    // Without an operator's choice the native side applies the saved connection's default.
    assert.ok(!("timeLimitSeconds" in dispatch));
    await b("Run all").click();await doc().getByRole("gridcell",{name:"-9007199254740993.0100"}).waitFor();
    const storedRun=(await calls("sqlserver_execute")).at(-1),runCount=(await calls("sqlserver_execute")).length;
    await doc().getByLabel("Rows per page").selectOption("1000");
    await doc().getByText("Page 1 of 2",{exact:true}).waitFor();
    await b("Next result page").click();await doc().getByRole("gridcell",{name:"1001.0000",exact:true}).waitFor();
    const page=(await calls("sqlserver_page")).at(-1);
    assert.deepEqual([page.sessionId,page.runId,page.result,page.index,page.size],["tds-1","retained-"+storedRun.requestId,0,1,1000]);
    assert.equal((await calls("sqlserver_execute")).length,runCount);
    await b("Export loaded rows…").click();
    let exportDialog=p.getByRole("dialog",{name:"Export loaded rows"});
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
    assert.equal(await b("Run again and export all rows…").count(),0);
    await b("Inspect value").click();
    await p.getByRole("dialog",{name:"Inspect value"}).getByText("00 FF",{exact:true}).waitFor();await p.keyboard.press("Escape");
    await b("Export loaded rows…").click();
    exportDialog=p.getByRole("dialog",{name:"Export loaded rows"});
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
    await b("Run selection and export first result set…").click();
    const runDialog=p.getByRole("dialog",{name:"Run and export"});
    await runDialog.getByText("SELECT 2;",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_execute")).length,runCount+1);
    await runDialog.getByRole("button",{name:"Choose destination…"}).click();
    await runDialog.getByRole("button",{name:"Run selection and export first result set",exact:true}).click();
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
    await b("Run again and export all rows…").click();
    const repeatDialog=p.getByRole("dialog",{name:"Run again and export",exact:true});
    await repeatDialog.getByText("SELECT 99;",{exact:true}).waitFor();
    await repeatDialog.getByText(/Data may have changed since the original run/).waitFor();
    await repeatDialog.getByRole("button",{name:"Back"}).click();await mode("");
    await mode("busy");
    await b("Transaction · Idle").click();await b("Begin transaction").click();
    await doc().getByText("The tab has a request in progress. This SQL was not submitted.",{exact:true}).waitFor();
    assert.equal(await b("Transaction · Idle").isEnabled(),true);
    assert.equal(await b("Open fresh query").count(),0);
    assert.equal(await doc().getByRole("gridcell",{name:"99",exact:true}).count(),1);
    await mode("");
    await b("Transaction · Idle").click();await b("Begin transaction").click();await b("Transaction · Active").waitFor();await b("New SQL editor").click();
    await b("Transaction · Idle").waitFor();
    await beginHeldCompletion();
    const beforeSwitch=(await calls("sqlserver_execute")).length;
    await b("Run all").click();await waitingForCatalog().waitFor();
    await p.getByRole("tab",{name:"Query 1",exact:true}).click();await b("Transaction · Active").waitFor();
    await p.evaluate(()=>window.sqlserverFixture.finishCompletion());
    await p.getByRole("tab",{name:"Query 2",exact:true}).click();
    await doc().getByText("Execution cancelled before submission.",{exact:true}).waitFor();
    assert.equal((await calls("sqlserver_execute")).length,beforeSwitch);
    await p.getByRole("tab",{name:"Query 1",exact:true}).click();await b("Transaction · Active").waitFor();
    await p.waitForFunction(()=>document.activeElement?.matches('textarea[aria-label="SQL editor Query 1"]'));
    const command=async label=>{
      await b("Find a command").click();
      await p.getByRole("dialog",{name:"Command palette"}).getByRole("button",{name:label,exact:true}).click();
    };
    await command("Transfer data…");
    const transfer=p.getByRole("region",{name:"Transfer data",exact:true});
    await transfer.getByLabel("Source connection", { exact: true }).selectOption({label:"SQL Server source · SQL Server"});
    await transfer.getByLabel("Source database", { exact: true }).selectOption("ds_fixture");
    await transfer.getByLabel("Destination connection", { exact: true }).selectOption({label:"Destination · PostgreSQL"});
    await transfer.getByLabel("Destination database", { exact: true }).selectOption("target");
    const destination=await transfer.getByLabel("Destination connection").inputValue();
    await p.getByRole("tab",{name:"Query 1",exact:true}).click();
    await command("Transfer data…");
    assert.equal(await transfer.getByLabel("Destination connection").inputValue(),destination);
    await command("Migrate schema and data…");
    const switchReview=p.getByRole("dialog",{name:"Switch data movement?"});
    await switchReview.getByRole("button",{name:"Keep current work"}).click();
    assert.equal(await transfer.getByLabel("Destination connection").inputValue(),destination);
    await command("Migrate schema and data…");
    await switchReview.getByRole("button",{name:"Open new migration"}).click();
    const migration=p.getByRole("region",{name:"Migrate schema and data",exact:true});
    await migration.getByLabel("Add a source object").waitFor();
    assert.equal(await migration.getByLabel("Destination connection").inputValue(),"");
    assert.equal((await calls("data_movement_start")).length,0);
    await b("Close data movement").click();
    await mode("fail");await b("Run all").click();await doc().getByText(/Number 2627 · State 1 · Severity 14 · Line 3/).waitFor();
    await b("Transaction · Rollback required").click();assert(await b("Commit transaction").isDisabled());await b("Rollback transaction").click();await b("Transaction · Idle").waitFor();
    await p.evaluate(()=>{window.sqlserverFixture.error.number=701;});
    await mode("fail");await b("Run all").click();
    await doc().getByText(/SQL Server could not allocate enough memory for the request\. Number 701/).waitFor();
    await b("Transaction · Rollback required").click();await b("Rollback transaction").click();await b("Transaction · Idle").waitFor();
    await mode("slow");await b("Run all").click();
    await b("Close Query 1").click();
    const dispatchedClose=p.getByRole("dialog",{name:"Close Query 1?"});
    await dispatchedClose.getByText("Wait for the current operation or cancel execution before closing.",{exact:true}).waitFor();
    assert.equal(await dispatchedClose.getByText("The pending run was cancelled before submission.",{exact:true}).count(),0);
    await dispatchedClose.getByRole("button",{name:"Keep editor",exact:true}).click();
    await b("Cancel").click();await doc().getByText(/Execution cancelled/).waitFor();
    assert.equal((await calls("sqlserver_execute")).at(-1).requestId,(await calls("sqlserver_cancel")).at(-1).requestId);
    await mode("unknown");await b("Run all").click();await b("Open fresh query").waitFor();assert(await b("Run all").isDisabled());
    assert.equal(await doc().getByText(/could not allocate enough memory/).count(),0);
    await p.getByRole("tab",{name:"Query 2",exact:true}).click();await area.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("select 1;");
    await mode("format-refusal");await b("Format document").click();await doc().getByText("T-SQL tokens changed.",{exact:true}).waitFor();
    await mode("");await b("Format document").click();await b("Undo formatting").click();await b("Run all").click();assert.equal((await calls("sqlserver_execute")).at(-1).sql,"select 1;");
    await b("Close Query 2").click();await b("Keep editor").click();
    await beginHeldCompletion();
    const beforeClose=(await calls("sqlserver_execute")).length;
    await b("Run all").click();await waitingForCatalog().waitFor();
    await b("Close Query 2").click();
    await p.getByRole("dialog",{name:"Close Query 2?"}).getByText("The pending run was cancelled before submission.",{exact:true}).waitFor();
    await p.evaluate(()=>window.sqlserverFixture.finishCompletion());
    await b("Close editor").click();
    await p.getByRole("tab",{name:"Query 2",exact:true}).waitFor({state:"detached"});
    assert.equal((await calls("sqlserver_execute")).length,beforeClose);
    assert.equal((await calls("sqlserver_close")).at(-1).sessionId,"tds-2");
    await p.setViewportSize({width:390,height:740});assert(await p.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
    console.log("SQL Server renderer passed exact catalog paging/types, typed Table Data filtering, sorting and mixed reviewed edits, Unicode GO dispatch offsets, ordered result sets, paging beyond 1000 rows, retained and explicit-run exports, selection formatting, isolation across tabs, error fields, scoped cancellation, uncertain outcomes and guarded formatting with undo.");
  }finally{await p.close();}
}
