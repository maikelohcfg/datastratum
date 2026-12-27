import { assertColumnLookup } from "./compact-grid-browser.mjs";
import { checkPickerFocus } from "./file-picker-browser.mjs";
import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";
import { closeReviewHost } from "../scripts/table-data-browser.mjs";

export function sourceHost() {
  window.isTauri = true;
  const state = window.duck = { current: {state:"disconnected"}, calls:[], pick:"analytics.duckdb", error:null,
    limited:false, loseOpen:false, loseClose:false, offline:false, held:null, wrongPreview:false };
  const grants = new Map();
  const grids = new Map();
  const id = () => crypto.randomUUID();
  const sql = (kind,value) => ({kind,value});
  const tables = [{tableId:id(),name:"type_samples"},{tableId:id(),name:"materialized_customers"}];
  const columns = ["id","exact_integer","amount","notes"].map((name,i) => ({name,nativeType:["INTEGER","BIGINT","DECIMAL(30,8)","VARCHAR"][i]}));
  const values = [
    [sql("int64","1"),sql("int64","9007199254740993"),sql("decimal","123456789012345.12345678"),{kind:"null"}],
    [sql("int64","2"),sql("int64","-9007199254740993"),sql("decimal","-0.00000001"),sql("text","")],
  ];
  window.__TAURI_INTERNALS__ = { async invoke(cmd,args={}) {
    state.calls.push([cmd,structuredClone(args)]);
    switch(cmd) {
      case "shell_ready": return;
      case "profiles_list": case "export_list": return [];
      case "workbench_context":
        if (state.offline) throw "Unavailable";
        return structuredClone(state.current);
      case "duckdb_source_select": {
        if (!state.pick) return null;
        if (typeof state.pick === "object") throw state.pick;
        const choice = {selectionId:id(),kind:args.kind,name:state.pick,path:"/fixture/local/" + state.pick};
        grants.set(choice.selectionId, choice);
        return structuredClone(choice);
      }
      case "duckdb_source_release": grants.delete(args.selectionId); return;
      case "duckdb_source_open": {
        const choice = grants.get(args.selectionId);
        if (!choice || state.current.state === "duckdb") throw {kind:"stale",message:"Choose this file again."};
        if (state.error) throw state.error;
        const receipt = {...choice,requestId:args.requestId,sessionId:id(),duckdbVersion:"1.4.2",
          databaseName:choice.kind === "database"?"analytics":"memory",tables:choice.kind === "database"?tables:[],tablesLimited:false};
        state.current = {state:"duckdb",receipt}; grants.delete(choice.selectionId);
        if (state.loseOpen) throw "Lost reply";
        return structuredClone(state.current);
      }
      case "duckdb_source_status": {
        if (state.offline || args.sessionId !== state.current.receipt?.sessionId) throw "Unavailable";
        const response = structuredClone(state.current);
        if (state.held === "status") await new Promise(resolve => {state.resumeStatus=resolve;});
        return response;
      }
      case "duckdb_source_preview": {
        const { receipt }=state.current;
        if (!receipt || args.sessionId !== receipt.sessionId || state.current.state !== "duckdb") throw {kind:"stale",message:"Session ended."};
        if (receipt.kind === "database" ? !tables.some(t => t.tableId===args.tableId) : args.tableId!==null) throw "Wrong table";
        const customers = args.tableId === tables[1].tableId;
        const answer={sessionId:receipt.sessionId,tableId:state.wrongPreview?"foreign-table":args.tableId,columns:customers?[{name:"region",nativeType:"VARCHAR"}]:columns,
          rows:customers?[[sql("text","north")]]:values,limited:state.limited};
        if (state.held === "preview") await new Promise(resolve => {state.resumePreview=resolve;});
        return structuredClone(answer);
      }
      case "duckdb_source_data": {
        const {receipt}=state.current;
        const command=args.command;
        if(!receipt || args.sessionId!==receipt.sessionId)throw "Wrong session";
        if(command.kind==="close"){grids.delete(args.dataId);return null;}
        if(command.kind==="cancel"){state.cancelled=command.token;state.resumePage?.();return null;}
        let grid=grids.get(args.dataId);
        if(command.kind==="open"){
          if(receipt.kind==="parquet" && command.tableId!==null)throw "Wrong relation";
          if(state.holdOpen){
            // A held open ends only when Cancel reaches it, with the host's cancelled error.
            state.holdOpen=false;state.openToken=command.token;
            await new Promise(resolve=>{state.resumePage=resolve;});
            throw {kind:"unavailable",message:"Opening Table Data was cancelled. Open the table again to retry.",nativeType:null};
          }
          grid={sessionId:receipt.sessionId,tableId:command.tableId,dataId:args.dataId,version:1,page:1,
            query:{filters:[],order:[],limit:100},
            columns:columns.map((column,number)=>({...column,number,comparable:true,nullable:true,hasDefault:false,
              generated:false,identity:false,insertable:false,updatable:false,enumOptions:null})),
            keyColumns:[],rows:values,rowIds:["row-1","row-2"],hasNext:false,hasPrevious:false,limited:false,
            estimate:"2",fromEnd:false,keyedPaging:false,
            canWrite:false,batch:{version:0,changes:[]},batchReview:null,batchReceipt:null,batchVerification:null};
          grids.set(args.dataId,grid);
        }else if(command.kind==="query" && grid?.version===command.version) {
          grid.query=command.query;grid.version++;
          grid.rows=values.filter(row=>command.query.filters.every(filter=>row[filter.column].value===filter.value?.value));
          grid.rowIds=grid.rows.map((_,index)=>"filtered-"+index);
        }else if(command.kind==="page" && grid?.version===command.version && state.holdPage) {
          // A slow read: held until Cancel reaches it, then the page is returned unchanged.
          state.pageToken=command.token;
          await new Promise(resolve=>{state.resumePage=resolve;});
          state.holdPage=false;
          if(state.cancelled!==command.token || state.lateCancel)grid.version++;
          else return {...structuredClone(grid),stopped:true};
        }else throw "Wrong grid request";
        return structuredClone(grid);
      }
      case "workbench_disconnect":
        if (args.sessionId !== state.current.receipt?.sessionId) throw "Wrong session";
        state.current = {state:"disconnected"};
        if (state.loseClose) throw "Lost reply";
        return structuredClone(state.current);
      default: throw new Error("Unexpected DuckDB command " + cmd);
    }
  }};
}

