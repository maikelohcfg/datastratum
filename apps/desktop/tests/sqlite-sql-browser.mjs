import { checkSqlRoom } from "./sql-room.mjs";
import assert from "node:assert/strict";
import {fileHost} from "./sqlite-file-browser.mjs";

function editorHost() {
  const upstream=window.__TAURI_INTERNALS__.invoke, handles=new Map(), opens=new Map();
  const f=window.sql={calls:[],sources:{},late:null,hold:null,release:null,slow:false,lost:false,busy:false,unknown:false};
  const copy=structuredClone;
  let serial=0;
  function ranges({sql,start,end,scope}) {
    // The native fixtures own parsing. The browser fixture declares trigger and batch boundaries explicitly.
    const units=f.sources[sql]??[sql.trim()]; let after=0;
    const result=units.filter(Boolean).map(unit=>{
      const from=sql.indexOf(unit,after);after=from+unit.length;
      const line=i=>sql.slice(0,i).split("\n").length;
      return {from,to:after,startLine:line(from),endLine:line(after)};
    });
    if(scope==="all") return result;
    if(scope==="statement") return [result.find(r=>r.to>=start)??result.at(-1)].filter(Boolean);
    const choices=result.filter(r=>r.from<end && r.to>start);
    if(!choices.length || choices.some(r=>r.from<start || r.to>end)) throw "Select complete SQLite statements.";
    return choices;
  }
  async function delay(name) {
    if(f.hold!==name)return;
    f.hold=null;await new Promise(r=>{f.release=()=>{f.release=null;r();};});
  }
  f.finish=(which)=>{
    const e=Array.from(handles.values()).find(e=>e.batch?.active);
    const step=e.batch.statements[0];step.state=which==="cancel"?"cancelled":"completed";step.code=which==="cancel"?9:null;
    e.batch.active=false;e.batch.statements.slice(1).forEach(s=>s.state="not_run");
  };
  window.__TAURI_INTERNALS__.invoke=async(cmd,a)=>{
    if(cmd==="query_export_options"){
      const source=a.request.source, doc=handles.get(source.editorId);
      if(a.request.kind!=="run" || source.sessionId!==doc?.sessionId || source.previousRunId!==doc.batch?.id)throw "Wrong export scope";
      return {formats:[{format:"csv",reason:null}],reviewSql:source.sql.slice(source.start,source.end)};
    }
    if(!cmd.startsWith("sqlite_editor_") && !cmd.startsWith("sqlite_catalog_")) return upstream(cmd,a);
    f.calls.push({cmd,args:copy(a)});
    if(cmd==="sqlite_catalog_objects") return {sessionId:a.sessionId,pageId:"catalog-token",offset:0,schemaVersion:11,hasPrevious:false,hasNext:false,objects:[]};
    if(cmd==="sqlite_catalog_validate") return 11;
    if(cmd==="sqlite_catalog_complete") return a.table==="orders" ? [{name:"order_number",nativeType:"INTEGER"}] : [];
    if(cmd==="sqlite_editor_open"){
      const current=window.files.current;
      if(current.state!=="sqlite" || a.sessionId!==current.receipt.sessionId) throw "File closed.";
      if(!opens.has(a.requestId)) {
        const e={sessionId:a.sessionId,requestId:a.requestId,editorId:"editor-"+(++serial),access:current.receipt.access,transaction:"idle",autocommit:true,available:true,batch:null};
        opens.set(a.requestId,e);handles.set(e.editorId,e);
      }
      await delay("open");return copy(opens.get(a.requestId));
    }
    const e=handles.get(a.editorId);
    if(!e || e.sessionId!==a.sessionId) throw "Invalid editor owner.";
    if(cmd==="sqlite_editor_status") return copy(e);
    if(cmd==="sqlite_editor_close"){handles.delete(e.editorId);return;}
    if(cmd==="sqlite_editor_preview"){await delay(a.scope==="all"?"run-preview":"scope-preview");return ranges(a);}
    if(cmd==="sqlite_editor_format") {
      const text=a.start===a.end?a.sql:a.sql.slice(a.start,a.end);
      if(text!=="select 1;")throw "SQLite cannot format this SQL without changing its tokens.";
      await delay("format");return "SELECT\n  1;";
    }
    if(cmd==="sqlite_editor_cancel"){
      if(a.runId!==e.batch?.id)throw "Wrong execution.";
      e.batch.cancelRequested=true;e.batch.statements[0].state="cancelling";return copy(e);
    }
    if(cmd==="sqlite_editor_run"){
      if(a.previousRunId!==(e.batch?.id??null)) throw {kind:"rejected",message:"The run was replaced."};
      const statements=ranges(a).map(range=>({range,state:"not_run",result:null,affectedRows:null,code:null,message:null}));
      e.batch={id:a.requestId,scope:a.scope,active:!!f.slow,cancelRequested:false,statements};
      for(const step of statements) {
        const sql=a.sql.slice(step.range.from,step.range.to);
        if(f.slow){step.state="running";break;}
        step.state="completed";
        if(sql==="BEGIN"){e.transaction="active";e.autocommit=false;}
        else if(sql==="COMMIT" && f.unknown){step.state="outcome_unknown";e.transaction="unknown";e.autocommit=null;e.available=false;break;}
        else if(sql==="COMMIT" && f.busy){step.state="failed";step.code=5;step.message="Database is locked.";break;}
        else if(sql==="ROLLBACK" || sql==="COMMIT"){e.transaction="idle";e.autocommit=true;}
        else if(sql.startsWith("SELECT absent")){step.state="failed";step.code=1;step.message="No such column.";break;}
        else if(sql.startsWith("ATTACH")){step.state="failed";step.code=23;step.message="This editor is limited to its selected file.";break;}
        else if(sql.startsWith("UPDATE") && e.access==="read_only"){step.state="failed";step.code=8;break;}
        else if(/^select/i.test(sql)){step.result={rows:"2",pages:2,limited:!!f.limited,retentionWarning:f.retentionWarning};}
        else step.affectedRows="0";
      }
      if(f.lost){f.lost=false;throw "Reply lost";}
      return copy(e);
    }
    if(cmd==="sqlite_editor_page"){
      if(e.batch.id!==a.runId || !e.batch.statements[a.statement]?.result)throw "Old result";
      const v=(kind,value)=>({kind,value});
      const cells=a.page===0 ? [v("int64","9007199254740993"),v("bytes",[]),{kind:"null"},v("text",""),v("native_binary",[255])] :
        [v("text","-0.00000001"),v("bytes",[0,255]),{kind:"null"},v("float","1.25"),v("text","string")];
      const data={columns:["reading","bytes","absent","empty","raw"].map(name=>({name,nativeType:"SQLite"})),
        firstRow:String(a.page+1),page:{rows:[cells],encodedBytes:100}};
      await delay("page");return data;
    }
    throw Error("Unexpected command "+cmd);
  };
}

