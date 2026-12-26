import { assertColumnLookup } from "./compact-grid-browser.mjs";
import assert from "node:assert/strict";
import {fileHost} from "./sqlite-file-browser.mjs";
import {catalogHost} from "./sqlite-catalog-browser.mjs";
import {closeReviewHost} from "../scripts/table-data-browser.mjs";

function tableHost(){
  const upstream=window.__TAURI_INTERNALS__.invoke,files=new Map(),opens=new Map(),copy=structuredClone;
  const f=window.tableFixture={calls:[],mode:"committed",verify:"proposed",lose:false,hold:null,release:null,stale:false,bytesKey:false,verifyClosed:false};
  const i=value=>({kind:"int64",value}),i64=value=>i(String(value)),t=value=>({kind:"text",value}),nil={kind:"null"};
  const capture=[[t("north"),i("1"),i("9007199254740993"),nil,{kind:"bytes",value:[]}],
    [t("south"),i("2"),{kind:"float",value:"3.5"},t(""),{kind:"native_binary",value:[192,255]}],
    [t("west"),i("3"),i("12"),null,{kind:"bytes",value:[0,255]}]];
  const columns=["warehouse","id","sequence","label","payload"].map((name,c)=>({name,declaredType:["TEXT","INTEGER","NUMERIC","TEXT","BLOB"][c],editable:c>=2}));
  let seq=0;
  const rows=(db,page)=>db.slice(page===1?0:2,page===1?2:3).map((values,index)=>({rowId:"r"+ ++seq+"-"+index,values:copy(values),readOnlyReason:values.includes(null)?"The complete row exceeds the capture limit.":null}));
  window.__TAURI_INTERNALS__.invoke=async(cmd,a)=>{
    if(!cmd.startsWith("sqlite_table_"))return upstream(cmd,a);
    f.calls.push({cmd,args:copy(a)});
    const op=cmd.slice(13);
    if(f.hold===op){f.hold=null;await new Promise(resolve=>{f.release=()=>{f.release=null;resolve();};});}
    if(op==="open"){
      if(opens.has(a.requestId))return copy(opens.get(a.requestId).s);
      const view=a.objectId.endsWith("-object-1"),db=copy(capture);
      if(f.bytesKey)db[0][0]={kind:"native_binary",value:[255,0]};
      const s={
        sessionId:a.sessionId,requestId:a.requestId,dataId:"data-"+ ++seq,objectName:view?"summary":"orders",objectKind:view?"view":"table",
        schemaVersion:window.catalog.version,access:window.files.current.receipt.access,version:1,page:1,rowStart:0,
        columns,keyColumns:view?[]:[0,1],rows:rows(db,1),hasNext:!view,hasPrevious:false,limited:false,readOnlyReason:view?"Views expose an unordered sample.":null,
        readError:null,draft:null,receipt:null};
      if(f.rich)Object.assign(s,{query:{filters:[],order:[],limit:100},columnOptions:columns.map(c=>c.name),columnLimit:64,
        canDelete:!view,batch:{version:0,changes:[]},batchReview:null,batchReceipt:null});
      if(f.pager)Object.assign(s,{rowStart:0,rows:Array.from({length:100},(_,i)=>({...rows(db,1)[0],values:[t("north"),i64(i+1),i64(i+1),nil,nil]}))});
      // The open reads no rows; the window reads them with a read token.
      if(f.unread)Object.assign(s,{rows:[],needsRead:true,hasNext:false});
      const handle={s,db};files.set(s.dataId,handle);opens.set(a.requestId,handle);return copy(s);
    }
    const h=files.get(a.dataId);if(!h || h.s.sessionId!==a.sessionId)throw "Unknown table session.";
    const {s,db}=h;
    if(a.version!=null && a.version!==s.version)throw "Obsolete version.";
    if(op==="close"){files.delete(a.dataId);return;}
    if(op==="status"){
      if(f.replaceCapture){f.replaceCapture=false;s.rows=rows(db,s.page).reverse();s.version++;}
      if(f.stale){s.rows=[];s.readError={kind:"changed",message:"Schema changed. Return to the catalog.",code:17,symbol:"SQLITE_SCHEMA"};}
      return copy(s);
    }
    if(s.receipt?.state==="outcome_unknown" && op!=="verify")throw "Session retired.";
    if(op==="page"){
      // The rows an open, a save or a resolution left out are read with a read token.
      const reread=s.needsRead && a.direction==="refresh" && typeof a.readToken==="string";
      if(f.pager){
        const d=a.direction;
        if(d.count){
          if(f.holdCount){
            f.holdCount=false;
            const cancelled=await new Promise(resolve=>{f.stopCount=token=>{if(token===d.count)resolve(true);};});
            if(cancelled)return copy(s);
          }
          s.rowCount="255";return copy(s);
        }
        if(d.cancel_count){f.stopCount?.(d.cancel_count);f.stopRead?.(d.cancel_count);return copy(s);}
        if(f.holdRead){
          f.holdRead=false;
          await new Promise(resolve=>{f.stopRead=token=>{if(token===a.readToken)resolve();};});
          f.stopRead=null;
          throw {kind:"unavailable",message:"The read was cancelled."};
        }
        if(reread){s.needsRead=false;f.rereads=(f.rereads??0)+1;}
        const size=s.query.limit;
        const at=(start,known)=>{
          s.hasPrevious=start>0;s.hasNext=start+size<255;
          s.rows=Array.from({length:Math.min(size,255-start)},(_,index)=>({rowId:"pager-"+ ++seq,values:[t("north"),i64(start+index+1),i64(start+index+1),nil,nil]}));
          if(known){s.rowStart=start;s.page=1+Math.floor(start/size);}else{delete s.rowStart;s.page=1;}
          s.fromEnd=!known && start+size>=255;
          s.version++;return copy(s);
        };
        // Last reads from the end: its position is known only with a count.
        if(d==="last")return at(250,!!s.rowCount);
        if(d==="previous" && s.rowStart===undefined)return at(0,true);
        if(d.go_to_key)return at(Number(d.go_to_key[0].value)-1,false);
        s.fromEnd=false;
        const start=d.seek??(d==="next"?s.rowStart+s.rows.length:d==="previous"?Math.max(0,s.rowStart-size):0);
        s.rowStart=start;s.page=1+Math.floor(start/size);s.hasPrevious=start>0;s.hasNext=start+size<255;
        s.rows=Array.from({length:Math.min(size,255-start)},(_,index)=>({rowId:"pager-"+ ++seq,values:[t("north"),i64(start+index+1),i64(start+index+1),nil,nil]}));
        if(d==="refresh")delete s.rowCount;
        s.version++;return copy(s);
      }
      if(reread){s.needsRead=false;f.rereads=(f.rereads??0)+1;}
      s.page=a.direction==="next"?2:a.direction==="previous"?1:s.page;s.rowStart=(s.page-1)*(s.query?.limit??25);s.rows=rows(db,s.page);
      s.hasNext=s.page===1 && !!s.keyColumns.length;s.hasPrevious=s.page===2;
    }else if(op==="grid"){
      const cmd=a.command;
      if(cmd.kind==="query"){
        s.query=cmd.query;s.page=1;s.rowStart=0;s.rows=rows(db,1);s.hasNext=true;s.hasPrevious=false;
      }else if(cmd.kind==="stage"){
        const edit=cmd.changes[0],record=s.rows.find(row=>row.rowId===edit.rowId);
        s.batch={version:s.batch.version+1,changes:[{id:"row-change",action:edit.kind,fields:edit.fields??[],
          original:copy(record.values),defaultValues:false}]};s.batchReview=null;s.batchReceipt=null;
      }else if(cmd.kind==="review"){
        const change=s.batch.changes[0];
        s.batchReview={id:"batch-"+ ++seq,tabId:s.dataId,version:s.batch.version,statements:[{changeId:change.id,
          sql:"UPDATE orders SET sequence = ?1 WHERE warehouse = ?2 AND id = ?3",
          parameters:change.fields.map(field=>({label:"sequence",nativeType:"INTEGER",value:field.value}))}]};
        s.batchReceipt=null;
      }else if(cmd.kind==="apply"){
        if(cmd.reviewId!==s.batchReview?.id)throw "Obsolete batch review.";
        s.batchReceipt={reviewId:cmd.reviewId,state:f.mode,affectedRows:f.mode==="committed"?["1"]:[],
          message:f.mode==="committed"?"SQLite committed this cell.":"The captured row changed.",
          changeId:s.batch.changes[0].id,sqlstate:null,currentRead:f.mode==="conflict",currentRow:f.mode==="conflict"?copy(db[0]):null,
          currentVersion:null,originalVersion:null,matchedRows:null,auditRecorded:true};
        if(f.mode==="committed"){
          db[0][2]=i(s.batch.changes[0].fields[0].value);
          s.batch={version:s.batch.version+1,changes:[]};s.batchReview=null;s.rows=[];s.needsRead=true;
        }
        if(f.lose){f.lose=false;s.version++;throw "The Table Data reply was lost.";}
      }else if(cmd.kind==="discard"){
        s.batch={version:s.batch.version+1,changes:[]};s.batchReview=null;s.batchReceipt=null;s.rows=rows(db,s.page);
      }else throw "Unexpected rich command "+cmd.kind;
    }else if(op==="stage"){
      const row=s.rows.find(r=>r.rowId===a.rowId);if(!row || row.values[a.column].kind!=="int64")throw "Wrong row or column.";
      s.draft={row:copy(row.values),column:a.column,integer:a.integer,reviewId:null,sql:null,bindings:[]};s.receipt=null;
    }else if(op==="review"){
      const d=s.draft;
      d.reviewId="review-"+ ++seq;d.sql='UPDATE "main"."orders" SET "sequence" = ?1 WHERE "warehouse" = ?2 AND "id" = ?3';
      d.bindings=[i(d.integer),...d.row.slice(0,2)];s.receipt=null;
    }else if(op==="apply"){
      const d=s.draft;if(a.reviewId!==d.reviewId)throw "Obsolete review.";
      s.receipt={state:f.mode,reviewId:a.reviewId,message:{conflict:"Captured row changed. Rolled back.",rolled_back:"SQLite confirmed rollback. Review again.",
        committed:"SQLite confirmed the commit.",outcome_unknown:"The commit acknowledgement was lost."}[f.mode],code:null,current:null,verification:null,verificationSession:null};
      if(f.mode==="conflict"){db[0][3]=t("");s.receipt.current=copy(db[0]);d.reviewId=null;}
      if(f.mode==="rolled_back"){s.receipt.code=5;d.reviewId=null;}
      if(f.mode==="outcome_unknown"){s.rows=[];s.hasPrevious=false;s.hasNext=false;}
      if(f.mode==="committed"){db[0][2]=i(d.integer);s.draft=null;s.rows=[];s.needsRead=true;}
      if(f.lose){f.lose=false;s.version++;throw "The Table Data reply was lost.";}
    }else if(op==="resolve"){
      const conflicted=s.receipt?.state==="conflict";
      if(a.resolution==="discard"){s.draft=null;}else{s.draft.row=copy(s.receipt.current);s.draft.reviewId=null;}
      s.receipt=null;
      if(conflicted){s.rows=[];s.needsRead=true;}else s.rows=rows(db,s.page);
    }else if(op==="verify"){
      const d=s.draft,r=s.receipt;r.verificationSession="fresh-read-"+ ++seq;r.verification=f.verify;
      r.current=["missing","unavailable"].includes(f.verify)?null:copy(d.row);
      if(f.verify==="proposed")r.current[d.column]=i(d.integer);
      if(f.verify==="different")r.current[0]=t("changed");
      if(f.verifyClosed)s.readError={kind:"changed",message:"File schema changed before fresh verification.",code:17,symbol:"SQLITE_SCHEMA"};
      r.message=f.verify==="unavailable"?"Fresh read blocked · SQLITE_BUSY (5).":"The original commit outcome remains unknown.";
    }else throw "Unknown operation "+cmd;
    s.version++;return copy(s);
  };
}
export async function verifySqliteTable(browser,origin,watch){
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const b=name=>page.getByRole("button",{name,exact:true}),tab=name=>page.getByRole("tab",{name,exact:true});
  const text=name=>page.getByText(name,{exact:true}),dialog=name=>page.getByRole("dialog",{name,exact:true});
  const cell=(column,row=1)=>page.getByRole("gridcell",{name:new RegExp("^"+column+", row "+row+",")});
  const set=patch=>page.evaluate(patch=>Object.assign(window.tableFixture,patch),patch);
  const calls=op=>page.evaluate(op=>window.tableFixture.calls.filter(c=>c.cmd==="sqlite_table_"+op).map(c=>c.args),op);
  const held=()=>page.waitForFunction(()=>typeof window.tableFixture.release==="function");
  const release=()=>page.evaluate(()=>window.tableFixture.release());
  async function start(write){
    await b("New connection").click();await b("SQLite").click();await b("Choose file…").click();
    if(write)await page.getByRole("radio",{name:"Read and write"}).check();
    await b("Open database").click();await b("Browse tables").click();
  }
  async function open(name="table orders"){await b("Inspect "+name).click();await b("Browse data").click();await cell("warehouse").waitFor();}
  async function stage(integer){
    await cell("sequence").focus();await page.keyboard.press("F2");await page.getByRole("textbox",{name:"Proposed integer"}).fill(integer);await b("Stage change").click();
    await dialog("Edit integer").waitFor({state:"hidden"});
  }
  async function review(){await b("Review change").click();await dialog("Review staged change").waitFor();}
  try{
    await page.addInitScript(closeReviewHost);
    await page.addInitScript({content:`(${fileHost.toString()})();(${catalogHost.toString()})();(${tableHost.toString()})();`});
    await page.goto(origin);await start(true);
    await b("Inspect virtual table search").click();await text("Virtual tables are catalog-only.").waitFor();assert(await b("Browse data").isDisabled());
    assert.equal(await b("Open data for search").count(),0);
    await set({hold:"open"});await b("Open data for orders").click();await held();
    await b("Inspect view summary").click();await b("Browse data").waitFor();await release();
    await page.waitForFunction(()=>window.tableFixture.calls.some(c=>c.cmd==="sqlite_table_close"));assert.equal(await tab("Table Data").count(),0);
    await b("Open data for summary").click();await cell("warehouse").waitFor();await text("Best-effort paging").waitFor();assert(await b("Next row page").isDisabled());assert(await b("Edit integer").isDisabled());
    await b("Close Table Data").click();await open();
    await assertColumnLookup(page, "warehouse");
    const data=page.getByRole("tabpanel",{name:"Table Data",exact:true});await cell("warehouse").focus();await page.keyboard.press("ArrowRight");assert(await b("Edit integer").isDisabled());
    await page.keyboard.press("ArrowRight");await page.keyboard.press("Enter");await dialog("Inspect value").getByText("9007199254740993").waitFor();
    await text("NUMERIC").filter({visible:true}).first().waitFor();await page.keyboard.press("Escape");
    await set({hold:"status"});await page.evaluate(()=>dispatchEvent(new Event("focus")));await held();
    await cell("sequence").waitFor({state:"detached"});assert(await b("Edit integer").isDisabled());await release();await cell("sequence").waitFor();
    await cell("sequence",2).click();assert(await b("Edit integer").isDisabled());await text("Only existing INTEGER values can be edited.").waitFor();
    await cell("payload",2).dblclick();await dialog("Inspect value").getByText("0xC0FF").waitFor();await text("2 · hexadecimal · invalid UTF-8 TEXT").waitFor();await b("Done").click();
    await cell("sequence").press("F2");await page.getByRole("textbox",{name:"Proposed integer"}).fill("9223372036854775808");assert(await b("Stage change").isDisabled());
    await page.getByRole("textbox",{name:"Proposed integer"}).fill("9223372036854775807");await b("Stage change").click();
    await b("Next row page").click();await text("Page 2 · 1 row").waitFor();await cell("sequence").click();
    await text("The complete row exceeds the capture limit.").waitFor();assert(await b("Edit integer").isDisabled());await b("Previous row page").click();await b("Refresh rows").click();
    await set({hold:"review"});await b("Review change").click();await held();await tab("Connection").click();
    await release();await tab("Table Data").click();await cell("sequence").waitFor();assert.equal(await dialog("Review staged change").count(),0);
    await tab("Connection").click();await b("Disconnect").click();await dialog("Disconnect this file?").waitFor();await b("Keep editing").click();
    await tab("Table Data").click();await b("Close Table Data").click();await dialog("Close Table Data?").waitFor();await b("Keep editing").click();
    for(const [width,height] of [[360,640],[390,650],[568,350],[690,580],[800,600],[1024,768],[1440,900]]){
      await page.setViewportSize({width,height});assert(await data.evaluate(el=>el.scrollWidth<=el.clientWidth+1));
      await data.getByRole("region",{name:"Staged changes"}).getByText("9223372036854775807").waitFor();
      if(width<=650){const point=page.getByRole("button",{name:/^sequence, row 1,/});await point.click();await b("Inspect value").click();await dialog("Inspect value").waitFor();await b("Done").click();}
    }
    await page.keyboard.press("Alt+r");await dialog("Review staged change").waitFor();await text("Transaction and bound values").click();
    await text('?1 · INTEGER · 9223372036854775807').waitFor();await text('?2 · TEXT · north').waitFor();
    await set({mode:"conflict"});await b("Apply and commit").click();await dialog("Row changed").waitFor();
    await page.getByRole("table",{name:"Captured and current row"}).getByRole("row",{name:/label NULL · NULL TEXT · Empty text/}).waitFor();
    await b("Use current row as base").click();await review();await set({mode:"rolled_back"});await b("Apply and commit").click();
    await text("SQLITE_BUSY · 5").waitFor();await review();await set({mode:"committed"});await b("Apply and commit").click();await text("SQLite confirmed the commit.").waitFor();
    const first=await calls("apply");assert.equal(new Set(first.map(a=>a.reviewId)).size,3);
    await tab("Connection").click();await b("Disconnect").click();await text("No active connections.").waitFor();
    assert.equal(await dialog("Disconnect this file?").count(),0);
    await set({bytesKey:true});await start(true);await open();
    await stage("-9223372036854775808");await data.getByRole("gridcell",{name:/^sequence, row 1,.*staged -9223372036854775808/}).waitFor();
    await text("warehouse = TEXT bytes 0xFF00 · id = 1").filter({visible:true}).first().waitFor();await review();await set({mode:"outcome_unknown",lose:true});await b("Apply and commit").click();
    await b("Check change status").click();await b("View unknown outcome").click();await dialog("Commit outcome unknown").waitFor();assert.equal(await cell("warehouse").count(),0);
    await set({verify:"unavailable"});await b("Verify on fresh session").click();await text("Verification unavailable").waitFor();await set({verify:"proposed"});await b("Retry read").click();
    await dialog("Fresh-session verification").getByText("Current row matches the proposed values").waitFor();await text("Original COMMIT · Outcome unknown").waitFor();
    await b("Back to data").click();assert(await b("Refresh rows").isDisabled());assert(await b("Edit integer").isDisabled());assert.equal((await calls("apply")).length,4);
    assert.deepEqual((await calls("verify")).map(a=>a.reviewId),[(await calls("apply")).at(-1).reviewId,(await calls("apply")).at(-1).reviewId]);
    await b("View verification").click();await b("Close Data tab").click();
    for(const [verification,title] of [["original","Current row matches the original values"],["different","Current row differs"],["missing","No row at this key"],["unavailable","Verification unavailable"]]){
      await b("Browse data").click();await cell("warehouse").waitFor();await stage("11");await review();await b("Apply and commit").click();
      await set({verify:verification,verifyClosed:verification==="unavailable"});await b("Verify on fresh session").click();
      await dialog("Fresh-session verification").getByText(title,{exact:true}).waitFor();
      assert.equal(await b("Retry read").count(),0);assert.equal(await b("Apply and commit").count(),0);
      if(verification==="unavailable"){
        await b("Back to data").click();await b("View verification").click();
        await page.evaluate(()=>{window.files.current={...window.files.current,state:"sqlite_closed",error:{kind:"replaced",message:"The file was replaced."}};dispatchEvent(new Event("focus"));});
        await b("View verification").click();await dialog("Fresh-session verification").getByText("Original COMMIT · Outcome unknown").waitFor();
        await b("Back to data").click();await b("Open connection receipt").click();await b("Choose file again").click();await page.keyboard.press("Escape");
        await start(true);await set({verifyClosed:false});await open();await b("Close Table Data").click();
      }else await b("Close Data tab").click();
    }
    await tab("Database catalog").waitFor();await b("Browse data").click();await cell("warehouse").waitFor();await set({stale:true});
    await page.evaluate(()=>dispatchEvent(new Event("focus")));await b("Return to catalog").waitFor();assert.equal(await cell("warehouse").count(),0);
    await b("Return to catalog").click();await b("Close Table Data").click();await tab("Connection").click();await b("Disconnect").click();
    await set({stale:false});await start(false);await open();await cell("sequence").click();assert(await b("Edit integer").isDisabled());await text("Read-only file access.").waitFor();
    assert((await calls("open")).every(a=>Object.keys(a).sort().join()==="objectId,pageId,requestId,sessionId"));
    assert((await calls("stage")).every(a=>Object.keys(a).sort().join()==="column,dataId,integer,rowId,sessionId,version" && typeof a.integer==="string"));
    assert((await calls("apply")).every(a=>Object.keys(a).sort().join()==="dataId,reviewId,sessionId"));
    await b("Close Table Data").click();await tab("Connection").click();await b("Disconnect").click();
    await set({rich:true,mode:"committed",bytesKey:false});await start(true);await open();
    const pageSize=page.getByRole("combobox",{name:"Rows per page",exact:true});
    assert.equal(await pageSize.inputValue(),"100");
    await cell("sequence",2).click();
    await pageSize.selectOption("250");
    await page.waitForFunction(()=>window.tableFixture.calls.some(call=>call.args.command?.query?.limit===250) &&
      document.querySelector(".table-data-pager select")?.value==="250" &&
      document.querySelector('[data-cell="1-2"]')?.getAttribute("aria-selected")==="true");
    assert(await cell("sequence",2).isVisible());
    await cell("sequence").press("F2");
    const value=page.getByRole("textbox",{name:"Value for sequence",exact:true});
    await value.fill("9223372036854775806");await value.press("Enter");await value.press("Tab");
    const gridCalls=async kind=>(await calls("grid")).filter(call=>call.command.kind===kind);
    assert.equal((await gridCalls("stage")).length,0);
    assert(await b("Refresh rows").isDisabled());
    await tab("Connection").click();await tab("Table Data").click();
    assert.equal(await value.inputValue(),"9223372036854775806");
    // The grid keeps its selection while the editor is open, so the edit stays in view.
    const selected=()=>page.evaluate(()=>[...document.querySelectorAll('[role=gridcell][aria-selected=true]')].map(e=>e.dataset.cell));
    const before=await selected();
    await page.locator('[role=gridcell][aria-selected=false]').first().click();
    assert.deepEqual(await selected(),before);
    assert.equal(await value.inputValue(),"9223372036854775806");
    // The open editor names its table, column and row key. Paging and filtering wait for it.
    assert.equal(await data.locator("h1").innerText(),"orders");
    await data.getByRole("region",{name:"sequence",exact:true}).getByText("warehouse = north · id = 1",{exact:true}).waitFor();
    for(const control of [b("Filter rows"),b("Next row page"),pageSize])assert(await control.isDisabled());
    // Window close and Disconnect ask before discarding the open cell.
    await page.waitForFunction(()=>window.closeReview.pending()===true);
    await page.evaluate(()=>window.closeReview.trigger({ticket:"sqlite-cell",quit:false,windows:1}));
    await page.waitForFunction(()=>window.closeReview.calls.some(call=>call.cmd==="workbench_window_acknowledge" && call.args.ticket==="sqlite-cell"));
    assert.equal(await dialog("Close this window?").getByRole("status").count(),0);
    await dialog("Close this window?").getByRole("button",{name:"Keep editing",exact:true}).click();
    assert.deepEqual(await page.evaluate(()=>window.closeReview.decisions()),[{ticket:"sqlite-cell",discard:false}]);
    // A refused confirmation is logged and shown in the question, because a system dialog follows.
    const logged=[];page.on("console",message=>{if(message.type()==="error")logged.push(message.text());});
    await page.evaluate(()=>{window.closeReview.refuseAcknowledge=true;window.closeReview.trigger({ticket:"sqlite-refused",quit:false,windows:1});});
    await dialog("Close this window?").getByRole("status").getByText("DataStratum could not confirm that this question is on screen, so it may ask again in a system dialog.",{exact:true}).waitFor();
    assert(logged.some(text=>text.includes("could not confirm the close question")));
    await dialog("Close this window?").getByRole("button",{name:"Keep editing",exact:true}).click();
    await page.evaluate(()=>{window.closeReview.refuseAcknowledge=false;});
    assert.equal(await value.inputValue(),"9223372036854775806");
    await tab("Connection").click();await b("Disconnect").click();
    await dialog("Disconnect this file?").getByRole("button",{name:"Keep editing",exact:true}).click();
    await tab("Table Data").click();
    assert.equal(await value.inputValue(),"9223372036854775806");
    assert.equal((await gridCalls("stage")).length,0);
    await set({lose:true});await b("Save cell").click();
    await b("Check change status").click();await text("SQLite committed this cell.").waitFor();
    assert.equal((await gridCalls("apply")).length,1);
    await page.waitForFunction(()=>window.closeReview.pending()===false);
    // Save cell staged one update bound to the captured row handle and version; the native change kept the original row.
    const saved=(await calls("grid")).find(call=>call.command.kind==="stage");
    assert.deepEqual(Object.keys(saved).sort(),["command","dataId","sessionId","version"]);
    assert.match(saved.command.changes[0].rowId,/^r\d+-0$/);
    assert.equal(saved.command.changes[0].kind,"update");
    assert.deepEqual((await gridCalls("stage"))[0].command.changes[0].fields,[{column:2,value:"9223372036854775806"}]);
    // Escape closes the editor without staging anything.
    await cell("sequence").press("F2");await value.fill("1");await value.press("Escape");await value.waitFor({state:"hidden"});
    assert.equal((await gridCalls("stage")).length,1);
    assert.equal(await page.getByRole("region",{name:"Staged changes"}).count(),0);
    await cell("sequence").press("F2");await value.fill("9223372036854775805");
    await set({mode:"conflict"});await value.focus();await page.keyboard.press(process.platform==="darwin"?"Meta+Enter":"Control+Enter");await dialog("Compare conflicting row").waitFor();
    const compared=dialog("Compare conflicting row").getByRole("row").filter({has:page.getByRole("rowheader",{name:"sequence",exact:true})});
    assert.match(await compared.innerText(),/^sequence\s+9223372036854775806\s+9223372036854775806\s+9223372036854775805$/);
    const pending=page.locator('[role="gridcell"][aria-label*=", staged "]');
    assert.equal(await pending.count(),1);
    assert.match(await pending.getAttribute("aria-label"),/^sequence, row 1,.*staged 9223372036854775805$/);
    await b("Discard conflicting change").click();
    await pending.waitFor({state:"detached"});
    assert.equal((await gridCalls("apply")).length,2);
    await b("Close Table Data").click();await b("Browse data").click();
    await page.waitForFunction(()=>document.querySelector(".table-data-pager select")?.value==="250");
    await b("Close Table Data").click();await set({pager:true,holdCount:true});await b("Browse data").click();
    await cell("warehouse").waitFor();
    const pager=page.getByRole("group",{name:"Table pagination",exact:true});
    // Last reads from the end without a count; Previous continues from it.
    assert.ok(await b("Last row page").isEnabled());
    await b("Last row page").click();await pager.getByText("Last 5 rows",{exact:true}).waitFor();
    await b("Previous row page").click();await pager.getByText("1–250",{exact:true}).waitFor();
    // A read past its time budget offers Keep waiting and Cancel.
    await set({holdRead:true});await b("Next row page").click();
    const timer=pager.getByRole("timer");
    await timer.waitFor({timeout:10_000});
    await pager.getByRole("button",{name:"Keep waiting",exact:true}).click();await timer.waitFor({state:"hidden"});
    await timer.waitFor({timeout:10_000});
    await pager.getByRole("button",{name:"Cancel",exact:true}).click();
    await page.getByRole("status").filter({hasText:"The read was cancelled."}).waitFor();await timer.waitFor({state:"hidden"});
    const reads=await calls("page");
    assert.equal(reads.findLast(c=>c.direction.cancel_count).direction.cancel_count,reads.findLast(c=>c.direction==="next").readToken);
    await b("Count matching rows").click();await b("Cancel count").click();
    await b("Count matching rows").waitFor();
    await b("Count matching rows").click();
    await pager.getByText("of 2",{exact:true}).waitFor();
    const number=pager.getByRole("textbox",{name:"Page number",exact:true});
    await number.fill("2");await number.press("Enter");
    await pager.getByText("251–255 of 255",{exact:true}).waitFor();
    assert.ok(await b("Last row page").isDisabled());
    // A composite key offers no single-value Go to.
    assert.equal(await pager.getByRole("textbox",{name:/^Go to /}).count(),0);
    await b("First row page").click();await pager.getByText("1–250 of 255",{exact:true}).waitFor();
    await b("Last row page").click();await pager.getByText("251–255 of 255",{exact:true}).waitFor();
    assert.ok(await page.evaluate(()=>window.tableFixture.rereads>=1),"the rows after a save are read again with a read token");
    // A tab opens without rows and reads them with a read token, so Cancel reaches that read too.
    await b("Close Table Data").click();await set({unread:true,holdRead:true});await b("Browse data").click();
    await timer.waitFor({timeout:10_000});
    assert.ok(await b("Close Table Data").isDisabled(),"a tab with a read running cannot be closed");
    await pager.getByRole("button",{name:"Cancel",exact:true}).click();
    await page.getByRole("status").filter({hasText:"The read was cancelled."}).waitFor();await timer.waitFor({state:"hidden"});
    assert.ok(await b("Close Table Data").isEnabled(),"the tab can be closed once the read ended");
    const opening=await calls("page"),opened=opening.findLast(c=>c.direction==="refresh");
    assert.equal(typeof opened.readToken,"string","the first read carries a read token");
    assert.equal(opening.findLast(c=>c.direction.cancel_count).direction.cancel_count,opened.readToken);
    // A cancelled first read is not repeated by itself; Refresh rows reads the rows.
    await page.waitForTimeout(300);
    assert.equal((await calls("page")).length,opening.length);
    await b("Refresh rows").click();await cell("warehouse").waitFor();
    await set({unread:false});
    console.log("SQLite Table Data passed · catalog entry, native cell classes, seven layouts, remembered page sizes, direct exact saves, conflict, rollback, lost receipt, fresh verification and read-only files.");
  }finally{await page.close();}
}