export async function verifyDuckdbSources(browser, origin, watch) {
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);
  const button = name => page.getByRole("button",{name,exact:true});
  const radio = name => page.getByRole("radio",{name,exact:true});
  const dlg=page.getByRole("dialog"), receipt=page.getByRole("region",{name:"DuckDB connection receipt"});
  const cell = label => page.getByRole("cell",{name:label,exact:true});
  const exact = "exact_integer, row 1, BIGINT · 9007199254740993";
  const set = value => page.evaluate(v=>Object.assign(window.duck,v),value);
  const calls = cmd => page.evaluate(c=>window.duck.calls.filter(([name])=>name===c).map(([,args])=>args),cmd);
  const focus = () => page.evaluate(()=>window.dispatchEvent(new Event("focus")));
  const choose = async (label,file) => {await set({pick:file});await button(label).click();};
  const start = async () => {await button("New connection").click();await button("DuckDB").click();await dlg.getByRole("heading",{name:"Open local source"}).waitFor();};
  const sizes=[[1440,900],[1100,780],[850,650],[720,520],[680,500],[390,844],[360,640]];
  try {
    await page.addInitScript(sourceHost);await page.goto(origin);await start();
    assert(await radio("DuckDB database").isChecked());
    assert(await button("Open database").isDisabled());
    assert.equal(await dlg.getByRole("textbox").count(),0);
    await choose("Choose file…","original.duckdb");await choose("Choose another…",null);
    await dlg.getByText("File selection cancelled.").waitFor();assert(await button("Open database").isEnabled());
    await page.waitForFunction(() => document.activeElement?.textContent?.trim() === "Choose another…");
    await radio("DuckDB database").press("ArrowDown");
    await button("Open Parquet").waitFor();
    assert(await radio("Parquet file").isChecked());assert(await button("Open Parquet").isDisabled());
    assert.equal((await calls("duckdb_source_release")).length,1);
    await choose("Choose file…","very-long-filename-for-compact-preview-🗄️-<local-source>.parquet");
    for (const [width,height] of sizes) {
      await page.setViewportSize({width,height});
      assert(await dlg.evaluate(n=>n.scrollWidth<=n.clientWidth+1));
      // The workspace folds Explorer on resize, one render after the dialog reflows.
      await page.waitForFunction(w => innerWidth === w && document.documentElement.scrollWidth <= w + 1, width);
      const box=await button("Open Parquet").boundingBox();
      assert(box && box.x>=0 && box.x+box.width<=width+1 && box.y+box.height<=height+1);
    }
    await set({error:{kind:"invalid",message:"Choose a valid Parquet file.",nativeType:"Invalid Input"}});
    await button("Open Parquet").click();await dlg.getByText("Invalid Parquet file",{exact:true}).waitFor();
    assert(await button("Open Parquet").isDisabled());await set({error:null,loseOpen:true});
    await choose("Choose another…","samples.parquet");await button("Open Parquet").click();
    await receipt.getByText("Selected Parquet file only").waitFor();await receipt.getByText("In-memory analytics",{exact:true}).waitFor();
    assert.equal((await calls("duckdb_source_preview")).length,0);assert.equal(await page.getByRole("combobox").count(),0);
    await button("Preview rows").click();await receipt.getByText("2 rows · 4 columns").waitFor();
    for (const [width,height] of sizes) {
      await page.setViewportSize({width,height});
      assert(await receipt.evaluate(n=>n.scrollWidth<=n.clientWidth+1));
      if(width>680) {
        await cell(exact).waitFor();
        await cell("amount, row 1, DECIMAL(30,8) · 123456789012345.12345678").waitFor();
        await cell("notes, row 1, VARCHAR · NULL").waitFor();
        await cell("notes, row 2, VARCHAR · Empty text").waitFor();
      } else {
        const compact = receipt.getByRole("region",{name:"Selected preview row"});
        await button("Row 2").click();await compact.getByText("-9007199254740993",{exact:true}).waitFor();
        await compact.getByText("Empty text",{exact:true}).waitFor();
      }
    }
    await page.setViewportSize({width:1440,height:900});
    await receipt.getByRole("button",{name:"Browse data",exact:true}).click();
    const parq=page.getByRole("tabpanel",{name:/Table Data · samples.parquet/});
    const pager=parq.getByRole("combobox",{name:"Rows per page",exact:true});
    assert.equal(await pager.inputValue(),"100");
    await pager.selectOption("1000");
    assert.equal((await calls("duckdb_source_data")).at(-1).command.query.limit,1000);
    await parq.getByRole("gridcell",{name:exact,exact:true}).waitFor();
    assert.equal(await parq.locator(".sc-target").evaluate(el=>getComputedStyle(el).display),"flex");
    await assertColumnLookup(page, "amount");
    assert.equal(await parq.getByRole("button",{name:"Insert row",exact:true}).count(),0);
    await parq.getByRole("button",{name:"Filter rows",exact:true}).click();
    await dlg.getByRole("button",{name:"Filter column 1",exact:true}).click();
    await dlg.getByRole("combobox",{name:"Search filter column 1",exact:true}).fill("amount");
    await dlg.getByRole("option",{name:/^amount /}).click();
    await dlg.getByRole("textbox",{name:"Filter value 1"}).fill("-0.00000001");
    await dlg.getByRole("button",{name:"Apply filter",exact:true}).click();
    await parq.getByRole("gridcell",{name:"amount, row 1, DECIMAL(30,8) · -0.00000001",exact:true}).waitFor();
    const query=(await calls("duckdb_source_data")).at(-1).command.query;
    assert.deepEqual(query.filters,[{column:2,operator:"eq",value:{kind:"decimal",value:"-0.00000001"}}]);
    await parq.getByText("about 2 rows",{exact:true}).waitFor();
    await set({holdPage:true,cancelled:null});
    await parq.getByRole("button",{name:"Refresh rows",exact:true}).click();
    const keepWaiting=parq.getByRole("button",{name:"Keep waiting",exact:true});
    await keepWaiting.waitFor({timeout:9000});await parq.getByRole("timer").getByText(/Reading rows… [5-9] s/).waitFor();
    await keepWaiting.click();assert.equal(await keepWaiting.count(),0);
    await keepWaiting.waitFor({timeout:9000});
    await parq.getByRole("group",{name:"Table pagination"}).getByRole("button",{name:"Cancel",exact:true}).click();
    await parq.getByText("The read was cancelled. The previous page is still shown.").waitFor();
    const cancel=(await calls("duckdb_source_data")).find(a=>a.command.kind==="cancel");
    assert.equal(cancel.command.token,await page.evaluate(()=>window.duck.pageToken));
    await parq.getByRole("gridcell",{name:"amount, row 1, DECIMAL(30,8) · -0.00000001",exact:true}).waitFor();
    // A cancel that reaches the read after it finished shows the new page without a cancel message.
    await set({holdPage:true,cancelled:null,lateCancel:true});
    await parq.getByRole("button",{name:"Refresh rows",exact:true}).click();
    await parq.getByRole("group",{name:"Table pagination"}).getByRole("button",{name:"Cancel",exact:true}).click({timeout:9000});
    await page.waitForFunction(()=>!window.duck.holdPage);
    await parq.getByRole("group",{name:"Table pagination"}).getByRole("button",{name:"Cancel",exact:true}).waitFor({state:"detached"});
    assert.equal(await parq.getByText("The read was cancelled. The previous page is still shown.").count(),0);
    await set({lateCancel:false});
    await button("Close Table Data · samples.parquet").click();
    // Opening Table Data has no time limit: after 5 s it offers Keep waiting and Cancel.
    // Cancel stops it with its own token and opens no tab; the table can be opened again.
    await set({holdOpen:true,cancelled:null});
    await receipt.getByRole("button",{name:"Browse data",exact:true}).click();
    const opening=page.getByRole("status").filter({has:page.getByRole("timer")});
    await opening.getByRole("button",{name:"Keep waiting",exact:true}).click({timeout:9000});
    await opening.getByText(/^Opening table data… [5-9] s$/).waitFor({state:"detached"});
    await opening.getByRole("button",{name:"Cancel",exact:true}).click({timeout:9000});
    await page.getByText("Opening Table Data was cancelled. Open the table again to retry.").waitFor();
    assert.match(await page.evaluate(()=>window.duck.openToken),/^[0-9a-f-]{36}$/);
    assert.equal(await page.evaluate(()=>window.duck.cancelled),await page.evaluate(()=>window.duck.openToken));
    assert.equal(await page.getByRole("tabpanel",{name:/Table Data · samples.parquet/}).count(),0);
    await receipt.getByRole("button",{name:"Browse data",exact:true}).click();
    await page.getByRole("tabpanel",{name:/Table Data · samples.parquet/}).getByRole("gridcell",{name:exact,exact:true}).waitFor();
    await button("Close Table Data · samples.parquet").click();
    await set({limited:true});await button("Refresh preview").click();await receipt.getByText(/Preview limit reached/).waitFor();
    await set({held:"status"});await focus();await page.waitForFunction(()=>typeof window.duck.resumeStatus==="function");
    assert(!await cell(exact).isVisible());
    await page.evaluate(()=>{window.duck.held=null;window.duck.resumeStatus();});await cell(exact).waitFor();
    await set({offline:true});await focus();await button("Check source session").waitFor();
    assert(!await cell(exact).isVisible());await set({offline:false,loseClose:true});await button("Check source session").click();
    await button("Disconnect").click();await page.getByText("No active connections.").waitFor();
    await start();await choose("Choose file…","analytics.duckdb");
    await set({error:{kind:"busy",message:"Close the conflicting writer.",nativeType:"IO Error"},limited:false});
    await button("Open database").click();await dlg.getByText("Database is locked").waitFor();
    assert(await button("Open database").isEnabled());await set({error:null});await button("Open database").click();
    await receipt.getByText("Selected database only").waitFor();const table=page.getByRole("combobox",{name:"Table to preview"});
    const options=await table.locator("option").evaluateAll(values=>values.map(v=>v.value));
    await set({held:"preview"});await button("Preview rows").click();await page.waitForFunction(()=>typeof window.duck.resumePreview==="function");
    await table.selectOption(options[1]);await page.evaluate(()=>{window.duck.held=null;window.duck.resumePreview();});
    assert(!await cell(exact).isVisible());await button("Preview rows").click();await cell("region, row 1, VARCHAR · north").waitFor();
    const samplesBeforeFocus = (await calls("duckdb_source_preview")).length;
    await set({held:"status",resumeStatus:null});await focus();await page.waitForFunction(()=>typeof window.duck.resumeStatus==="function");
    assert.equal(await table.inputValue(),options[1]);assert(!await cell("region, row 1, VARCHAR · north").isVisible());
    await page.evaluate(()=>{window.duck.held=null;window.duck.resumeStatus();});await cell("region, row 1, VARCHAR · north").waitFor();
    assert.equal(await table.inputValue(),options[1]);assert.equal((await calls("duckdb_source_preview")).length,samplesBeforeFocus);
    await table.selectOption(options[0]);assert(!await cell("region, row 1, VARCHAR · north").isVisible());
    await set({wrongPreview:true});await button("Preview rows").click();await receipt.getByRole("alert").waitFor();
    assert(!await cell(exact).isVisible());await set({wrongPreview:false});await button("Preview rows").click();await cell(exact).waitFor();
    await set({held:"status",resumeStatus:null});await focus();await page.waitForFunction(()=>typeof window.duck.resumeStatus==="function");
    await page.evaluate(()=>{const old=window.duck.current.receipt;window.duck.held=null;
      window.duck.current={state:"duckdb",receipt:{...old,sessionId:crypto.randomUUID(),requestId:crypto.randomUUID(),name:"reopened.duckdb",path:"/fixture/local/reopened.duckdb"}};
      window.dispatchEvent(new Event("focus"));
    });
    const newHeading = receipt.getByRole("heading",{name:"reopened.duckdb"});
    await newHeading.waitFor();await page.evaluate(async ()=>{window.duck.resumeStatus();await new Promise(requestAnimationFrame);});
    assert(await newHeading.isVisible());assert(!await cell(exact).isVisible());
    await page.evaluate(()=>{window.duck.current={...window.duck.current,state:"duckdb_closed",error:{kind:"replaced",message:"Choose the replacement again.",nativeType:null}};window.dispatchEvent(new Event("focus"));});
    await receipt.getByText("Source file changed").waitFor();assert(!await cell(exact).isVisible());assert(!await table.isVisible());
    await button("Choose file again").click();assert(await radio("DuckDB database").isChecked());
    assert(await button("Open database").isDisabled());await choose("Choose file…","new.duckdb");await page.keyboard.press("Escape");
    assert.equal(await dlg.count(),0);
    for(const args of await calls("duckdb_source_open"))assert.deepEqual(Object.keys(args).sort(),["requestId","selectionId"]);
    for(const args of await calls("duckdb_source_preview"))assert.deepEqual(Object.keys(args).sort(),["sessionId","tableId"]);
    assert.equal((await calls("profile_open")).length,0);
    assert(!await page.evaluate(()=>/\.duckdb|\.parquet/.test(JSON.stringify(localStorage)+JSON.stringify(sessionStorage))));
    console.log("DuckDB sources passed · file grants, lock retry, explicit typed previews, retired sessions, delayed replies and seven viewport sizes.");
  } finally {await page.close();}
}

