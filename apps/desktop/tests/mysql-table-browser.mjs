import assert from "node:assert/strict";
import { openMysqlCatalogSession } from "./mysql-catalog-browser.mjs";

// Native-shaped fixtures for UI decisions. Native packet, comparison and transaction behavior
// is exercised separately against both disposable databases.
function tableHost() {
  const upstream=window.__TAURI_INTERNALS__.invoke;
  const f=window.mysqlData={calls:[],docs:{},requests:{},mode:"ok",observation:"proposed"};
  const val=(kind,value)=>({kind,value}), original="12345678901234567890.123456789012345678";
  const row=(id)=>[val("int64",""+id),val("uint64",id===1?"18446744073709551615":"9007199254740993"),
    val("decimal",id===1?original:"-0.000000000000000001"),val("bytes",id===1?[0,255,171]:[]),val("temporal","2024-11-03 01:30:00.123456"),id===1?{kind:"null"}:val("text","")];
  function projectWide(s, names) {
    s.columns=names.map(name=>({name,nativeType:"bigint",editable:false,nullable:false,editKind:"int64",
      comparable:true,insertable:false,hasDefault:false,options:[]}));
    s.rows=[names.map(name=>val("int64",name==="c65"?"9007199254740993":"7"))];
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
        rows:[row(1),row(2)],page:1,hasNext:!f.sample || f.rich,hasPrevious:false,keyColumn:f.sample?null:0,readOnlyReason:f.reader?"This account has SELECT access.":f.sample?"This table has no declared primary key. Row changes are disabled.":null,
        draft:null,receipt:null,readError:null};
      if(f.rich) Object.assign(f.docs[id], {keyColumns:f.sample?[]:[0],canInsert:!f.sample,canDelete:!f.sample,batch:null,
        query:{filters:[],order:[],limit:25},
        columns:f.docs[id].columns.map((field,i)=>({...field, editable:!f.sample && field.editable, comparable:i!==3, insertable:!f.sample && i!==3, hasDefault:i!==0, options:[]}))});
      if(f.wide) {
        const s=f.docs[id];
        s.columnOptions=["id",...Array.from({length:65},(_,index)=>"c"+(index+1))];
        s.columnLimit=64;
        projectWide(s,s.columnOptions.slice(0,s.columnLimit));
      }
    }
    if(f.incomplete) f.docs[id].rows[0][5]=null;
    if(f.noRead) Object.assign(f.docs[id],{rows:[],readOnlyReason:"Read denied",readError:{kind:"denied",message:"Read denied",code:1142,sqlstate:"42000"}});
    return f.docs[id];
  }
  window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
    if(!command.startsWith("mysql_table_"))return upstream(command,args);
    const op=command.slice("mysql_table_".length);f.calls.push({op,args:structuredClone(args)});
    const s=f.docs[args.dataId];let result;
    if(op==="open") result=open(args,args.objectName);
    else if(op==="close") {
      if(f.closeError){const cause=f.closeError;f.closeError=null;if(cause.kind==="released")delete f.docs[args.dataId];throw cause;}
      delete f.docs[args.dataId];return;
    } else if(op==="fresh") result=open(args,s.objectName);
    else {
      if(args.version!==undefined && args.version!==s.version)throw {message:"Version changed."};
      result=s;
      if(op==="page") {
        if(args.query) s.query=args.query;
        s.page=args.direction==="next"?2:1;s.hasNext=s.page===1;s.hasPrevious=s.page===2;
        if(f.wide) projectWide(s,args.columns??s.columns.map(field=>field.name));
        else {s.rows=s.page===1?[row(1),row(2)]:[row(3)];if(f.concurrent)s.rows[0][5]=val("text","");}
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
        if(s.batch){
          if(args.reviewId!==s.batch.reviewId)throw "Stale review.";
          for(const change of s.batch.changes){
            const row=s.rows.find(row=>row[0].value===change.original?.[0].value);
            if(row)for(const field of change.fields)row[field.column]=field.value;
          }
          const affectedRows=s.batch.changes.length;
          s.receipt={state:"committed",reviewId:args.reviewId,affectedRows,message:"Saved "+affectedRows+" rows."};
          s.batch=null;
        } else {
        if(args.reviewId!==s.draft.reviewId)throw "Stale review.";
        const state=f.mode==="ok"?"committed":f.mode;
        let current=null;
        if(state==="conflict" && !f.missing) {current=structuredClone(s.draft.row);current[5]=val("text","");current[s.draft.column]=val("decimal","0.000000000000000000");}
        s.receipt={state,reviewId:args.reviewId,message:"Native "+state,code:state==="denied"?1143:null,sqlstate:state==="denied"?"42000":null,
          observed:state==="conflict",current,verification:null,verificationSession:null};
        if(state==="committed"){s.rows[0][s.draft.column]=s.draft.proposed;s.draft=null;}
        }
      } else if(op==="resolve"){
        if(args.action==="rebase") {s.draft.row=s.receipt.current;s.draft.reviewId=null;s.draft.bindings=[];s.draft.sql=null;s.receipt=null;}
        else if(args.action==="archive") {s.draft=null;s.receipt.state="archived";}
        else {s.draft=null;s.receipt=null;}
      } else if(op==="verify") {
        const r=s.receipt;r.verification=f.observation;r.verificationSession="independent-read-session";r.observed=f.observation!=="unavailable";
        r.current=["missing","unavailable"].includes(f.observation)?null:structuredClone(s.draft.row);
        if(r.current && f.observation==="proposed") r.current[s.draft.column]=s.draft.proposed;
      } else if(op!=="status") throw new Error("Unhandled "+command);
      if(op!=="status") s.version++;
    }
    const reply=structuredClone(result);
    if(f.corrupt===op){reply.dataId="another-tab";reply.objectName="another-table";f.corrupt=null;}
    if(f.hold===op){f.hold=null;await new Promise(resolve=>{f.release=()=>{f.release=null;resolve();};});}
    if(f.drop===op){f.drop=null;throw "The native reply was lost.";}
    return reply;
  };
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
    await button("Columns (64 of 66)").click();
    const dialog=page.getByRole("dialog",{name:"Choose columns",exact:true});
    assert.ok(await dialog.getByRole("checkbox",{name:"id",exact:true}).isDisabled());
    await dialog.getByRole("button",{name:"Clear selection",exact:true}).click();
    await dialog.getByRole("searchbox",{name:"Search columns",exact:true}).fill("c65");
    await dialog.getByRole("checkbox",{name:"c65",exact:true}).check();
    await dialog.getByRole("button",{name:"Apply columns",exact:true}).click();
    await button("Columns (2 of 66)").waitFor();
    await page.getByRole("gridcell",{name:/^c65, row 1, .*9007199254740993/}).waitFor();
    assert.ok(await button("Edit value").isDisabled());
    assert.deepEqual(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="page").at(-1).args.columns),["id","c65"]);
  } finally {await page.close();}
}