export async function verifySqliteSql(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=name=>page.getByRole("button",{name,exact:true}), tab=name=>page.getByRole("tab",{name,exact:true});
  const editor=n=>page.getByRole("textbox",{name:"SQL editor Query "+n,exact:true});
  const text=value=>page.getByText(value,{exact:true});
  const set=patch=>page.evaluate(patch=>Object.assign(window.sql,patch),patch);
  const calls=command=>page.evaluate(cmd=>window.sql.calls.filter(c=>c.cmd==="sqlite_editor_"+cmd).map(c=>c.args),command);
  const waitRuns=n=>page.waitForFunction(n=>window.sql.calls.filter(c=>c.cmd==="sqlite_editor_run").length===n,n);
  const grid=page.getByRole("grid",{name:"Read-only query result"});
  const dialog=name=>page.getByRole("dialog",{name,exact:true});
  const paste=async(n,source)=>{
    const box=editor(n);await box.focus();await page.keyboard.press("ControlOrMeta+a");
    await box.evaluate((element,value)=>{const data=new DataTransfer();data.setData("text/plain",value);
      element.dispatchEvent(new ClipboardEvent("paste",{bubbles:true,cancelable:true,clipboardData:data}));},source);
  };
  async function run(name="Run all"){const n=(await calls("run")).length;await button(name).click();await waitRuns(n+1);}
  async function tx(state,label){const n=(await calls("run")).length;await button("Transaction · "+state).click();await button(label).click();await waitRuns(n+1);}
  try {
    await page.addInitScript({content:`(${fileHost.toString()})();(${editorHost.toString()})();`});
    await page.goto(origin);await button("New connection").click();await button("SQLite").click();await button("Choose file…").click();await button("Open database").click();
    await button("New query").click();await editor(1).waitFor();assert.equal((await calls("run")).length,0);
    await checkSqlRoom(page, true);
    await page.getByRole("group",{name:"Run on fixture.sqlite3 / main · Read only",exact:true}).waitFor();
    await paste(1,"SELECT r. FROM orders AS R");await editor(1).press("Home");
    for(let i=0;i<9;i++)await editor(1).press("ArrowRight");
    await editor(1).press("Control+Space");await page.locator(".suggest-widget.visible .monaco-list-row").filter({hasText:"order_number"}).waitFor();
    await editor(1).press("Escape");await text("Current line 1").waitFor();await set({hold:"scope-preview"});
    await editor(1).press("End");await page.keyboard.insertText(" ");await page.waitForFunction(()=>!!window.sql.release);
    assert(await text("Current line 1").isVisible());assert(await page.locator(".sql-range-mark").count()>0);
    await page.evaluate(()=>window.sql.release());
    const select="SELECT '🌕' AS reading;",trigger="CREATE TRIGGER audit AFTER UPDATE ON orders BEGIN\n  SELECT CASE WHEN NEW.id = 7 THEN ';' ELSE 'ok' END;\nEND;";
    const source=select+"\n"+trigger+"\nSELECT absent;\nSELECT 9;";
    await set({sources:{[source]:[select,trigger,"SELECT absent;","SELECT 9;"]},lost:true});
    await paste(1,source);await run();await tab("Statement 3 · Failed").waitFor();await text("SQLITE_ERROR · 1").waitFor();await tab("Statement 4 · Not run").waitFor();
    assert.equal((await calls("run")).length,1);assert.equal((await calls("run"))[0].sql,source);
    await tab("Statement 1 · Completed").click();await grid.waitFor();
    await checkSqlRoom(page, false);
    await grid.getByRole("gridcell",{name:"reading, row 1, 9007199254740993 · INTEGER"}).click();await button("Inspect value").click();
    await dialog("Inspect value").getByText("9007199254740993",{exact:true}).waitFor();await page.keyboard.press("Escape");
    await grid.getByRole("gridcell",{name:"bytes, row 1, 0 bytes · BLOB"}).waitFor();await grid.getByRole("gridcell",{name:"empty, row 1, Empty text · TEXT"}).waitFor();
    await grid.getByRole("gridcell",{name:"absent, row 1, NULL · NULL"}).waitFor();await grid.getByRole("gridcell",{name:"raw, row 1, 0xFF · TEXT"}).dblclick();
    await dialog("Inspect value").getByText(/invalid UTF-8 TEXT/).waitFor();await button("Close inspector").click();await button("Next result page").click();
    await grid.getByRole("gridcell",{name:"reading, row 2, -0.00000001 · TEXT"}).waitFor();
    await editor(1).focus();await editor(1).press(process.platform==="darwin"?"Meta+ArrowUp":"Control+Home");await editor(1).press("Home");
    await editor(1).press("ArrowDown");await editor(1).press("ArrowDown");await run("Run statement");
    const triggerRun=(await calls("run")).at(-1);assert(triggerRun.start>source.indexOf(trigger) && triggerRun.end<source.indexOf(trigger)+trigger.length);
    assert.equal(triggerRun.scope,"statement");await text("Statement acknowledged").waitFor();
    await paste(1,"select 1;");await editor(1).press("Alt+Shift+f");await button("Undo formatting").waitFor();await button("Undo formatting").click();await text("Formatting undone.").waitFor();
    await editor(1).focus();const before=(await calls("run")).length;await editor(1).press("ControlOrMeta+Enter");await waitRuns(before+1);
    assert.equal((await calls("run")).at(-1).sql,"select 1;");
    await editor(1).press("ControlOrMeta+a");await run("Run selection");assert.equal((await calls("run")).at(-1).scope,"selection");
    await editor(1).press("ArrowLeft");await editor(1).press("Shift+ArrowRight");await text("Select complete SQLite statements.").waitFor();
    assert(await button("Run selection").isDisabled());await button("Choose SQL execution scope").click();await run("Run current statement");
    await paste(1,"UPDATE orders SET id=7;");await run();await text("SQLITE_READONLY · 8").waitFor();
    await paste(1,"ATTACH 'extra.db' AS extra;");await run();await text("SQLITE_AUTH · 23").waitFor();
    await tx("Idle","Begin transaction");await button("Transaction · Open").waitFor();
    await tab("Connection").click();await button("Browse tables").click();await button("New query").click();await editor(2).waitFor();
    await button("Transaction · Idle").waitFor();await tab("Query 1").click();
    const beforePreview=(await calls("run")).length;
    await button("Run all").and(page.locator(":enabled")).waitFor();await set({hold:"run-preview"});await button("Run all").click();
    await page.waitForFunction(()=>!!window.sql.release);await tab("Query 2").click();await page.evaluate(()=>window.sql.release());
    await tab("Query 1").click();assert.equal((await calls("run")).length,beforePreview);
    await set({busy:true});await tx("Open","Commit transaction");
    await text("SQLITE_BUSY · 5").waitFor();await button("Transaction · Open").waitFor();await tx("Open","Rollback transaction");
    await set({slow:true});await paste(1,source);await run();await button("Cancel").click();await page.getByRole("status",{name:"Cancellation requested"}).waitFor();
    await page.evaluate(()=>window.sql.finish("cancel"));await text("SQLITE_INTERRUPT · 9").waitFor();await tab("Statement 2 · Not run").waitFor();
    await set({slow:false,limited:true,busy:false});await paste(1,select);await run();
    await text("Query completed. Showing the first 2 rows.").waitFor();
    assert.equal(await page.locator(".sql-warning:visible").count(),0);
    await paste(1,"SELECT 42;");await button("Run again and export all rows…").click();
    await dialog("Run again and export").getByText(select,{exact:true}).waitFor();
    await dialog("Run again and export").getByRole("button",{name:"Back"}).click();
    for(const [width,height] of [[360,640],[390,650],[568,350],[690,580],[800,600],[1024,768],[1440,900]]) {
      await page.setViewportSize({width,height});const panel=page.getByRole("tabpanel",{name:"Query 1",exact:true});
      assert(await panel.evaluate(el=>el.scrollWidth<=el.clientWidth+1));assert(await button("Run all").isVisible());
    }
    await set({retentionWarning:"Some RETURNING values could not be retained (SQLite code 7)."});await run();
    await page.locator(".sql-warning").getByText("Some RETURNING values could not be retained (SQLite code 7).",{exact:true}).waitFor();
    assert.equal(await button("Run again and export all rows…").count(),0);
    await tx("Idle","Begin transaction");await set({unknown:true});await tx("Open","Commit transaction");
    await button("Open fresh query").waitFor();assert(await button("Run all").isDisabled());await button("Open fresh query").click();await editor(3).waitFor();
    assert(await button("Run all").isDisabled());await button("Close Query 3").click();await tab("Query 2").waitFor();
    await button("Close Query 1").click();await dialog("Close query tab?").waitFor();await button("Keep editing").click();
    await tab("Connection").click();await button("Disconnect").click();await dialog("Disconnect this file?").waitFor();await button("Keep editing").click();
    await button("Close Query 1").click();await dialog("Close query tab?").getByRole("button",{name:"Close tab",exact:true}).click();await tab("Query 1").waitFor({state:"detached"});
    assert((await calls("run")).every(a=>Object.keys(a).sort().join()==="editorId,end,previousRunId,requestId,scope,sessionId,sql,start,timeLimitSeconds"&&a.timeLimitSeconds===0));
    assert.equal(new Set((await calls("run")).map(a=>a.requestId)).size,(await calls("run")).length);
    assert(!(await page.evaluate(()=>JSON.stringify(localStorage)+JSON.stringify(sessionStorage))).includes("SELECT"));
    console.log("SQLite SQL passed · exact scopes, native formatting and undo, typed storage classes, independent transactions, cancellation, lost replies, recovery and seven viewport sizes.");
  } finally {await page.close();}
}