export function writableHost() {
  const original=window.__TAURI_INTERNALS__.invoke;
  let snapshot;
  window.writeCalls=[];
  window.__TAURI_INTERNALS__.invoke=async (command,args={})=>{
    if(command==="duckdb_source_select"){
      const choice=await original(command,args);
      return choice && {...choice,canWrite:choice.kind==="database"};
    }
    if(command==="duckdb_source_open") {
      const result=await original(command,args);
      result.receipt.writable=!!args.writable;
      window.duck.current.receipt.writable=!!args.writable;
      return result;
    }
    if(command!=="duckdb_source_data")return original(command,args);
    window.writeCalls.push(structuredClone(args.command));
    const {kind}=args.command;
    if(kind==="open"){
      snapshot=await original(command,args);
      snapshot.canWrite=true;
      snapshot.keyColumns=[0];
      snapshot.columns=snapshot.columns.map((c,i)=>({...c,updatable:i!==0,insertable:true,identity:i===0}));
      return structuredClone(snapshot);
    }
    if(kind==="stage"){
      const staged=args.command.changes[0];
      snapshot.batch={version:snapshot.batch.version+1,changes:[{id:"change",action:"update",fields:staged.fields,original:structuredClone(snapshot.rows[0]),defaultValues:false}]};
      snapshot.batchReview=null;snapshot.batchReceipt=null;
    }
    if(kind==="review"){
      snapshot.batchReview={id:"review",version:snapshot.batch.version,tabId:args.dataId,statements:[{changeId:"change",sql:"UPDATE analytics.main.type_samples SET exact_integer = CAST(? AS BIGINT) WHERE id = CAST(? AS INTEGER)",parameters:[{label:"exact_integer",nativeType:"BIGINT",value:snapshot.batch.changes[0].fields[0].value}]}]};
    }
    if(kind==="apply" && window.duckConflict){
      // Another writer changed the captured row; nothing is written.
      window.duckConflict=false;
      const currentRow=structuredClone(snapshot.rows[0]);currentRow[1]={kind:"int64",value:"7"};
      snapshot.batchReceipt={reviewId:"review",state:"conflict",message:"The captured row changed.",affectedRows:[],auditRecorded:true,sqlstate:null,changeId:"change",currentRow,currentRead:true,currentVersion:null,originalVersion:null,matchedRows:"0"};
    }else if(kind==="apply"){
      snapshot.batchReceipt={reviewId:"review",state:"committed",message:"DuckDB committed the reviewed transaction.",affectedRows:["1"],auditRecorded:true,sqlstate:null,changeId:null,currentRow:null,currentRead:false,currentVersion:null,originalVersion:null,matchedRows:null};
      snapshot.rows[0][1].value=snapshot.batch.changes[0].fields[0].value;
      snapshot.batch.changes=[];
      snapshot.batchReview=null;
    }
    if(kind==="discard"){
      snapshot.batch={version:snapshot.batch.version+1,changes:[]};snapshot.batchReview=null;snapshot.batchReceipt=null;
    }
    snapshot.version++;
    return structuredClone(snapshot);
  };
}
export async function verifyDuckdbWritableData(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  try {
    watch(page);
    await page.addInitScript(closeReviewHost);
    await page.addInitScript({content:`(${sourceHost.toString()})();(${writableHost.toString()})();`});
    await page.goto(origin);
    const button=name=>page.getByRole("button",{name,exact:true});
    await button("New connection").click();
    await button("DuckDB").click();
    const write=page.getByRole("radio",{name:"Read and write",exact:true});
    const read=page.getByRole("radio",{name:"Read only",exact:true});
    await page.evaluate(()=>{window.duck.pick="first.duckdb";});
    await checkPickerFocus(page, () => button("Choose file…").click());
    await write.check();
    await page.evaluate(()=>{window.duck.pick=null;});
    await button("Choose another…").click();
    await page.getByText("File selection cancelled.",{exact:true}).waitFor();
    assert(await write.isChecked());
    await page.evaluate(()=>{window.duck.pick="analytics.duckdb";});
    await button("Choose another…").click();
    await page.getByText("/fixture/local/analytics.duckdb",{exact:true}).waitFor();
    assert(await read.isChecked(),"DuckDB write access followed the previous file");
    await page.getByText("File changed. Access reset to read only.").waitFor();
    assert.equal(await page.evaluate(()=>window.duck.calls.filter(([cmd])=>cmd==="duckdb_source_open").length),0);
    await button("Open database").click();
    const receipt=page.getByRole("region",{name:"DuckDB connection receipt"});
    await receipt.waitFor();
    assert.equal(await page.evaluate(()=>window.duck.current.receipt.writable),false);
    const readSession=await page.evaluate(()=>window.duck.current.receipt.sessionId);
    await button("Disconnect").click();
    await button("New connection").click();
    await button("DuckDB").click();
    await button("Choose file…").click();
    await write.check();
    await page.evaluate(()=>{window.duck.error={kind:"permission",message:"Private file required."};});
    await button("Open database").click();
    await page.getByRole("alert").getByText(/To try browsing/).waitFor();
    assert.ok(await button("Open database").isDisabled());
    await read.check();
    assert.ok(await button("Open database").isEnabled());
    assert.equal(await page.evaluate(()=>window.duck.calls.filter(([cmd])=>cmd==="duckdb_source_open").length),2);
    await button("Open database").click();
    await page.getByRole("alert").getByText("Private file required.").waitFor();
    await write.check();
    assert.equal(await page.getByText(/To try browsing/).count(),0);
    await read.check();
    assert.ok(await button("Open database").isDisabled(),"A failed read-only selection must be picked again");
    await button("Choose another…").click();
    await page.evaluate(()=>{window.duck.error={kind:"unavailable",message:"The local DuckDB activity journal is unavailable."};});
    await write.check();
    await button("Open database").click();
    await page.getByRole("alert").getByText("Choose the file again before retrying.").waitFor();
    await read.check();
    assert.ok(await button("Open database").isDisabled(),"A failed journal may have consumed the file selection");
    assert.equal(await page.evaluate(()=>window.duck.calls.filter(([cmd])=>cmd==="duckdb_source_open").length),4);
    await button("Choose another…").click();
    await page.getByRole("alert").waitFor({state:"hidden"});
    await page.evaluate(()=>{window.duck.error={kind:"replaced",message:"Choose this file again."};});
    await write.check();
    await button("Open database").click();
    await page.getByRole("alert").getByText("Source file changed").waitFor();
    await read.check();
    assert.ok(await button("Open database").isDisabled());
    await write.check();
    assert.ok(await button("Open database").isDisabled());
    await page.getByRole("alert").getByText("Source file changed").waitFor();
    await page.evaluate(()=>{window.duck.error=null;});
    await button("Choose another…").click();
    await page.getByText("File changed. Access reset to read only.").waitFor();
    assert.ok(await read.isChecked());
    await write.check();
    await button("Open database").click();
    await receipt.getByRole("button",{name:"Browse data",exact:true}).click();
    const cell=page.getByRole("gridcell",{name:"exact_integer, row 1, BIGINT · 9007199254740993",exact:true});
    await cell.waitFor();
    await page.setViewportSize({width:760,height:500});
    await assertVisibleRows(page.locator(".mt-grid-clip:visible"));
    assert.equal(await page.locator(".duck-data-workspace:visible .sc-target").evaluate(el=>getComputedStyle(el).display),"flex");
    await assertColumnLookup(page, "exact_integer");
    assert.equal(await page.getByRole("region",{name:"Staged changes"}).count(),0);
    await page.setViewportSize({width:1440,height:900});
    await cell.press("F2");
    const edit=page.getByRole("textbox",{name:"Value for exact_integer",exact:true});
    await edit.fill("9223372036854775806");
    await page.getByRole("tab",{name:"Connection",exact:true}).click();
    const dataTab=page.getByRole("tab",{name:/^Table Data · /});
    await dataTab.click();
    assert.equal(await edit.inputValue(),"9223372036854775806");
    assert.ok(await button("Refresh rows").isDisabled());
    // The open editor names its table, column and row key. Paging and filtering wait for it.
    const data=page.locator(".duck-data-workspace:visible");
    assert.equal(await data.locator("h1").innerText(),"type_samples");
    await data.getByRole("region",{name:"exact_integer",exact:true}).getByText("id = 1",{exact:true}).waitFor();
    for(const control of [button("Filter rows"),page.getByRole("combobox",{name:"Rows per page",exact:true}),page.getByRole("textbox",{name:"Page number",exact:true})])
      assert.ok(await control.isDisabled());
    await page.getByRole("button",{name:/^Close Table Data · /}).click();
    await page.getByRole("dialog",{name:"Close Table Data?"}).getByRole("button",{name:"Keep editing"}).click();
    // Window close and Disconnect ask before discarding the open cell.
    await page.waitForFunction(()=>window.closeReview.pending()===true);
    await page.evaluate(()=>window.closeReview.trigger({ticket:"duckdb-cell",quit:false,windows:1}));
    await page.getByRole("dialog",{name:"Close this window?",exact:true}).getByRole("button",{name:"Keep editing",exact:true}).click();
    assert.deepEqual(await page.evaluate(()=>window.closeReview.decisions()),[{ticket:"duckdb-cell",discard:false}]);
    await page.getByRole("tab",{name:"Connection",exact:true}).click();await button("Disconnect").click();
    await page.getByRole("dialog",{name:"Disconnect this source?",exact:true}).getByRole("button",{name:"Keep editing",exact:true}).click();
    await dataTab.click();
    assert.equal(await edit.inputValue(),"9223372036854775806");
    assert.deepEqual(await page.evaluate(()=>window.duck.calls.filter(([name])=>name==="workbench_disconnect")
      .map(([,args])=>args.sessionId)),[readSession]);
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="stage").length,0);
    await edit.press("Enter");
    await edit.press("Tab");
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="stage").length,0);
    await edit.focus();await page.keyboard.press(process.platform==="darwin"?"Meta+s":"Control+s");
    await page.getByText("DuckDB committed the reviewed transaction.",{exact:true}).waitFor();
    await page.getByRole("gridcell",{name:"exact_integer, row 1, BIGINT · 9223372036854775806",exact:true}).waitFor();
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="apply").length,1);
    await page.waitForFunction(()=>window.closeReview.pending()===false);
    // Save cell staged one update bound to the captured row handle and version; the native change kept the original row.
    const saved=(await page.evaluate(()=>window.writeCalls)).find(c=>c.kind==="stage");
    assert.deepEqual(saved,{kind:"stage",version:1,changes:[{kind:"update",rowId:"row-1",fields:[{column:1,value:"9223372036854775806"}]}]});
    await page.getByRole("gridcell",{name:"notes, row 1, VARCHAR · NULL",exact:true}).press("F2");
    await page.getByRole("checkbox",{name:"Set NULL",exact:true}).uncheck();
    await page.getByRole("textbox",{name:"Value for notes",exact:true}).press("Escape");
    // The grid returns the focus one frame later; a key sent before that would reach this cell.
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")?.startsWith("notes, row 1"));
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="stage").length,1);
    // Another writer changed the row: Save cell compares captured, current and proposed values instead of overwriting.
    await page.evaluate(()=>{window.duckConflict=true;});
    await page.getByRole("gridcell",{name:"exact_integer, row 1, BIGINT · 9223372036854775806",exact:true}).press("F2");
    await edit.fill("42");await edit.focus();await page.keyboard.press(process.platform==="darwin"?"Meta+s":"Control+s");
    const conflict=page.getByRole("dialog",{name:"Compare conflicting row",exact:true});
    const compared=conflict.getByRole("row").filter({has:page.getByRole("rowheader",{name:"exact_integer",exact:true})});
    assert.match(await compared.innerText(),/^exact_integer\s+9223372036854775806\s+7\s+42$/);
    const pending=page.locator('[role="gridcell"][aria-label*=", staged "]');
    assert.deepEqual(await pending.evaluateAll(cells=>cells.map(c=>c.getAttribute("aria-label"))),
      ["exact_integer, row 1, BIGINT · 9223372036854775806, staged 42"]);
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="apply").length,2);
    await conflict.getByRole("button",{name:"Discard conflicting change",exact:true}).click();
    await conflict.waitFor({state:"hidden"});
    await pending.waitFor({state:"detached"});
    assert.equal((await page.evaluate(()=>window.writeCalls)).filter(c=>c.kind==="apply").length,2);
    console.log("DuckDB opt-in, explicit keyboard save and exact cell value browser workflow passed");
  } finally { await page.close(); }
}
