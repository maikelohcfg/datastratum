import { assertColumnLookup } from "./compact-grid-browser.mjs";
import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";
import { openMysqlCatalogSession } from "./mysql-catalog-browser.mjs";
import { closeReviewHost } from "../scripts/table-data-browser.mjs";

// Native-shaped fixtures for UI decisions. Native packet, comparison and transaction behavior
// is exercised separately against both disposable databases.
export function tableHost() {
  const upstream=window.__TAURI_INTERNALS__.invoke;
  const f=window.mysqlData={calls:[],docs:{},requests:{},mode:"ok",observation:"proposed"};
  const val=(kind,value)=>({kind,value}), original="12345678901234567890.123456789012345678";
  const row=(id)=>[val("int64",""+id),val("uint64",id===1?"18446744073709551615":"9007199254740993"),
    val("decimal",id===1?original:"-0.000000000000000001"),val("bytes",id===1?[0,255,171]:[]),val("temporal","2024-11-03 01:30:00.123456"),id===1?{kind:"null"}:val("text","")];
  function projectWide(s, names) {
    s.columns=names.map(name=>({name,nativeType:"bigint",editable:false,nullable:false,editKind:"int64",
      comparable:true,insertable:false,hasDefault:false,options:[]}));
    s.rows=[names.map(name=>val("int64",name==="c385"?"9007199254740993":"7"))];
    s.readOnlyReason="Editing requires all table columns. This column selection is read-only.";
    s.canInsert=false;s.canDelete=false;
  }
  let opens=0,reviews=0;
  function open(args,name) {
    const id=f.requests[args.requestId]??("data-id-"+ ++opens);f.requests[args.requestId]=id;
    if(!f.docs[id]) {
      const maria=window.mysqlProfiles.target.mysqlIdentity.family==="mariadb";
      const columns=[["id",maria?"int(11)":"int"],["unsigned_value","bigint unsigned"],["exact_value","decimal(38,18)"],
        ["binary_value","varbinary(8)"],["local_time","datetime(6)"],["notes","varchar(40)"]];
      f.docs[id]={source:args.source,objectName:name,dataId:id,version:1,columns:columns.map(([name,nativeType],c)=>({name,nativeType,editable:[2,4,5].includes(c)&&!f.reader,nullable:c===5,editKind:["int64","uint64","decimal",null,"datetime","text"][c]})),
        rows:[row(1),row(2)],page:1,rowStart:0,hasNext:!f.sample || f.rich,hasPrevious:false,keyColumn:f.sample?null:0,readOnlyReason:f.reader?"This account has SELECT access.":f.sample?"This table has no declared primary key. Row changes are disabled.":null,
        draft:null,receipt:null,readError:null};
      if(f.rich) Object.assign(f.docs[id], {keyColumns:f.sample?[]:[0],canInsert:!f.sample,canDelete:!f.sample,batch:null,
        query:{filters:[],order:[],limit:100},
        columns:f.docs[id].columns.map((field,i)=>({...field, editable:!f.sample && field.editable, comparable:i!==3, insertable:!f.sample && i!==3, hasDefault:i!==0, options:[]}))});
      if(f.pager) Object.assign(f.docs[id], {rowStart:0,rows:Array.from({length:100},(_,i)=>row(i+1))});
      // The open reads no rows; the window reads them with a read token.
      if(f.unread) Object.assign(f.docs[id], {rows:[],needsRead:true,hasNext:false});
      if(f.wideEditable){
        const s=f.docs[id];
        s.columnLimit=384;
        s.columnOptions=["id",...Array.from({length:299},(_,index)=>"field_"+(index+1))];
        s.columns=s.columnOptions.map((name,index)=>({name,nativeType:"bigint",editable:index!==0,nullable:false,editKind:"int64",
          comparable:true,insertable:true,hasDefault:false,options:[]}));
        s.rows=[s.columns.map((_,index)=>val("int64",String(index+1)))];
      }
      if(f.wide) {
        const s=f.docs[id];
        s.columnOptions=["id",...Array.from({length:385},(_,index)=>"c"+(index+1))];
        s.columnLimit=384;
        projectWide(s,s.columnOptions.slice(0,s.columnLimit));
      }
    }
    if(f.incomplete) f.docs[id].rows[0][5]=null;
    if(f.closedRead) Object.assign(f.docs[id],{rows:[],readError:{kind:"closed",message:"Table connection lost."}});
    if(f.noRead) Object.assign(f.docs[id],{rows:[],readOnlyReason:"Read denied",readError:{kind:"denied",message:"Read denied",code:1142,sqlstate:"42000"}});
    return f.docs[id];
  }
  window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
    if(!command.startsWith("mysql_table_"))return upstream(command,args);
    const op=command.slice("mysql_table_".length);f.calls.push({op,args:structuredClone(args)});
    const s=f.docs[args.dataId];let result;
    // As the native side: a save or resolution that changed the table drops its rows.
    const unread=()=>{f.unreadRows=s.rows;s.rows=[];s.needsRead=true;};
    if(op==="open") result=open(args,args.objectName);
    else if(op==="close") {
      if(f.closeError){const cause=f.closeError;f.closeError=null;if(cause.kind==="released")delete f.docs[args.dataId];throw cause;}
      delete f.docs[args.dataId];return;
    } else if(op==="fresh") result=open(args,s.objectName);
    else {
      if(args.version!==undefined && args.version!==s.version)throw {message:"Version changed."};
      result=s;
      if(op==="page") {
        // The rows a save or resolution left are read again with a read token.
        if(s.needsRead && f.unreadRows && args.direction==="refresh" && typeof args.readToken==="string"){
          s.rows=f.unreadRows;f.unreadRows=null;s.needsRead=false;s.readError=null;
          s.version++;f.rereads=(f.rereads??0)+1;return structuredClone(s);
        }
        if(f.pager) {
          const direction=args.direction;
          if(direction.count) {
            if(f.countError){f.countError=false;throw {kind:"read",message:"Count timed out."};}
            if(f.holdCount) {
              f.holdCount=false;
              const cancelled=await new Promise(resolve=>{
                f.stopCount=token=>{if(token===direction.count)resolve(true);};
                f.finishCount=()=>resolve(false);
              });
              f.stopCount=null;f.finishCount=null;
              if(cancelled)return structuredClone(s);
            }
            s.rowCount="205";
            return structuredClone(s);
          }
          if(direction.cancel_count){f.stopCount?.(direction.cancel_count);f.stopRead?.(direction.cancel_count);return structuredClone(s);}
          if(f.holdRead){
            f.holdRead=false;
            await new Promise(resolve=>{f.stopRead=token=>{if(token===args.readToken)resolve();};});
            f.stopRead=null;
            // A tab without rows keeps the cancelled read as its read error, as the native side does.
            if(s.needsRead){
              s.readError={kind:"read",message:"The read was cancelled."};
              s.version++;
              return structuredClone(s);
            }
            throw {kind:"read",message:"The read was cancelled."};
          }
          if(args.query)s.query=args.query;
          const size=s.query.limit;
          const at=(start,known)=>{
            s.rows=Array.from({length:Math.min(size,205-start)},(_,i)=>row(start+i+1));
            s.hasPrevious=start>0;s.hasNext=start+size<205;
            if(known){s.rowStart=start;s.page=1+Math.floor(start/size);}else{delete s.rowStart;s.page=1;}
            s.fromEnd=!known && start+size>=205;
            s.version++;
            return structuredClone(s);
          };
          // Last reads from the end: its position is known only with a count.
          if(direction==="last")return at(200,!!s.rowCount);
          if(direction==="previous" && s.rowStart===undefined)return at(100,false);
          if(direction.go_to_key){
            const id=Number(direction.go_to_key[0].value);
            if(!(id>=1 && id<=205))throw {kind:"read",message:"No row with that key matches the current filters."};
            return at(id-1,false);
          }
          s.fromEnd=false;
          const start=direction.seek??(direction==="next"?s.rowStart+s.rows.length:direction==="previous"?Math.max(0,s.rowStart-size):0);
          if(start>=205)throw {kind:"read",message:"That page is outside the current table rows."};
          if(direction==="refresh")delete s.rowCount;
          s.needsRead=false;s.readError=null;
          s.rowStart=start;s.page=1+Math.floor(start/size);s.hasPrevious=start>0;s.hasNext=start+size<205;
          s.rows=Array.from({length:Math.min(size,205-start)},(_,i)=>row(start+i+1));
          s.version++;
          return structuredClone(s);
        }
        if(args.query) s.query=args.query;
        s.page=args.direction==="next"?2:1;s.rowStart=s.page===1?0:2;s.hasNext=s.page===1;s.hasPrevious=s.page===2;
        if(f.wide) projectWide(s,args.columns??s.columns.map(field=>field.name));
        else if(!f.wideEditable){s.rows=s.page===1?[row(1),row(2)]:[row(3)];if(f.concurrent)s.rows[0][5]=val("text","");}
      } else if(op==="stage"){
        const before=args.rowIndex===null?s.draft.row:s.rows[args.rowIndex];
        s.draft={row:structuredClone(before),column:args.columnIndex,proposed:structuredClone(args.proposed),reviewId:null,sql:null,bindings:[]};s.receipt=null;
      } else if(op==="grid_stage"){
        s.batch??={reviewId:null,changes:[]};
        s.batch.reviewId=null;
        const edit=args.edit;
        if(edit.kind==="update"){
          const original=structuredClone(s.rows[edit.row]);
          let change=s.batch.changes.find(change=>change.original?.[0].value===original[0].value);
          if(!change){change={id:"row-"+original[0].value,action:"update",original,fields:[],sql:null,bindings:[]};s.batch.changes.push(change);}
          change.fields.push(edit.field);
        } else if(edit.kind==="insert"){
          s.batch.changes.push({id:"insert",action:"insert",original:null,fields:edit.fields,sql:null,bindings:[]});
        } else if(edit.kind==="delete"){
          for(const index of edit.rows) s.batch.changes.push({id:"deleted-"+index,action:"delete",original:structuredClone(s.rows[index]),fields:[],sql:null,bindings:[]});
        } else s.batch.changes=s.batch.changes.filter(change=>change.id!==edit.changeId);
        if(!s.batch.changes.length)s.batch=null;
        s.receipt=null;
      } else if(op==="review"){
        if(s.batch)s.batch.reviewId="review-"+ ++reviews;
        else {
          s.draft.reviewId="review-"+ ++reviews;s.draft.sql="UPDATE "+s.objectName+" SET exact_value = CAST(? AS DECIMAL(38,18)) WHERE id = ? …";
          s.draft.bindings=[s.draft.proposed,s.draft.row[s.keyColumn],s.draft.row[s.draft.column]];
        }
      } else if(op==="apply") {
        if(f.mode==="drop-before") throw "Unable to confirm the Apply reply.";
        if(s.batch && f.gridConflict){
          if(args.reviewId!==s.batch.reviewId)throw "Stale review.";
          f.gridConflict=false;
          const change=s.batch.changes[0],current=structuredClone(change.original);current[5]=val("text","changed elsewhere");
          s.receipt={state:"conflict",reviewId:args.reviewId,message:"Native conflict",code:null,sqlstate:null,current,observed:true,
            verification:null,verificationSession:null,affectedRows:null,changeId:change.id,observations:[]};
        } else if(s.batch){
          if(args.reviewId!==s.batch.reviewId)throw "Stale review.";
          for(const change of s.batch.changes){
            const row=s.rows.find(row=>row[0].value===change.original?.[0].value);
            if(row)for(const field of change.fields)row[field.column]=field.value;
          }
          const affectedRows=s.batch.changes.length;
          s.receipt={state:"committed",reviewId:args.reviewId,affectedRows,message:"Saved "+affectedRows+(affectedRows===1?" row.":" rows.")};
          s.batch=null;unread();
        } else {
        if(args.reviewId!==s.draft.reviewId)throw "Stale review.";
        const state=f.mode==="ok"?"committed":f.mode;
        let current=null;
        if(state==="conflict" && !f.missing) {current=structuredClone(s.draft.row);current[5]=val("text","");current[s.draft.column]=val("decimal","0.000000000000000000");}
        s.receipt={state,reviewId:args.reviewId,message:"Native "+state,code:state==="denied"?1143:null,sqlstate:state==="denied"?"42000":null,
          observed:state==="conflict",current,verification:null,verificationSession:null};
        if(state==="committed"){s.rows[0][s.draft.column]=s.draft.proposed;s.draft=null;unread();}
        }
      } else if(op==="resolve" && s.batch && s.receipt?.state==="conflict"){
        if(args.action==="rebase") {s.batch.changes[0].original=s.receipt.current;s.batch.reviewId=null;s.receipt=null;}
        else {s.batch=null;s.receipt=null;}
        unread();
      } else if(op==="resolve"){
        if(args.action==="rebase") {s.draft.row=s.receipt.current;s.draft.reviewId=null;s.draft.bindings=[];s.draft.sql=null;s.receipt=null;}
        else if(args.action==="archive") {s.draft=null;s.receipt.state="archived";}
        else {if(s.receipt?.state==="conflict")unread();s.draft=null;s.batch=null;s.receipt=null;}
      } else if(op==="verify") {
        const r=s.receipt;r.verification=f.observation;r.verificationSession="independent-read-session";r.observed=f.observation!=="unavailable";
        r.current=["missing","unavailable"].includes(f.observation)?null:structuredClone(s.draft.row);
        if(r.current && f.observation==="proposed") r.current[s.draft.column]=s.draft.proposed;
      } else if(op!=="status") throw new Error("Unhandled "+command);
      if(op!=="status") s.version++;
    }
    const reply=structuredClone(result);
    if(f.reverseReview && op==="review"){reply.rows.reverse();f.reverseReview=false;}
    if(f.corrupt===op){reply.dataId="another-tab";reply.objectName="another-table";f.corrupt=null;}
    if(f.hold===op){f.hold=null;await new Promise(resolve=>{f.release=()=>{f.release=null;resolve();};});}
    if(f.drop===op){f.drop=null;throw "The native reply was lost.";}
    return reply;
  };
}

