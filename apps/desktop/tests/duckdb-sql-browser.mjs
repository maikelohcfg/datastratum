import { checkSqlRoom } from "./sql-room.mjs";
import assert from "node:assert/strict";
import {sourceHost} from "./duckdb-source-browser.mjs";

export function editorHost() {
  const upstream=window.__TAURI_INTERNALS__.invoke, docs=new Map(), opens=new Map();
  const f=window.duckSql={calls:[],slow:false,limited:false,hold:"",resume:null,lose:false};
  const copy=structuredClone;
  async function hold(phase) {
    if(f.hold!==phase)return;
    f.hold="";await new Promise(done=>{f.resume=()=>{f.resume=null;done();};});
  }
  function ranges({sql,start,end,scope}) {
    const all=Array.from(sql.matchAll(/[^;]+;?/g),m=>{
      const from=m.index+m[0].length-m[0].trimStart().length,to=m.index+m[0].trimEnd().length;
      return {from,to,startLine:sql.slice(0,from).split("\n").length,endLine:sql.slice(0,to).split("\n").length};
    }).filter(r=>r.to>r.from);
    if(scope==="statement")return [all.find(r=>r.to>=start)??all.at(-1)].filter(Boolean);
    if(scope==="all")return all;
    const selected=all.filter(r=>r.from<end && r.to>start);
    if(selected.some(r=>r.from<start||r.to>end))throw "Select one or more complete DuckDB statements.";
    return selected;
  }
  f.finish=(id,state)=>{
    const batch=docs.get(id).batch;batch.active=false;batch.statements[0].state=state;
    if(state==="completed")batch.statements[0].result={rows:"2",pages:2,limited:false};
  };
  window.__TAURI_INTERNALS__.invoke=async(cmd,a)=>{
    if(cmd==="query_export_options"){
      const source=a.request.source, doc=docs.get(source.editorId);
      if(a.request.kind!=="run" || source.sessionId!==doc?.sessionId || source.previousRunId!==doc.batch?.id)throw "Wrong export scope";
      return {formats:[{format:"csv",reason:null}],reviewSql:source.sql.slice(source.start,source.end)};
    }
    if(!cmd.startsWith("duckdb_editor_"))return upstream(cmd,a);
    const op=cmd.slice("duckdb_editor_".length);f.calls.push([op,copy(a)]);
    const {receipt}=window.duck.current;
    if(op==="open"){
      if(!receipt||window.duck.current.state!=="duckdb"||receipt.sessionId!==a.sessionId)throw "File session ended.";
      if(!opens.has(a.requestId)){
        const table=receipt.tables.find(t=>t.tableId===a.tableId);
        if(receipt.kind==="database"?!table:a.tableId!==null)throw "Invalid relation";
        const relation=table?"main."+table.name:"selected_file";
        const doc={sessionId:a.sessionId,requestId:a.requestId,editorId:crypto.randomUUID(),kind:receipt.kind,tableId:a.tableId,relation,
          relationName:table?.name??"selected_file",columns:[{name:"exact_integer",nativeType:"BIGINT"}],
          starterSql:"SELECT * FROM "+relation+";",available:true,batch:null};
        opens.set(a.requestId,doc);docs.set(doc.editorId,doc);
      }
      await hold("open");return copy(opens.get(a.requestId));
    }
    const doc=docs.get(a.editorId);if(!doc||doc.sessionId!==a.sessionId)throw "Wrong editor";
    if(op==="close"){docs.delete(doc.editorId);return;}
    if(window.duck.current.state!=="duckdb" || receipt?.sessionId!==doc.sessionId)throw "The DuckDB source session has ended.";
    if(op==="status")return copy(doc);
    if(op==="preview"){await hold("preview");return ranges(a);}
    if(op==="format"){await hold("format");return "SELECT\n  1;";}
    if(op==="cancel"){
      if(doc.batch.id!==a.runId || !doc.batch.active)throw "Wrong active batch";
      doc.batch.cancelRequested=true;return copy(doc);
    }
    if(op==="run"){
      if(a.previousRunId!==(doc.batch?.id??null))throw {kind:"rejected",message:"A different run already owns the editor."};
      const statements=ranges(a).map(range=>({range,state:"not_sent",result:null,nativeType:null,message:null}));
      const batch=doc.batch={id:a.requestId,active:f.slow,cancelRequested:false,scope:a.scope,statements};
      for(const s of statements) {
        const sql=a.sql.slice(s.range.from,s.range.to);
        if(f.slow){s.state="running";break;}
        if(sql.includes("other_table")){s.state="refused";s.message="Read only from this tab’s admitted relation.";break;}
        if(sql.includes("absent_col")){s.state="failed";s.nativeType="Binder";s.message="Referenced column absent_col was not found.";break;}
        s.state="completed";s.result={rows:"2",pages:2,limited:f.limited};
      }
      if(f.lose){f.lose=false;throw "Lost reply";}
      return copy({...doc,batch});
    }
    if(op==="page"){
      if(doc.batch.id!==a.runId || !doc.batch.statements[a.statement].result)throw "Wrong result";
      if(f.moveOnPage){
        f.moveOnPage=false;
        window.duck.current={...window.duck.current,state:"duckdb_closed",error:{kind:"missing",message:"File moved.",nativeType:null}};
        throw "The DuckDB source session has ended.";
      }
      const data={columns:[{name:"exact_integer",nativeType:"BIGINT"},{name:"amount",nativeType:"DECIMAL(30,8)"},{name:"notes",nativeType:"VARCHAR"}],
        firstRow:String(a.page+1),page:{encodedBytes:100,rows:[[ {kind:"int64",value:a.page?"-9007199254740993":"9007199254740993"},
        {kind:"decimal",value:a.page?"-0.00000001":"123456789012345.12345678"},a.page?{kind:"text",value:""}:{kind:"null"} ]] }};
      await hold("page");return data;
    }
    throw Error("Unexpected command "+cmd);
  };
}