async function gridBatch(browser,origin,watch,family) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  const cell=(column,row)=>page.getByRole("gridcell",{name:new RegExp("^"+column+", row "+row+",")});
  try {
    await openMysqlCatalogSession(page,origin,family,"ds_table_writer");
    await page.evaluate(tableHost);
    await page.evaluate(()=>window.mysqlData.rich=true);
    await button("Browse objects").click();await button("Inspect table fixture_type_samples").click();await button("Open Table Data").click();
    await cell("local_time",1).press("F2");
    const timestamp=page.getByRole("textbox",{name:"Edit local_time",exact:true});
    await timestamp.fill("2026-12-05 01:02:03.123456");
    await timestamp.press("Enter");
    await page.waitForFunction(()=>document.activeElement?.getAttribute("data-cell")==="1-4");
    await cell("notes",2).dblclick();
    const text=page.getByRole("textbox",{name:"Edit notes",exact:true});
    await text.fill("line 1\nline 2");await text.press("Tab");
    await button("Save 2 rows").waitFor();
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="grid_stage").at(-1).args.edit.field.value.value),"line 1\nline 2");
    await button("Review changes").click();
    const review=page.getByRole("dialog",{name:"Review staged changes"});
    await review.getByText("2026-12-05 01:02:03.123456",{exact:true}).waitFor();
    await review.getByRole("button",{name:"Back to data"}).click();
    await page.evaluate(()=>window.mysqlData.drop="apply");
    await button("Save 2 rows").click();
    await button("Check change status").click();
    await page.getByRole("status").getByText("Saved 2 rows.",{exact:true}).waitFor();
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="apply").length),1);

    await page.getByRole("checkbox",{name:"Select current page",exact:true}).check();
    await button("Delete selected (2)").click();
    await button("Stage deletion").click();
    await page.getByRole("button",{name:"Undo deletion",exact:true}).first().click();
    await button("Save 1 row").waitFor();
    await button("Filter").click();await button("Add filter").click();
    await page.getByRole("combobox",{name:"Filter column 1"}).selectOption("5");
    await page.getByRole("combobox",{name:"Filter operator 1"}).selectOption("contains");
    await page.getByRole("textbox",{name:"Filter value 1"}).fill("%_");
    await button("Apply filter").click();
    await page.waitForFunction(()=>window.mysqlData.calls.some(call=>call.args.query?.filters[0]?.operator==="contains"));
    assert.equal(await page.evaluate(()=>window.mysqlData.calls.find(call=>call.args.query?.filters[0]?.operator==="contains").args.query.filters[0].value.value),"%_");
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
    // Escape leaves the original untouched and submits no stage. Enter stages a typed value without applying it.
    await cell("notes",2,"Empty string").dblclick();
    const text=page.getByRole("textbox",{name:"Edit notes",exact:true});
    await text.fill("cancelled");await text.press("Escape");assert.equal(await count("stage"),0);
    await cell("notes",2,"Empty string").press("F2");await page.getByRole("checkbox",{name:"SQL NULL"}).check();
    await button("Stage").click();await page.getByRole("gridcell",{name:/notes, row 2, Empty string, staged NULL/}).waitFor();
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
    await page.getByRole("group",{name:"2 rows · Page 1",exact:true}).waitFor();
    for(const label of ["Edit value","Insert row","Delete row"]) assert.ok(await button(label).isDisabled());
    assert.equal(await page.getByRole("checkbox",{name:"Select current page",exact:true}).count(),0);
    await button("Next row page").click();
    await page.getByRole("group",{name:"1 row · Page 2",exact:true}).waitFor();
    await button("Previous row page").click();
    await page.getByRole("group",{name:"2 rows · Page 1",exact:true}).waitFor();
    await button("Filter").click();await button("Add filter").click();
    await page.getByRole("combobox",{name:"Filter column 1"}).selectOption("5");
    await page.getByRole("combobox",{name:"Filter operator 1"}).selectOption("contains");
    await page.getByRole("textbox",{name:"Filter value 1"}).fill("%_");
    await button("Apply filter").click();
    await button("Sort").click();await button("Add sort column").click();
    await page.getByRole("combobox",{name:"Sort column 1"}).selectOption("2");
    await page.getByRole("combobox",{name:"Sort direction 1"}).selectOption("desc");
    await button("Apply sort").click();
    const query=await page.evaluate(()=>window.mysqlData.calls.filter(call=>call.op==="page").at(-1).args.query);
    assert.equal(query.filters[0].value.value,"%_");
    assert.equal(query.order[0].descending,true);
    await button("Close Table Data").click();await open({sample:false,rich:false,noRead:true});await page.getByText("Read denied · 1142 · SQLSTATE 42000",{exact:true}).waitFor();
    assert.equal(await page.getByRole("gridcell").count(),0);assert.ok(await button("Edit value").isDisabled());
  } finally {await page.close();}
}
export async function verifyMysqlTable(browser,origin,watch,capture) {
  for(const family of ["MySQL","MariaDB"]) await exercise(browser,origin,watch,family,capture);
  for(const family of ["MySQL","MariaDB"]) await gridBatch(browser,origin,watch,family);
  await wideColumns(browser,origin,watch);
  await readScopes(browser,origin,watch);
  console.log("MySQL and MariaDB Table Data passed · normal catalog entry, precision, stage, conflict, reviewed writes, independent verification, late replies and seven viewport sizes");
}