async function numberedPager(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1100,height:700}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try {
    await openMysqlCatalogSession(page,origin,"MariaDB");await page.evaluate(tableHost);
    await page.evaluate(()=>Object.assign(window.mysqlData,{rich:true,pager:true,holdCount:true}));
    await button("Browse objects").click();await button("Open data for fixture_type_samples").click();
    const pager=page.getByRole("group",{name:"Table pagination",exact:true});
    const number=pager.getByRole("textbox",{name:"Page number",exact:true});
    // Last reads from the end without a count.
    assert.ok(await button("Last row page").isEnabled());
    await number.fill("2");await number.press("Enter");
    await pager.getByText("101–200",{exact:true}).waitFor();
    await button("Count matching rows").click();await button("Cancel count").press("Enter");
    await button("Count matching rows").waitFor();
    assert.ok(await number.evaluate(element=>element===document.activeElement),"Focus should move from Cancel count to Page number");
    assert.ok(await button("Last row page").isEnabled());
    await page.evaluate(()=>{ window.mysqlData.countError=true; });
    await button("Count matching rows").press("Enter");
    await page.getByText("Count timed out.",{exact:true}).waitFor();
    assert.ok(await button("Count matching rows").evaluate(element=>element===document.activeElement),"A failed count should keep the retry button focused");
    await button("Count matching rows").press("Enter");await pager.getByText("101–200 of 205",{exact:true}).waitFor();
    assert.ok(await number.evaluate(element=>element===document.activeElement),"Focus should move from Count matching rows to Page number");
    await button("Last row page").click();await pager.getByText("201–205 of 205",{exact:true}).waitFor();
    await button("First row page").click();await pager.getByText("1–100 of 205",{exact:true}).waitFor();
    await number.fill("4");await button("Go to page").click();
    await pager.getByRole("alert").getByText("That page is past the counted rows.").waitFor();
    await button("Refresh rows").click();await button("Count matching rows").waitFor();
    await page.evaluate(()=>{ window.mysqlData.holdCount=true; });
    await button("Count matching rows").press("Enter");await button("Counting rows…").waitFor();
    await page.waitForFunction(()=>typeof window.mysqlData.finishCount==="function");
    const inspect=button("Inspect value");
    await inspect.focus();
    await page.evaluate(()=>window.mysqlData.finishCount());
    await pager.getByText("1–100 of 205",{exact:true}).waitFor();
    assert.ok(await inspect.evaluate(element=>element===document.activeElement),"Completing a count should respect focus moved outside the pager");
    assert.deepEqual(await page.evaluate(()=>window.mysqlData.calls.filter(c=>c.args.direction?.seek).map(c=>c.args.direction.seek)),[100]);
    // Without a count, Last shows the final rows and Previous continues from them.
    await button("Refresh rows").click();await button("Count matching rows").waitFor();
    await button("Last row page").click();await pager.getByText("Last 5 rows",{exact:true}).waitFor();
    assert.ok(await button("Last row page").isDisabled() && await button("Next row page").isDisabled());
    await button("Previous row page").click();await pager.getByText("100 rows on this page",{exact:true}).waitFor();
    assert.ok(await button("Next row page").isEnabled());
    // Go to a key value; the typed text is parsed for the key column's type.
    const key=pager.getByRole("textbox",{name:"Go to id",exact:true});
    await key.fill("x");await button("Go to key value").click();
    await page.getByText("Enter a valid value for id.",{exact:true}).waitFor();
    await key.fill("50");await button("Go to key value").click();
    await page.getByRole("gridcell",{name:/^id, row 1, 50$/}).waitFor();
    // A page reached by key has no known position: the page number is empty.
    assert.equal(await pager.getByRole("textbox",{name:"Page number",exact:true}).inputValue(),"");
    const calls=await page.evaluate(()=>window.mysqlData.calls.filter(c=>c.op==="page").map(c=>c.args));
    assert.ok(calls.some(c=>c.direction==="last") && calls.some(c=>c.direction.go_to_key?.[0]?.value==="50"));
    assert.ok(calls.filter(c=>!c.direction.count && !c.direction.cancel_count).every(c=>typeof c.readToken==="string"),
      "every page read carries a cancellable token");
    // A read past its time budget offers Keep waiting and Cancel; Cancel stops it with its own token.
    await page.evaluate(()=>{ window.mysqlData.holdRead=true; });
    await button("Next row page").click();
    const timer=pager.getByRole("timer");
    await timer.waitFor({timeout:10_000});
    assert.match(await timer.textContent(),/^Reading rows… \d+ s$/);
    await pager.getByRole("button",{name:"Keep waiting",exact:true}).click();
    await timer.waitFor({state:"hidden"});
    await timer.waitFor({timeout:10_000});
    await pager.getByRole("button",{name:"Cancel",exact:true}).click();
    await page.getByText("The read was cancelled.",{exact:true}).waitFor();
    await timer.waitFor({state:"hidden"});
    const held=await page.evaluate(()=>window.mysqlData.calls.filter(c=>c.op==="page").map(c=>c.args));
    const cancel=held.findLast(c=>c.direction.cancel_count);
    assert.equal(cancel.direction.cancel_count,held.findLast(c=>c.direction==="next").readToken);
    await page.getByRole("gridcell",{name:/^id, row 1, 50$/}).waitFor();
  } finally {await page.close();}
}