function sharedDuckDbHost(){
  const native=window.__TAURI_INTERNALS__,base=native.invoke.bind(native);
  native.invoke=async(cmd,args={},options)=>{
    if(cmd==="workspaces_list")return {keys:["duckdb-workspace"],limit:32,databaseParents:{}};
    if(cmd==="workbench_window_start")return null;
    if(cmd.startsWith("duckdb_") && options?.headers?.["datastratum-workspace"]!=="duckdb-workspace")throw "Wrong DuckDB workspace";
    return base(cmd,args,options);
  };
}

async function verifySharedDuckDbEditor(browser,origin,watch){
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true});
  try{
    await page.addInitScript({content:[sourceHost,editorHost,sharedDuckDbHost].map(fn=>"("+fn.toString()+")();").join("")});
    await page.goto(origin);
    await button("Create a connection").click();await button("DuckDB").click();await button("Choose file…").click();await button("Open database").click();
    const explorer=page.getByRole("complementary",{name:"Explorer"});
    await explorer.getByRole("button",{name:/^analytics\.duckdb Open/,expanded:true}).waitFor();
    await explorer.getByRole("button",{name:"New SQL editor",exact:true}).click();
    const editor=page.getByRole("textbox",{name:"SQL editor Query 1",exact:true});
    const tab=page.getByRole("tab",{name:/Query 1.*analytics.duckdb/});
    await editor.press("F6");
    assert(await tab.evaluate(el=>el===document.activeElement));
    assert.equal(await page.getByRole("tabpanel",{name:/Query 1.*analytics.duckdb/}).getAttribute("aria-labelledby"),await tab.getAttribute("id"));
    await tab.press("F6");
    assert(await editor.evaluate(el=>el===document.activeElement));
  }finally{await page.close();}
}