async function unreadOpen(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1100,height:700}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try {
    await openMysqlCatalogSession(page,origin,"MySQL");await page.evaluate(tableHost);
    await page.evaluate(()=>Object.assign(window.mysqlData,{rich:true,pager:true,unread:true,holdRead:true}));
    await button("Browse objects").click();await button("Inspect table fixture_type_samples").click();await button("Open Table Data").click();
    // The tab opens without rows and reads them through the pager, with a read token.
    const pager=page.getByRole("group",{name:"Table pagination",exact:true});
    const timer=pager.getByRole("timer");
    await timer.waitFor({timeout:10_000});
    assert.match(await timer.textContent(),/^Reading rows… \d+ s$/);
    assert.ok(await button("Close Table Data").isDisabled(),"a tab with a read running cannot be closed");
    await pager.getByRole("button",{name:"Cancel",exact:true}).click();
    await page.getByText("The read was cancelled.",{exact:true}).waitFor();
    await timer.waitFor({state:"hidden"});
    assert.ok(await button("Close Table Data").isEnabled(),"the tab can be closed once the read ended");
    const reads=()=>page.evaluate(()=>window.mysqlData.calls.filter(c=>c.op==="page").map(c=>c.args));
    const first=await reads();
    const read=first.find(c=>c.direction==="refresh");
    assert.equal(typeof read.readToken,"string","the first read carries a read token");
    assert.equal(first.find(c=>c.direction.cancel_count)?.direction.cancel_count,read.readToken);
    // A cancelled first read is not repeated by itself; Refresh rows reads the rows.
    await page.waitForTimeout(300);
    assert.equal((await reads()).filter(c=>c.direction==="refresh").length,1);
    await button("Refresh rows").click();
    await page.getByRole("gridcell",{name:/^id, row 1, 1$/}).waitFor();
    assert.equal(await page.getByText("The read was cancelled.",{exact:true}).count(),0);
    assert.ok((await reads()).filter(c=>c.direction==="refresh").every(c=>typeof c.readToken==="string"));
  } finally {await page.close();}
}

async function wideColumns(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try {
    await openMysqlCatalogSession(page,origin,"MariaDB","ds_table_writer");
    await page.evaluate(tableHost);
    await page.evaluate(()=>Object.assign(window.mysqlData,{rich:true,wide:true}));
    await button("Browse objects").click();
    await button("Inspect table fixture_type_samples").click();
    await button("Open Table Data").click();
    await button("Columns (384 of 386)").click();
    const dialog=page.getByRole("dialog",{name:"Choose columns",exact:true});
    assert.ok(await dialog.getByRole("checkbox",{name:"id",exact:true}).isDisabled());
    await dialog.getByRole("button",{name:"Clear selection",exact:true}).click();
    await dialog.getByRole("searchbox",{name:"Search columns",exact:true}).fill("c385");
    await dialog.getByRole("checkbox",{name:"c385",exact:true}).check();
    await dialog.getByRole("button",{name:"Apply columns",exact:true}).click();
    await button("Columns (2 of 386)").waitFor();
    await page.getByRole("gridcell",{name:/^c385, row 1, .*9007199254740993/}).waitFor();
    assert.ok(await button("Edit value").isDisabled());
    assert.deepEqual(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="page").at(-1).args.columns),["id","c385"]);
  } finally {await page.close();}
}

async function wideEditableColumns(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try {
    await openMysqlCatalogSession(page,origin,"MariaDB","ds_table_writer","production");
    await page.evaluate(tableHost);
    await page.evaluate(()=>Object.assign(window.mysqlData,{rich:true,wideEditable:true}));
    await button("Browse objects").click();
    await button("Inspect table fixture_type_samples").click();
    await button("Open Table Data").click();
    const key=page.getByRole("gridcell",{name:"id, row 1, 1",exact:true});
    const before=await key.boundingBox();
    assert(before);
    const jump=page.getByLabel("Jump to column",{exact:true});
    await jump.fill("field_299");await button("Go").click();
    const late=page.getByRole("gridcell",{name:"field_299, row 1, 300",exact:true});
    await late.waitFor();
    assert.equal(await key.getAttribute("data-pinned"),"true");
    const after=await key.boundingBox();
    assert(after && Math.abs(before.x-after.x)<=2,"Primary key moved while jumping across the column window");
    assert.equal(await page.getByRole("grid",{name:"Table data rows"}).getAttribute("aria-colcount"),"301");
    const width=page.getByRole("separator",{name:"Resize field_299",exact:true});
    const startingWidth=Number(await width.getAttribute("aria-valuenow"));
    await width.press("ArrowRight");
    assert.equal(Number(await width.getAttribute("aria-valuenow")),startingWidth+16);
    await button("Column actions for field_299").click();
    await page.getByRole("menuitem",{name:"Pin column",exact:true}).click();
    assert.equal(await late.getAttribute("data-pinned"),"true");
    await late.dblclick();const input=page.getByRole("textbox",{name:"Value for field_299",exact:true});
    await input.fill("9007199254740993");
    await input.focus();await page.keyboard.press(process.platform==="darwin"?"Meta+s":"Control+s");
    const review=page.getByRole("dialog",{name:"Review staged changes",exact:true});
    await review.getByText("9007199254740993",{exact:true}).waitFor();
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="apply").length),0);
    assert.deepEqual(await page.evaluate(()=>window.mysqlData.calls.find(call=>call.op==="grid_stage").args.edit.field),
      {column:299,value:{kind:"int64",value:"9007199254740993"}});
    await review.getByRole("button",{name:"Save 1 row",exact:true}).click();
    await page.getByRole("gridcell",{name:"field_299, row 1, 9007199254740993",exact:true}).waitFor();
    await button("Insert row").click();
    const insert=page.getByRole("dialog",{name:"Insert row",exact:true});
    const find=insert.getByRole("searchbox",{name:"Find an insert field",exact:true});
    await find.fill("field_299");
    await find.press("Enter");
    const lateField=insert.getByRole("textbox",{name:"field_299 value",exact:true});
    assert(await lateField.evaluate(input=>input===document.activeElement));
    await lateField.fill("9007199254740993");
    await insert.getByRole("button",{name:/^Set /}).click();
    await find.clear();
    assert.equal(await insert.getByRole("textbox",{name:"field_299 value",exact:true}).inputValue(),"9007199254740993");
    await insert.getByRole("button",{name:"Review insert",exact:true}).click();
    await insert.getByText("Enter a value for id.",{exact:true}).waitFor();
    await insert.getByRole("button",{name:"Cancel",exact:true}).click();
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.args.edit?.kind==="insert").length),0);
  } finally {await page.close();}
}