export async function verifyDuckdbSql(browser,origin,watch) {
  await verifySharedDuckDbEditor(browser,origin,watch);
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true}), tab=name=>page.getByRole("tab",{name,exact:true});
  const editor=n=>page.getByRole("textbox",{name:"SQL editor Query "+n,exact:true});
  const grid=page.getByRole("grid",{name:"Read-only query result"});
  const cell=name=>grid.getByRole("gridcell",{name,exact:true});
  const text=label=>page.getByText(label,{exact:true});
  const set=patch=>page.evaluate(p=>Object.assign(window.duckSql,p),patch);
  const calls=op=>page.evaluate(op=>window.duckSql.calls.filter(([key])=>key===op).map(([,a])=>a),op);
  const paste=async(n,value)=>{
    const node=editor(n);await node.focus();await node.press("ControlOrMeta+a");
    await node.evaluate((n,sql)=>{const data=new DataTransfer();data.setData("text/plain",sql);n.dispatchEvent(new ClipboardEvent("paste",{bubbles:true,cancelable:true,clipboardData:data}));},value);
  };
  const run=async(label="Run all")=>{
    const old=(await calls("run")).length;await button(label).click();
    await page.waitForFunction(n=>window.duckSql.calls.filter(([op])=>op==="run").length===n,old+1);
  };
  const finish=(id,state)=>page.evaluate(([id,state])=>window.duckSql.finish(id,state),[id,state]);
  const focus=()=>page.evaluate(()=>window.dispatchEvent(new Event("focus")));
  const changes=async(kind="database")=>{
    await button("New connection").click();await button("DuckDB").click();
    if(kind==="parquet"){await page.getByRole("radio",{name:"Parquet file"}).check();await page.evaluate(()=>{window.duck.pick="samples.parquet";});}
    await button("Choose file…").click();await button(kind==="database"?"Open database":"Open Parquet").click();
  };
  try {
    await page.addInitScript({content:"("+sourceHost.toString()+")();("+editorHost.toString()+")();"});
    await page.goto(origin);await changes();await button("New query").click();await editor(1).waitFor();
    await checkSqlRoom(page, true);
    assert.equal((await calls("run")).length,0);
    const one=(await calls("open"))[0];
    await page.getByRole("group",{name:/^Run on .* \/ main\.type_samples · Read only$/}).waitFor();
    await run("Run statement");await grid.waitFor();assert.equal((await calls("run"))[0].sql,"SELECT * FROM main.type_samples;");
    await checkSqlRoom(page, false);
    await tab("Connection").click();await page.getByRole("combobox",{name:"Table to preview"}).selectOption({label:"main.materialized_customers"});
    await button("New query").click();await editor(2).waitFor();
    await page.getByRole("region",{name:"Execution target"}).getByText("main.materialized_customers").waitFor();
    assert.notEqual((await calls("open"))[1].tableId,one.tableId);assert.equal((await calls("run")).length,1);
    await tab("Query 1").click();
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="SQL editor Query 1");
    await cell("exact_integer, row 1, BIGINT · 9007199254740993").press("ArrowRight");
    await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="amount, row 1, DECIMAL(30,8) · 123456789012345.12345678");
    await page.keyboard.press("Enter");
    const inspect=page.getByRole("dialog",{name:"Inspect value"});await inspect.getByText("123456789012345.12345678",{exact:true}).waitFor();
    await button("Close inspector").click();await cell("notes, row 1, VARCHAR · NULL").waitFor();
    await button("Next result page").click();await cell("notes, row 2, VARCHAR · Empty text").click();await button("Inspect value").click();
    await inspect.getByText("Empty text · 0 UTF-8 bytes").waitFor();await page.keyboard.press("Escape");
    const sizes=[[1440,900],[1100,780],[850,650],[720,520],[680,500],[390,844],[360,640]];
    for(const [width,height] of sizes){
      await page.setViewportSize({width,height});
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=window.innerWidth+1));
      const bounds=await button("Run all").boundingBox();assert(bounds && bounds.x>=0 && bounds.x+bounds.width<=width+1);
      await grid.waitFor();
    }
    await page.setViewportSize({width:1440,height:900});
    await paste(1,"SELECT r. FROM main.type_samples AS R");await editor(1).press("Home");
    for(let i=0;i<9;i++)await editor(1).press("ArrowRight");
    await editor(1).press("Control+Space");await page.locator(".suggest-widget.visible .monaco-list-row").filter({hasText:"exact_integer"}).waitFor();
    await editor(1).press("Escape");
    await paste(1,"select 1;");await editor(1).press("ControlOrMeta+a");await button("Format SQL").click();await button("Undo formatting").click();
    await run("Run selection");assert.equal((await calls("run")).at(-1).sql,"select 1;");
    await editor(1).press("ArrowLeft");await editor(1).press("Shift+ArrowRight");await text("Select one or more complete DuckDB statements.").waitFor();
    assert(await button("Run selection").isDisabled());await button("Choose SQL execution scope").click();await run("Run current statement");
    await set({limited:true,lose:true});
    await paste(1,"SELECT 1;\nSELECT * FROM other_table;\nSELECT 9;");await run();await tab("Statement 2 · Refused").waitFor();
    await text("Read only from this tab’s admitted relation.").waitFor();await tab("Statement 3 · Not sent").waitFor();
    await tab("Statement 1 · Completed").click();await text("Query completed. Showing the first 2 rows.").waitFor();
    assert.equal(await page.locator(".sql-warning:visible").count(),0);
    await paste(1,"SELECT 42;");await button("Run again and export all rows…").click();
    const exportDialog=page.getByRole("dialog",{name:"Run again and export",exact:true});
    await exportDialog.getByText("SELECT 1;",{exact:true}).waitFor();
    await exportDialog.getByRole("button",{name:"Back"}).click();
    await paste(1,"SELECT absent_col;");await run();await text("Binder").waitFor();
    await set({slow:true});await paste(1,"SELECT 1;\nSELECT 2;");await run();
    const first=(await calls("run")).at(-1).editorId;await tab("Query 2").click();await run();
    const second=(await calls("run")).at(-1).editorId;assert.notEqual(first,second);
    await tab("Query 1").click();await button("Cancel").click();await text("Cancellation requested").waitFor();assert.equal((await calls("cancel")).at(-1).editorId,first);
    await finish(first,"interrupted");await tab("Statement 1 · Interrupted").waitFor();await tab("Statement 2 · Not sent").waitFor();
    await tab("Query 2").click();await button("Cancel").click();await finish(second,"completed");await page.getByText(/completed before cancellation took effect/).waitFor();
    await button("Close Query 1").click();await button("Keep editing").click();await tab("Query 1").waitFor();
    await button("Close Query 1").click();await button("Close editor").click();await tab("Query 1").waitFor({state:"hidden"});
    await grid.waitFor();await set({hold:"page"});await button("Next result page").click();await page.waitForFunction(()=>!!window.duckSql.resume);
    await page.evaluate(()=>{window.duck.current={...window.duck.current,state:"duckdb_closed",error:{kind:"replaced",message:"The file changed.",nativeType:null}};});
    await focus();await button("Open connection receipt").waitFor();await page.evaluate(()=>window.duckSql.resume());
    assert(!await grid.isVisible());assert(await button("Run all").isDisabled());await editor(2).waitFor();
    await button("Open connection receipt").click();await button("Choose file again").click();
    await page.getByRole("radio",{name:"Parquet file"}).check();await page.evaluate(()=>{window.duck.pick="samples.parquet";});
    await button("Choose file…").click();await button("Open Parquet").click();
    const previousRuns=(await calls("run")).length;await set({slow:false,limited:false});
    await button("New query").click();await editor(1).waitFor();await page.getByRole("region",{name:"Execution target"}).getByText("selected_file").waitFor();
    const parquet=(await calls("open")).at(-1);assert.equal(parquet.tableId,null);assert.notEqual(parquet.sessionId,one.sessionId);
    assert.equal((await calls("run")).length,previousRuns);await editor(1).press("ControlOrMeta+Shift+Enter");
    await grid.waitFor();assert.equal((await calls("run")).at(-1).scope,"all");
    await set({moveOnPage:true});
    await button("Next result page").click();await button("Open connection receipt").waitFor();assert(!await grid.isVisible());
  } finally {await page.close();}
}