async function gridBatch(browser,origin,watch,family) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  const cell=(column,row)=>page.getByRole("gridcell",{name:new RegExp("^"+column+", row "+row+",")});
  try {
    await page.addInitScript(closeReviewHost);
    await openMysqlCatalogSession(page,origin,family,"ds_table_writer");
    await page.evaluate(tableHost);
    await page.evaluate(()=>window.mysqlData.rich=true);
    await button("Browse objects").click();await button("Inspect table fixture_type_samples").click();await button("Open Table Data").click();
    await cell("exact_value",1).waitFor();
    await page.setViewportSize({width:760,height:500});
    await assertVisibleRows(page.locator(".mt-grid-clip:visible"),{minimum:2});
    assert.equal(await page.getByRole("region",{name:"Staged changes"}).count(),0);
    await page.setViewportSize({width:1440,height:900});
    const count=op=>page.evaluate(op=>window.mysqlData.calls.filter(call=>call.op===op).length,op);
    const size=page.getByRole("combobox",{name:"Rows per page",exact:true});
    assert.equal(await size.inputValue(),"100");
    await size.selectOption("500");
    await page.waitForFunction(()=>window.mysqlData.calls.some(call=>call.args.query?.limit===500));
    const connectionTab=page.getByRole("tab",{name:"Connection",exact:true});
    const firstKey=page.getByRole("gridcell",{name:"id, row 1, 1",exact:true});
    await page.evaluate(()=>window.mysqlData.hold="page");
    await firstKey.press("PageDown");
    await page.waitForFunction(()=>typeof window.mysqlData.release==="function");
    await connectionTab.focus();
    await page.evaluate(()=>window.mysqlData.release());
    const nextKey=page.getByRole("gridcell",{name:"id, row 1, 3",exact:true});
    await nextKey.waitFor();
    assert(await connectionTab.evaluate(tab=>tab===document.activeElement));
    await nextKey.press("PageUp");
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="id, row 1, 1");
    await cell("local_time",1).press("F2");
    const timestamp=page.getByRole("textbox",{name:"Value for local_time",exact:true});
    const timePicker=page.getByLabel("Value for local_time time picker",{exact:true}).filter({visible:true});
    await timestamp.fill("2026-01-18");
    await timePicker.fill("12:14");
    assert.equal(await timestamp.inputValue(),"2026-01-18 12:14:00");
    await timestamp.fill("2024-11-03 01:30:00.123456");
    await timePicker.fill("12:14");
    assert.equal(await timestamp.inputValue(),"2024-11-03 12:14:00.123456");
    await page.getByLabel("Value for local_time date picker",{exact:true}).filter({visible:true}).fill("2026-01-18");
    assert.equal(await timestamp.inputValue(),"2026-01-18 12:14:00.123456");
    await timestamp.fill("2026-12-05 01:02:03.123456");
    await timestamp.press("Enter");
    await timestamp.press("Tab");
    assert.equal(await count("grid_stage"),0);
    assert.equal(await count("apply"),0);
    assert(await button("Refresh rows").isDisabled());
    // The open editor names its table, column and row key. Paging and filtering wait for it.
    const workspace=page.locator(".mt-workspace:visible");
    assert.equal(await workspace.locator("h1").innerText(),"fixture_type_samples");
    await workspace.getByRole("region",{name:"local_time",exact:true}).getByText("id = 1",{exact:true}).waitFor();
    for(const control of [button("Filter"),button("Next row page"),page.getByRole("combobox",{name:"Rows per page",exact:true})])
      assert(await control.isDisabled());
    const dataTab=page.getByRole("tab",{name:"Table Data",exact:true});
    await page.getByRole("tab",{name:"Connection",exact:true}).click();
    await dataTab.click();
    assert.equal(await timestamp.inputValue(),"2026-12-05 01:02:03.123456");
    // Window close and Disconnect ask before discarding the open cell.
    await page.waitForFunction(()=>window.closeReview.pending()===true);
    await page.evaluate(()=>window.closeReview.trigger({ticket:"mysql-cell",quit:false,windows:1}));
    await page.getByRole("dialog",{name:"Close this window?",exact:true}).getByRole("button",{name:"Keep editing",exact:true}).click();
    assert.deepEqual(await page.evaluate(()=>window.closeReview.decisions()),[{ticket:"mysql-cell",discard:false}]);
    await page.getByRole("tab",{name:"Connection",exact:true}).click();await button("Connection profile").click();await button("Disconnect").click();
    await page.getByRole("dialog",{name:"Disconnect this session?",exact:true}).getByRole("button",{name:"Keep editing",exact:true}).click();
    await button("Close connection setup").click();await dataTab.click();
    assert.equal(await timestamp.inputValue(),"2026-12-05 01:02:03.123456");
    assert.equal(await count("grid_stage"),0);
    await button("Save cell").click();
    await page.getByText("Saved 1 row.",{exact:true}).waitFor();
    assert.equal(await count("apply"),1);
    await page.waitForFunction(()=>window.closeReview.pending()===false);
    // Save cell sent one update bound to the page version and row; the native change kept the original row.
    const saved=await page.evaluate(()=>window.mysqlData.calls.find(call=>call.op==="grid_stage").args);
    assert.deepEqual([saved.edit.kind,saved.edit.row,saved.edit.field.column],["update",0,4]);
    assert.equal(typeof saved.version,"number");
    // Escape closes the editor without staging anything.
    await cell("notes",2).press("F2");
    const discarded=page.getByRole("textbox",{name:"Value for notes",exact:true});
    await discarded.fill("not saved");await discarded.press("Escape");await discarded.waitFor({state:"hidden"});
    assert.equal(await count("grid_stage"),1);
    assert.equal(await page.getByRole("region",{name:"Staged changes"}).count(),0);

    await cell("notes",2).dblclick();
    const text=page.getByRole("textbox",{name:"Value for notes",exact:true});
    await text.fill("line 1\nline 2");
    await dataTab.focus();
    await page.keyboard.press("Control+s");
    await text.focus();
    for(const modifiers of [{shiftKey:true},{altKey:true},{metaKey:true},{repeat:true},{isComposing:true}]){
      await text.dispatchEvent("keydown",{key:"s",ctrlKey:true,...modifiers});
    }
    await page.evaluate(()=>Object.defineProperty(document,"hasFocus",{value:()=>false,configurable:true}));
    try {
      await text.dispatchEvent("keydown",{key:"Enter",ctrlKey:true});
    } finally {
      await page.evaluate(()=>delete document.hasFocus);
    }
    assert.equal(await count("grid_stage"),1);
    assert.equal(await count("apply"),1);
    await page.evaluate(()=>window.mysqlData.drop="apply");
    await text.focus();await page.keyboard.press(process.platform==="darwin"?"Meta+s":"Control+s");
    await button("Check change status").click();
    await page.getByText("Saved 1 row.",{exact:true}).waitFor();
    assert.equal(await count("apply"),2);
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="grid_stage").at(-1).args.edit.field.value.value),"line 1\nline 2");

    await cell("notes",1).click();
    await button("Delete row").click();
    const deletion=page.getByRole("dialog",{name:"Stage row deletion?",exact:true});
    await deletion.getByText("datastratum_fixture.fixture_type_samples · id = 1",{exact:true}).waitFor();
    await deletion.getByRole("button",{name:"Cancel",exact:true}).click();
    await page.getByRole("checkbox",{name:"Select current page",exact:true}).check();
    await button("Delete selected (2)").click();
    await button("Stage deletion").click();
    await page.getByRole("gridcell",{name:"id, row 1, 1, staged for deletion",exact:true}).waitFor();
    await page.getByRole("gridcell",{name:"id, row 2, 2, staged for deletion",exact:true}).waitFor();
    await button("Review changes").click();
    const review=page.getByRole("dialog",{name:"Review staged changes"});
    await review.getByRole("button",{name:"Save 2 rows"}).waitFor();
    assert.equal(await count("apply"),2);
    await review.getByRole("button",{name:"Back to data"}).click();
    await button("Discard changes").click();

    await cell("notes",2).dblclick();
    await text.fill("retain the verified capture");
    await page.evaluate(()=>Object.assign(window.mysqlData,{hold:"review",reverseReview:true}));
    await button("Save cell").click();
    await page.waitForFunction(()=>typeof window.mysqlData.release==="function");
    await page.getByRole("tab",{name:"Connection",exact:true}).click();
    await page.evaluate(()=>window.mysqlData.release());
    await dataTab.click();
    await button("Review changes").waitFor();
    // The review returned the rows in a different order. Only the same typed key carries the edit.
    await page.getByRole("gridcell",{name:"id, row 1, 2",exact:true}).waitFor();
    assert.match(await cell("notes",1).getAttribute("aria-label"),/, staged retain the verified capture$/);
    assert.doesNotMatch(await cell("notes",2).getAttribute("aria-label"),/, staged /);
    assert.equal(await count("apply"),2);
    await button("Discard change").click();
    await firstKey.waitFor();
    assert.equal(await page.locator('[role="gridcell"][aria-label*=", staged "]').count(),0);

    const beforeInsert=await count("apply");
    const insert=page.getByRole("dialog",{name:"Insert row",exact:true});
    await button("Insert row").click();
    await insert.getByRole("textbox",{name:"id value",exact:true}).fill("10");
    await insert.getByRole("textbox",{name:"unsigned_value value",exact:true}).fill("18446744073709551615");
    await insert.getByRole("textbox",{name:"exact_value value",exact:true}).fill("12345678901234567890.123456789012345679");
    await insert.getByRole("textbox",{name:"local_time value",exact:true}).fill("2026-12-10 16:45:01.123456");
    const notes=insert.getByRole("group",{name:"Input mode for notes",exact:true});
    await notes.getByRole("button",{name:"SQL NULL",exact:true}).click();
    await notes.getByRole("button",{name:"Empty text",exact:true}).click();
    await insert.getByRole("button",{name:"Review insert",exact:true}).click();
    await review.getByRole("button",{name:"Save 1 row",exact:true}).waitFor();
    assert.deepEqual(await page.evaluate(()=>window.mysqlData.calls.findLast(call=>call.args.edit?.kind==="insert").args.edit.fields),[
      {column:0,value:{kind:"int64",value:"10"}},
      {column:1,value:{kind:"uint64",value:"18446744073709551615"}},
      {column:2,value:{kind:"decimal",value:"12345678901234567890.123456789012345679"}},
      {column:4,value:{kind:"temporal",value:"2026-12-10 16:45:01.123456"}},
      {column:5,value:{kind:"text",value:""}},
    ]);
    assert.equal(await count("apply"),beforeInsert);
    await review.getByRole("button",{name:"Back to data",exact:true}).click();
    await button("Discard change").click();

    // Another writer changed the row: Save cell compares original, current and proposed values instead of overwriting.
    const beforeConflict=await count("apply");
    await page.evaluate(()=>window.mysqlData.gridConflict=true);
    await cell("notes",2).dblclick();await text.fill("conflicting proposal");await button("Save cell").click();
    const conflict=page.getByRole("dialog",{name:"Row conflict",exact:true});
    const compared=conflict.getByRole("table",{name:"Compared row values",exact:true}).getByRole("row").filter({hasText:"conflicting proposal"});
    assert.match(await compared.innerText(),/^notes\s+line 1\nline 2\s+changed elsewhere\s+conflicting proposal$/);
    assert.equal(await count("apply"),beforeConflict+1);
    await conflict.getByRole("button",{name:"Use current row as base",exact:true}).click();
    await button("Review changes").click();
    await review.getByRole("button",{name:"Save 1 row",exact:true}).click();
    await page.getByText("Saved 1 row.",{exact:true}).waitFor();
    assert.equal(await count("apply"),beforeConflict+2);
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="resolve").at(-1).args.action),"rebase");

    await button("Filter").click();
    await button("Filter column 1").click();
    const columnSearch=page.getByRole("combobox",{name:"Search filter column 1",exact:true});
    await columnSearch.fill("notes");await columnSearch.press("Enter");
    await page.getByRole("combobox",{name:"Filter operator 1"}).selectOption("contains");
    await page.getByRole("textbox",{name:"Filter value 1"}).fill("%_");
    await button("Apply filter").click();
    await page.waitForFunction(()=>window.mysqlData.calls.some(call=>call.args.query?.filters[0]?.operator==="contains"));
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.find(call=>call.args.query?.filters[0]?.operator==="contains").args.query.filters[0].value.value),"%_");
    await button("Close Table Data").click();
    await page.getByRole("tab",{name:"Database catalog",exact:true}).click();
    await button("Open Table Data").click();
    await page.waitForFunction(()=>document.querySelector(".table-data-pager select")?.value==="500");
  } finally {await page.close();}
}

async function exercise(browser,origin,watch,family,capture) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const original="12345678901234567890.123456789012345678", proposed="12345678901234567890.123456789012345679";
  const button=name=>page.getByRole("button",{name,exact:true}), dialog=name=>page.getByRole("dialog",{name,exact:true});
  const tab=name=>page.getByRole("tab",{name,exact:true}), count=op=>page.evaluate(op=>window.mysqlData.calls.filter(c=>c.op===op).length,op);
  const cell=(c,r,value)=>page.getByRole("gridcell",{name:c+", row "+r+", "+value,exact:true});
  const change=settings=>page.evaluate(settings=>Object.assign(window.mysqlData,settings),settings);
  async function stage() {
    await cell("exact_value",1,original).press("F2");
    const input=page.getByRole("textbox",{name:"Edit exact_value",exact:true});
    for(const v of ["1e-18","123456789012345678901","0.1234567890123456789",original]){
      await input.fill(v);assert.ok(await button("Stage").isDisabled());
    }
    await input.fill(proposed);await input.press("Enter");await button("Save change").waitFor();
    await page.waitForFunction(()=>document.querySelectorAll("dialog[open]").length===0);
  }
  async function review(before=original) {
    await button("Save change").click(); const sheet=dialog("Review staged change");
    await sheet.waitFor(); await sheet.locator("dl").getByText(before,{exact:true}).waitFor();await sheet.locator("dl").getByText(proposed,{exact:true}).waitFor();
    await sheet.getByText("Comparison and bound values",{exact:true}).click();assert.equal(await sheet.locator("ol li").count(),3);
    assert.ok((await sheet.locator("pre").innerText()).includes("DECIMAL(38,18)"));
  }
  try {
    await openMysqlCatalogSession(page,origin,family,"ds_table_writer");await page.evaluate(tableHost);
    await button("Browse objects").click();await button("Inspect table fixture_type_samples").click();
    await button("Open Table Data").waitFor();assert.equal(await count("open"),0);await button("Open Table Data").click();
    await tab("Table Data").waitFor();
    await cell("unsigned_value",1,"18446744073709551615").waitFor();await cell("binary_value",1,"0x00FFAB").waitFor();
    await cell("local_time",2,"2024-11-03 01:30:00.123456").waitFor();await cell("binary_value",2,"0 bytes").waitFor();
    await cell("notes",1,"NULL").waitFor();await cell("notes",2,"Empty string").waitFor();
    await assertColumnLookup(page, "notes");
    // Escape leaves the original untouched and submits no stage. Enter stages a typed value without applying it.
    await cell("notes",2,"Empty string").dblclick();
    const text=page.getByRole("textbox",{name:"Edit notes",exact:true});
    await text.fill("cancelled");await text.press("Escape");assert.equal(await count("stage"),0);
    // Tab from the SQL NULL checkbox stages and moves on, like Tab in the value field.
    await cell("notes",2,"Empty string").press("F2");const nullBox=page.getByRole("checkbox",{name:"SQL NULL"});
    await nullBox.check();await nullBox.press("Tab");await page.getByRole("gridcell",{name:/notes, row 2, Empty string, staged NULL/}).waitFor();
    assert.equal(await count("apply"),0);await button("Discard").click();
    await page.getByText("No staged changes.",{exact:true}).waitFor();
    await cell("exact_value",1,original).press("Enter");await dialog("Inspect value").getByText(original,{exact:true}).waitFor();await button("Done").click();
    await stage();assert.equal(await count("apply"),0);
    await tab("Database catalog").click();await button("Open Table Data").click();await button("Edit draft").waitFor();assert.equal(await count("open"),1);
    await button("Close Table Data").click();await dialog("Close Table Data?").getByRole("button",{name:"Keep editing"}).click();
    await button("Next row page").click();await page.getByRole("group",{name:"1 row · Page 2",exact:true}).waitFor();assert.ok(await button("Edit draft").isDisabled());
    await button("Previous row page").click(); await cell("id",1,"1").waitFor();await change({concurrent:true});
    await button("Refresh rows").click();await cell("notes",1,"Empty string").waitFor();
    assert.equal(await count("apply"),0);
    if(capture)await page.screenshot({path:capture+"/mysql-table-workspace-desktop.png"});
    for(const [width,height] of [[1280,800],[1024,768],[850,650],[650,760],[480,700],[390,844],[360,640]]){
      await page.setViewportSize({width,height});
      assert.ok(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1 && document.querySelector(".workspace-main").scrollWidth<=document.querySelector(".workspace-main").clientWidth+1),"Workbench fits "+width);
      if(width<=650) {
        await button("id = 2").click();await button("notes, row 2, Empty string").click();await button("Inspect value").click();
        await dialog("Inspect value").getByText("Empty string",{exact:true}).waitFor();await button("Done").click();
        await button("id = 1").click();if(capture && width===390)await page.screenshot({path:capture+"/mysql-table-workspace-compact.png"});
      }
    }
    await page.setViewportSize({width:1440,height:900});
    await change({mode:"conflict"});await review();assert.equal(await count("apply"),0);await button("Save 1 change").click();
    const conflict=dialog("Row conflict");await conflict.getByRole("table",{name:"Original and current row"}).waitFor();
    const note=conflict.getByRole("row").filter({has:page.getByRole("rowheader",{name:"notes"})});assert.match(await note.innerText(),/NULL\s+Empty string/);
    await button("Use current value as base").click();await button("Save change").click();await button("Save 1 change").waitFor();await change({mode:"ok"});
    await button("Save 1 change").click();await page.getByText("Change committed",{exact:true}).waitFor();await cell("exact_value",1,proposed).waitFor();
    assert.ok(await page.evaluate(()=>window.mysqlData.rereads>=1),"the rows after a save are read again with a read token");
    assert.equal(await count("apply"),2);
    if(family==="MariaDB") {
      await change({mode:"denied",concurrent:false});await button("Refresh rows").click();await stage();await review();
      await button("Save 1 change").click();await dialog("Update denied").getByText("1143 · SQLSTATE 42000",{exact:true}).waitFor();
      await button("Discard draft").click();assert.equal(await count("apply"),3);
      await change({mode:"conflict",missing:true});await stage();await review();await button("Save 1 change").click();
      await dialog("Row conflict").getByText("The row no longer exists.",{exact:true}).waitFor();assert.equal(await button("Use current value as base").count(),0);
      await button("Keep database values").click();
      return;
    }
    await change({concurrent:false}); await button("Refresh rows").click();await cell("exact_value",1,original).waitFor();
    await stage();await review();await change({mode:"outcome_unknown",drop:"apply"});await button("Save 1 change").click();
    await button("Check change status").click();await dialog("Commit outcome unknown").waitFor();
    const previous=await count("apply");
    for(const [observation,text] of [["original","The current field matches the original value."],["different","The current field differs from the original and proposed values."],
      ["missing","The row was absent on the fresh session."],["unavailable","Verification unavailable."],["proposed","The current field matches the proposed value."]]){
      await change({observation});await button("Verify on fresh session").click();await dialog("Commit outcome unknown").getByText(text,{exact:true}).waitFor();
      assert.equal(await count("apply"),previous);
    }
    await button("Archive checked change").click();await button("Open fresh Table Data").click();
    await page.getByRole("tabpanel",{name:"Table Data 2 · fixture_type_samples"}).waitFor();
    await stage();await review();await change({mode:"drop-before"});await button("Save 1 change").click();await button("Check change status").click();
    assert.ok(await button("Save change").isDisabled());
    const sent=await count("apply");await button("Check change status").click();assert.equal(await count("apply"),sent);
    await button("Discard reviewed change").click();await page.locator(".mt-workspace:visible").getByText("No staged changes.",{exact:true}).waitFor();
    assert.ok((await page.evaluate(()=>window.mysqlData.calls.filter(c=>c.op==="stage").map(c=>Object.keys(c.args).sort().join(",")))).every(keys=>keys==="columnIndex,dataId,proposed,rowIndex,source,version"));
    await change({mode:"ok",corrupt:"page"});await button("Next row page").click();await page.getByText("The returned data did not match this table and session.",{exact:true}).waitFor();await button("Check change status").click();
    await page.getByRole("group",{name:"1 row · Page 2",exact:true}).waitFor();await change({hold:"page"});await button("Refresh rows").click();
    await page.waitForFunction(()=>!!window.mysqlData.release);
    await page.evaluate(()=>{window.mysqlCatalog.retire("revised",true);window.dispatchEvent(new Event("focus"));});
    await page.locator(".mt-workspace:visible").getByText("Saved profile changed",{exact:true}).waitFor();
    await page.evaluate(()=>window.mysqlData.release());assert.equal(await page.getByRole("gridcell").count(),0);assert.ok(await button("Edit value").isDisabled());
  } finally {await page.close();}
}
async function readScopes(browser,origin,watch) {
  const page=await browser.newPage();watch(page);
  const button=name=>page.getByRole("button",{name,exact:true}),tab=name=>page.getByRole("tab",{name,exact:true});
  const set=flags=>page.evaluate(flags=>Object.assign(window.mysqlData,flags),flags);
  try {
    await openMysqlCatalogSession(page,origin,"MariaDB");await page.evaluate(tableHost);
    await button("Browse objects").click();await button("Inspect table fixture_type_samples").click();
    async function open(flags) {
      await set(flags);await button("Open Table Data").click();await tab("Table Data").waitFor();
    }
    await open({reader:true});await page.getByText("This account has SELECT access.",{exact:true}).waitFor();
    await page.getByRole("gridcell",{name:/^exact_value, row 1,/}).click();assert.ok(await button("Edit value").isDisabled());
    await set({closeError:{kind:"unconfirmed",message:"Local close unconfirmed."}});await button("Close Table Data").click();
    await page.getByText("Local close unconfirmed.",{exact:true}).waitFor();await tab("Table Data").waitFor();await button("Close Table Data").click();
    await open({reader:false,incomplete:true});await page.getByRole("gridcell",{name:"notes, row 1, Value unavailable",exact:true}).waitFor();
    await page.getByRole("gridcell",{name:/^exact_value, row 1,/}).click();assert.ok(await button("Edit value").isEnabled());
    await page.getByRole("gridcell",{name:/^exact_value, row 2,/}).click();assert.ok(await button("Edit value").isEnabled());
    await set({closeError:{kind:"released",message:"Local session released."}});await button("Close Table Data").click();
    await page.getByText("Local session released.",{exact:true}).waitFor();assert.equal(await tab("Table Data").count(),0);
    await open({incomplete:false,sample:true,rich:true});
    await page.getByText("Best-effort paging",{exact:true}).waitFor();
    await page.getByText("This table has no declared primary key. Row changes are disabled.",{exact:true}).waitFor();
    // A keyless table can go to any page; far pages read slowly but can be cancelled.
    const pageNumber=page.getByRole("group",{name:"Table pagination",exact:true}).getByRole("textbox",{name:"Page number",exact:true});
    await page.waitForFunction(()=>document.querySelector('[aria-label="Page number"]')?.value==="1");
    for(const label of ["Edit value","Insert row","Delete row"]) assert.ok(await button(label).isDisabled());
    assert.equal(await page.getByRole("checkbox",{name:"Select current page",exact:true}).count(),0);
    assert.equal(await page.getByRole("textbox",{name:/^Go to /}).count(),0,"a keyless table offers no Go to key");
    await button("Next row page").click();
    await page.waitForFunction(()=>document.querySelector('[aria-label="Page number"]')?.value==="2");
    await button("Previous row page").click();
    await page.waitForFunction(()=>document.querySelector('[aria-label="Page number"]')?.value==="1");
    assert.equal(await pageNumber.inputValue(),"1");
    await button("Filter").click();
    await button("Filter column 1").click();
    const columnSearch=page.getByRole("combobox",{name:"Search filter column 1",exact:true});
    await columnSearch.fill("notes");await columnSearch.press("Enter");
    await page.getByRole("combobox",{name:"Filter operator 1"}).selectOption("contains");
    await page.getByRole("textbox",{name:"Filter value 1"}).fill("%_");
    await button("Apply filter").click();
    await button("Sort").click();
    await button("Sort column 1").click();
    await page.getByRole("combobox",{name:"Search sort column 1",exact:true}).fill("exact_value");
    await page.getByRole("option",{name:/^exact_value /}).click();
    await button("↓ Descending").click();
    await button("Apply sort").click();
    const query=await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="page").at(-1).args.query);
    assert.equal(query.filters[0].value.value,"%_");
    assert.equal(query.order[0].descending,true);
    await button("Close Table Data").click();await open({sample:false,rich:false,noRead:true});await page.getByText("Read denied · 1142 · SQLSTATE 42000",{exact:true}).waitFor();
    assert.equal(await page.getByRole("gridcell").count(),0);assert.ok(await button("Edit value").isDisabled());
    assert.equal(await page.locator(".mt-pager:visible").count(),0);
    await button("Close Table Data").click();
    await open({rich:true,noRead:false,closedRead:true});
    await page.getByText("Table connection lost.",{exact:true}).waitFor();
    assert.equal(await page.getByRole("group",{name:"Table pagination"}).count(),0);
    for(const action of ["Refresh rows","Sort","Filter","Insert row"]) assert.ok(await button(action).isDisabled());
    await set({closedRead:false});
    await button("Open fresh Table Data").click();
    await page.getByRole("group",{name:"Table pagination",exact:true}).waitFor();
    await page.getByRole("gridcell",{name:/^id, row 1,/}).waitFor();
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="fresh").length),1);
  } finally {await page.close();}
}
export async function verifyMysqlTable(browser,origin,watch,capture) {
  for(const family of ["MySQL","MariaDB"]) await exercise(browser,origin,watch,family,capture);
  for(const family of ["MySQL","MariaDB"]) await gridBatch(browser,origin,watch,family);
  await wideColumns(browser,origin,watch);
  await wideEditableColumns(browser,origin,watch);
  await readScopes(browser,origin,watch);
  await numberedPager(browser,origin,watch);
  await unreadOpen(browser,origin,watch);
  console.log("MySQL and MariaDB Table Data passed · catalog entry, exact cell saves, guarded review, 300-column production-labeled grid, paging preferences, conflict and independent verification");
}
