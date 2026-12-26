import { checkSqlRoom } from "./sql-room.mjs";
import assert from "node:assert/strict";
import { openMysqlCatalogSession } from "./mysql-catalog-browser.mjs";

// Fixed native-shaped responses. Boundary cases below declare their expected
// UTF-16 ranges explicitly; this fixture is not another SQL parser.
export function installSqlHost() {
  const upstream=window.__TAURI_INTERNALS__.invoke;
  const f=window.mysqlSql={calls:[],dispatched:[],exports:[],sources:{},openIds:{},editors:{},mode:"STRICT_TRANS_TABLES"};
  const columns=[["id","INT"],["unsigned_value","BIGINT UNSIGNED"],["exact_value","DECIMAL(38,18)"],["binary_value","VARBINARY(8)"],
    ["local_time","DATETIME(6)"],["notes","VARCHAR(40)"]].map(([name,nativeType])=>({name,nativeType}));
  const val=(kind,value)=>({kind,value});
  const rows=[
    [val("int64","1"),val("uint64","18446744073709551615"),val("decimal","12345678901234567890.123456789012345678"),val("bytes",[0,255,171]),val("temporal","2024-11-03 01:30:00.123456"),{kind:"null"}],
    [val("int64","2"),val("uint64","9007199254740993"),val("decimal","-0.000000000000000001"),val("bytes",[]),val("temporal","2024-11-03 01:30:00.123456"),val("text","")],
  ];
  let opened=0, runs=0;
  const runSql=new Map();
  const clone=structuredClone;
  function preview({sql,start,end,scope},e) {
    if(!e.available||e.sqlMode===null) throw "SQL mode unavailable.";
    if(sql.includes("/*!")||sql.includes("DELIMITER ?")) throw "The document has an unsupported SQL boundary.";
    const parts=f.sources[sql]??[sql.trim().replace(/;$/,"")];
    let after=0;
    const ranges=parts.filter(Boolean).map(part=>{
      const from=sql.indexOf(part,after),to=from+part.length;
      if(from<0) throw "Invalid test range.";
      after=to;
      const line=i=>sql.slice(0,i).split("\n").length;
      return {from,to,startLine:line(from),endLine:line(to)};
    });
    if(scope==="all")return ranges;
    if(scope==="statement")return [ranges.find(r=>r.to>=start)??ranges.at(-1)].filter(Boolean);
    const selected=ranges.filter(r=>r.to>start && r.from<end);
    if(!selected.length || selected.some(r=>r.from<start||r.to>end)) throw "Select complete statements.";
    return selected;
  }
  function finish(doc,step,sql) {
    const text=sql.slice(step.range.from,step.range.to);
    if(text==="START TRANSACTION")doc.transaction="active";
    if(text==="COMMIT"||text==="ROLLBACK")doc.transaction="idle";
    if(text==="SET autocommit=0")doc.autocommit=false;
    if(text.includes("absent_column")){Object.assign(step,{state:"failed",code:1054,sqlstate:"42S22",message:"Unknown column in field list."});return;}
    if(text.includes("fixture_scalar_error")){
      // Some servers announce columns before reporting a failed scalar subquery.
      Object.assign(step,{state:"failed",code:1242,sqlstate:"21000",message:"A subquery returned more than one row. Check that it returns a single value.",
        results:[{rows:"0",pages:1,limited:false,incomplete:true}]});
      return;
    }
    if(text==="COMMIT" && f.loseCommit){
      Object.assign(doc,{available:false,autocommit:null,transaction:"unknown"});
      Object.assign(step,{state:"outcome_unknown",message:"The connection ended before acknowledgement."}); return;
    }
    if(text.includes("fixture_packet_result")){
      Object.assign(doc,{available:false,autocommit:null,transaction:"unknown"});
      Object.assign(step,{state:"outcome_unknown",packetTooLarge:true,message:"The editor lost the final reply. Verify any possible effects before retrying.",
        results:[{rows:"1",pages:1,limited:false,incomplete:true}]});
      return;
    }
    if(/^(SELECT|CALL)/i.test(text)) {
      const sample=text.includes("fixture_type_samples");
      const large=text.includes("fixture_large_result");
      const capped=text.includes("fixture_capped_result"), storageUnavailable=text.includes("fixture_failed_result_storage");
      step.results=[{rows:capped?"100000":large?"1260":sample?"2":"1",pages:capped?2000:large?26:sample?2:1,
        limited:capped || storageUnavailable,incomplete:false,storageUnavailable}];
      if(text.toUpperCase().startsWith("CALL"))step.results.push({rows:"1",pages:1,limited:false,incomplete:false,storageUnavailable:false});
      if(capped)step.message="The result retention limit was reached. Additional rows were not kept.";
      if(storageUnavailable)step.message="Temporary result storage was unavailable. Earlier retained rows are still available.";
    }else step.affectedRows="0";
    step.state="completed";
  }
  f.finish=(id,outcome)=>{
    const e=f.editors[id], batch=e.batch, running=batch.statements.find(s=>s.state==="running" || s.state==="cancelling");
    if(outcome==="cancelled") Object.assign(running,{state:"cancelled",code:1317,sqlstate:"70100",message:"Query execution was interrupted.",
      results:[{rows:"0",pages:1,limited:false,incomplete:true}]});
    else finish(e,running,runSql.get(id));
    for(const step of batch.statements) if(step.state==="queued")step.state="not_run";
    batch.active=false;
  };
  async function pending(cmd) {
    if(f.defer!==cmd)return;
    f.defer=null; await new Promise(resolve=>{f.release=()=>{f.release=null;resolve();};});
  }
  window.__TAURI_INTERNALS__.invoke=async(command,args={})=>{
    if(command==="query_export_options"){
      const {kind,source}=args.request, e=f.editors[source.editorId];
      if(source.engine!=="mysql" || e?.source.sessionId!==source.sessionId) throw "This editor session ended.";
      f.exports.push(clone(args.request));
      const options={formats:[{format:"spreadsheet_csv",reason:null}],entireUnavailable:null,pageUnavailable:null,
        rows:null,pageRows:null,database:e.source.database,role:"fixture_reader",reviewSql:null};
      if(kind==="run"){
        if(source.previousRunId!==(e.batch?.id??null)) throw "Previous run changed.";
        const [range]=preview({...source,scope:source.start===source.end?"statement":"selection"},e);
        options.reviewSql=source.sql.slice(range.from,range.to);
      }else{
        const step=e.batch?.statements[source.statement];
        if(source.runId!==e.batch?.id || !step?.results[source.result]) throw "This stored result ended.";
        const {index,size}=source.page;
        options.entireUnavailable="The result contains omitted values.";
        if(index===1 && size===1000) options.pageUnavailable="This page contains omitted values.";
        else options.pageRows=String(size);
      }
      return options;
    }
    if(!command.startsWith("mysql_editor_"))return upstream(command,args);
    f.calls.push({command,args:clone(args)});
    const t=window.mysqlProfiles.target, s=args.source;
    if(!t || !s || s.sessionId!==t.sessionId || s.connectionId!==t.connectionId || s.connectionRevision!==t.connectionRevision || s.database!==t.database)
      throw "This saved profile revision is no longer current.";
    if(command==="mysql_editor_open"){
      const id=f.openIds[args.requestId]??("mysql-sql-"+ ++opened);
      f.openIds[args.requestId]=id; f.editors[id]??={source:clone(s),editorId:id,available:true,sqlMode:f.mode,autocommit:true,transaction:"idle",batch:null};
      await pending(command);
      if(f.dropOpen){f.dropOpen=false;throw "The native open reply was interrupted.";}
      return clone(f.editors[id]);
    }
    const e=f.editors[args.editorId];
    if(command==="mysql_editor_close"){
      const failure=f.closeFailure;f.closeFailure=null;
      if(failure==="unconfirmed") throw {kind:"unconfirmed",message:"The close acknowledgement is pending."};
      delete f.editors[args.editorId];
      if(failure==="released") throw {kind:"released",message:"The socket was released. The local activity could not be confirmed."};
      return;
    }
    if(!e)throw "This editor session ended.";
    if(command==="mysql_editor_status"){await pending(command);return clone(e);}
    if(command==="mysql_editor_outline"){
      const ranges=preview({...args,scope:"all"},e);
      return {entries:ranges.map(range=>({range,coreFrom:range.from,coreTo:range.to,through:range.to+1})),directives:[]};
    }
    if(command==="mysql_editor_preview"){const ranges=preview(args,e);await pending(command);return ranges;}
    if(command==="mysql_editor_validate_format"){if(f.rejectFormat)throw "Protected SQL text changed.";return;}
    if(command==="mysql_editor_run"){
      if(f.rejectRun){f.rejectRun=false;throw {kind:"rejected",message:"Native admission rejected this run."};}
      if(f.beforeSend){f.beforeSend=false;throw {kind:"unconfirmed",message:"The IPC reply was interrupted."};}
      if(args.previousRunId!==(e.batch?.id??null))throw {kind:"rejected",message:"Previous run changed."};
      const ranges=preview(args,e), steps=ranges.map(range=>({range,state:"queued",results:[],affectedRows:null,code:null,sqlstate:null,message:null}));
      const batch=e.batch={id:"run-"+ ++runs,scope:args.scope,active:false,cancelRequested:false,cancelMessage:null,statements:steps};
      runSql.set(e.editorId,args.sql);
      let stopped=false;
      for(const step of steps){
        if(stopped){step.state="not_run";continue;}
        const sql=args.sql.slice(step.range.from,step.range.to);
        f.dispatched.push({id:args.editorId,sql});
        if(sql.includes("SLEEP(")){step.state="running";batch.active=true;break;}
        finish(e,step,args.sql); stopped=["outcome_unknown","failed"].includes(step.state);
      }
      if(f.dropRun){f.dropRun=false;throw "The IPC reply was interrupted.";}
      return clone(e);
    }
    if(command==="mysql_editor_cancel"){
      if(args.runId!==e.batch?.id)throw "Stale execution.";
      e.batch.cancelRequested=true;
      if(f.denyCancel)e.batch.cancelMessage="Cancellation rejected · 1095 · SQLSTATE HY000";
      else e.batch.statements.find(s=>s.state==="running").state="cancelling";
      return clone(e);
    }
    if(command==="mysql_editor_page"){
      const batch=e.batch, step=batch?.statements[args.statement], set=step?.results[args.result];
      const doc=runSql.get(e.editorId);
      const source=step && doc.slice(step.range.from,step.range.to);
      const large=source?.includes("fixture_large_result");
      const pageSize=args.pageSize??50, pageCount=large?Math.ceil(1260/pageSize):set?.pages;
      if(batch?.id!==args.runId || !set || args.page<0 || args.page>=pageCount)throw "This stored result ended.";
      if(f.pageError){f.pageError=false;throw "Stored result temporarily unavailable.";}
      if(large){
        const from=args.page*pageSize+1;
        const data=Array.from({length:Math.min(pageSize,1261-from)},(_,i)=>{
          const seq=from+i;
          return [val("int64",String(seq)),seq===1002?{kind:"omitted",bytes:9437184}:val("text","row "+seq)];
        });
        return {columns:[{name:"seq",nativeType:"INT"},{name:"payload",nativeType:"TEXT"}],firstRow:String(from),pageCount,
          page:{rows:data,encodedBytes:new TextEncoder().encode(JSON.stringify(data)).length}};
      }
      const sample=source.includes("fixture_type_samples");
      const data=sample ? [rows[args.page]]:[[val("int64",String(args.result+1))]];
      const result={columns:sample?columns:[{name:"sample",nativeType:"BIGINT"}],firstRow:String(args.page+1),pageCount,
        page:{rows:data,encodedBytes:new TextEncoder().encode(JSON.stringify(data)).length}};
      await pending(command);return clone(result);
    }
    throw "Unexpected editor command.";
  };
}

async function exercise(browser,origin,watch,family) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  try {
    await openMysqlCatalogSession(page,origin,family);await page.evaluate(installSqlHost);
    const button=name=>page.getByRole("button",{name,exact:true}), tab=name=>page.getByRole("tab",{name,exact:true});
    const dialog=name=>page.getByRole("dialog",{name,exact:true});
    const editor=n=>page.getByRole("textbox",{name:"SQL editor Query "+n,exact:true});
    const grid=page.getByRole("grid",{name:"Read-only query result"});
    const by=(id,name)=>grid.getByRole("gridcell",{name:id+", row "+name,exact:true});
    const set=data=>page.evaluate(data=>Object.assign(window.mysqlSql,data),data);
    const calls=name=>page.evaluate(command=>window.mysqlSql.calls.filter(i=>i.command==="mysql_editor_"+command).map(i=>i.args),name);
    const declare=(source,parts)=>page.evaluate(([s,r])=>{window.mysqlSql.sources[s]=r;},[source,parts]);
    const setText=async(n,source)=>{
      const input=editor(n);await input.focus();await page.keyboard.press("ControlOrMeta+a");
      await input.evaluate((element,text)=>{
        const data=new DataTransfer();data.setData("text/plain",text);
        element.dispatchEvent(new ClipboardEvent("paste",{bubbles:true,cancelable:true,clipboardData:data}));
      },source);
    };
    const starts=()=>calls("run");
    const waitRuns=n=>page.waitForFunction(n=>window.mysqlSql.calls.filter(i=>i.command==="mysql_editor_run").length===n,n);
    const run=async(label="Run all")=>{const before=(await starts()).length;await button(label).click();await waitRuns(before+1);};
    const note=label=>page.getByText(label,{exact:true});
    const sample="SELECT id, unsigned_value, exact_value, binary_value, local_time, notes FROM fixture_type_samples ORDER BY id";
    const statements=["SELECT @@autocommit AS autocommit",sample],script=statements.join(";\n\n")+";";
    if(family==="MariaDB"){
      await button("Browse objects").click();await button("Inspect table fixture_type_samples").waitFor();assert.deepEqual(await starts(),[]);
      await page.locator("#mysql-catalog-query").click();
    }else await page.locator("#mysql-new-query").click();
    await editor(1).waitFor();
    await checkSqlRoom(page, true);
    assert.equal(await button("Run statement").isDisabled(),true);assert.deepEqual(await starts(),[]);
    const execution=page.getByRole("group",{name:"Run on Fixture development / datastratum_fixture · Development",exact:true});
    await execution.waitFor();
    assert.equal(await execution.locator(".target-tag").getAttribute("data-environment"),"development");

    if(family==="MySQL")assert.deepEqual(await page.evaluate(()=>window.mysqlCatalog.calls),[],"A query can open on the saved receipt before any catalog read.");
    await declare(script,statements);await setText(1,script);await run();assert.equal((await starts())[0].sql,script);
    await grid.waitFor();
    await by("unsigned_value","1, 18446744073709551615").waitFor();
    await checkSqlRoom(page, false);
    await by("exact_value","1, 12345678901234567890.123456789012345678").focus();await page.keyboard.press("Enter");
    await dialog("Inspect value").getByText("12345678901234567890.123456789012345678",{exact:true}).waitFor();
    await page.keyboard.press("Escape");await by("binary_value","1, 0x00FFAB").click();await button("Inspect value").click();
    await dialog("Inspect value").getByText("3 bytes · hexadecimal",{exact:true}).waitFor();await button("Close inspector").click();
    await by("local_time","1, 2024-11-03 01:30:00.123456").waitFor();await by("notes","1, NULL").waitFor();
    await set({pageError:true});await button("Next result page").click();await button("Retry page fetch").click();
    await by("binary_value","2, 0 bytes").waitFor();await by("notes","2, Empty string").waitFor();await button("Previous result page").click();await by("notes","1, NULL").waitFor();
    assert.equal((await starts()).length,1);
    await set({defer:"mysql_editor_page"});await button("Next result page").click();await page.waitForFunction(()=>!!window.mysqlSql.release);
    await tab("Statement 1 · Completed").click();await by("sample","1, 1").waitFor();
    await page.evaluate(()=>window.mysqlSql.release());assert.equal(await by("notes","2, Empty string").count(),0);
    await tab("Statement 2 · Completed").click();await grid.waitFor();
    for(const [width,height] of [[1440,900],[1100,760],[820,640],[690,500],[390,844],[360,640]]) {
      await page.setViewportSize({width,height});
      assert.ok(await page.locator(".mysql-query:visible").evaluate(el=>{
        const area=el.querySelector(".sql-grid-scroll"), grid=el.querySelector(".sql-grid");
        return document.documentElement.scrollWidth<=innerWidth+1 && document.documentElement.scrollHeight<=innerHeight+1 &&
          el.clientWidth>0 && el.scrollWidth<=el.clientWidth+1 && !!area && (!grid || area.clientWidth<=el.clientWidth);
      }),"SQL workspace fits "+width+"×"+height);
    }
    await by("notes","1, NULL").focus();await page.keyboard.press("Enter");await dialog("Inspect value").getByText("SQL NULL",{exact:true}).waitFor();await page.keyboard.press("Escape");
    await page.setViewportSize({width:1440,height:900});
    const pagesBeforeError=(await calls("page")).length;
    await setText(1,"SELECT (SELECT id FROM fixture_scalar_error);");await run();
    await tab("Statement 1 · Failed").waitFor();
    assert.equal(await tab("Messages").getAttribute("aria-selected"),"true","Column headers without any rows must not hide an error.");
    await note("1242 · SQLSTATE 21000").waitFor();
    await note("A subquery returned more than one row. Check that it returns a single value.").waitFor();
    assert.equal((await calls("page")).length,pagesBeforeError,"No automatic page read for a failed statement with only headers.");
    if(family==="MariaDB"){
      await setText(1,"SELECT seq, payload FROM fixture_large_result");await run();
      await page.getByText("Rows 1–50 of 1260",{exact:true}).waitFor();
      const runId=(await starts()).length;
      const sizes=page.getByLabel("Rows per page",{exact:true});
      assert.deepEqual(await sizes.evaluate(select=>Array.from(select.options,option=>option.value)),["25","50","100","250","500","1000"]);
      await sizes.selectOption("500");
      await page.getByText("Rows 1–500 of 1260",{exact:true}).waitFor();
      await button("Next result page").click();await page.getByText("Rows 501–1000 of 1260",{exact:true}).waitFor();
      await button("Next result page").click();await page.getByText("Rows 1001–1260 of 1260",{exact:true}).waitFor();
      await by("payload","1002, Value omitted · 9,437,184 bytes").waitFor();
      await by("payload","1003, row 1003").waitFor();
      await sizes.selectOption("1000");
      await page.getByText("Rows 1–1000 of 1260",{exact:true}).waitFor();
      assert.ok(await button("Previous result page").isDisabled());
      await button("Next result page").click();
      await page.getByText("Rows 1001–1260 of 1260",{exact:true}).waitFor();
      assert.ok(await button("Next result page").isDisabled());
      await button("Export loaded rows…").click();
      await dialog("Export loaded rows").getByText("This page contains omitted values.",{exact:true}).waitFor();
      assert.equal(await dialog("Export loaded rows").getByRole("radio",{name:"Current page",exact:true}).isDisabled(),true);
      assert.deepEqual(await page.evaluate(()=>window.mysqlSql.exports.at(-1).source.page),{index:1,size:1000});
      await dialog("Export loaded rows").getByRole("button",{name:"Back",exact:true}).click();
      await button("Previous result page").click();
      await page.getByText("Rows 1–1000 of 1260",{exact:true}).waitFor();
      await button("Export loaded rows…").click();
      await dialog("Export loaded rows").getByRole("radio",{name:"Current page · 1000 rows",exact:true}).check();
      assert.deepEqual(await page.evaluate(()=>window.mysqlSql.exports.at(-1).source.page),{index:0,size:1000});
      await dialog("Export loaded rows").getByRole("button",{name:"Back",exact:true}).click();
      assert.equal((await starts()).length,runId);
      const resized=(await calls("page")).slice(-3);
      assert.equal(new Set((await calls("page")).slice(-7).map(call=>call.runId)).size,1);
      assert.deepEqual(resized.map(call=>[call.pageSize,call.page]),[[1000,0],[1000,1],[1000,0]]);
      assert.equal(await page.getByText(/Result retention ended|Result packet too large/).count(),0);

      await setText(1,"SELECT 1");
      await page.getByRole("status",{name:"Statement 1 of 1",exact:true}).waitFor();
      await button("Run and export…").click();
      const reviewed=dialog("Run and export").getByLabel("SQL to execute",{exact:true});
      await reviewed.waitFor();assert.equal(await reviewed.textContent(),"SELECT 1");
      await dialog("Run and export").getByRole("button",{name:"Back",exact:true}).click();
      assert.equal((await starts()).length,runId);
      const reads=(await calls("page")).length;
      await page.evaluate(()=>{
        const root=document.querySelector(".mysql-query:not([hidden])");
        const grid=root.querySelector("[role=grid]");
        window.mysqlSql.frameCheck={marked:true,stable:true,label:true};
        function sample(){
          const check=window.mysqlSql.frameCheck;if(!check)return;
          check.marked &&=!!root.querySelector(".sql-range-mark");
          check.stable &&=root.querySelector("[role=grid]")===grid;
          check.label &&=root.querySelector(".sql-scope-label").textContent==="Statement 1 of 1";
          requestAnimationFrame(sample);
        }
        requestAnimationFrame(sample);
      });
      await page.keyboard.press("End");await page.keyboard.type("234",{delay:230});
      const frames=await page.evaluate(()=>{const seen=window.mysqlSql.frameCheck;window.mysqlSql.frameCheck=null;return seen;});
      assert.deepEqual(frames,{marked:true,stable:true,label:true});
      assert.equal((await calls("page")).length,reads);
      const capped=["SELECT 1", "SELECT * FROM fixture_capped_result"], cappedSql=capped.join(";\n")+";";
      await declare(cappedSql,capped);await setText(1,cappedSql);await run();
      const footer=page.locator(".sql-grid-footer");
      await footer.getByRole("status").getByText("Query completed. Showing the first 100,000 rows.").waitFor();
      assert.equal(await page.locator(".sql-warning:visible").count(),0);
      const savedRun=await page.evaluate(()=>window.mysqlSql.editors["mysql-sql-1"].batch.id);
      const runCount=(await starts()).length;
      await setText(1,"SELECT 999;");
      await footer.getByRole("button",{name:"Run again and export all rows…",exact:true}).click();
      const reviewedCap=dialog("Run again and export").getByLabel("SQL to execute",{exact:true});
      await reviewedCap.waitFor();assert.equal(await reviewedCap.textContent(),capped[1]);
      assert.deepEqual(await page.evaluate(()=>window.mysqlSql.exports.at(-1)),{kind:"run",source:{engine:"mysql",sessionId:(await starts()).at(-1).source.sessionId,
        editorId:"mysql-sql-1",previousRunId:savedRun,sql:cappedSql,start:cappedSql.indexOf(capped[1]),end:cappedSql.length-1,bindings:[],sequence:null}});
      await dialog("Run again and export").getByRole("button",{name:"Back",exact:true}).click();
      assert.equal((await starts()).length,runCount);
      await tab("Statement 1 · Completed").click();
      assert.equal(await footer.getByRole("button",{name:"Run again and export all rows…"}).count(),0);
      await setText(1,"SELECT * FROM fixture_failed_result_storage");await run();
      await page.locator(".sql-warning").getByText(/Temporary result storage unavailable/).waitFor();
      assert.equal(await footer.getByRole("button",{name:"Run again and export all rows…"}).count(),0);
      await setText(1,"SELECT * FROM fixture_packet_result");await run();
      await tab("Statement 1 · Outcome unknown").waitFor();
      await note("Result packet too large").waitFor();assert.equal(await button("Open fresh query").count(),1);
      await by("sample","1, 1").waitFor();
      return;
    }

    const pasted="select id,unsigned_value from fixture_type_samples order by id;";
    await setText(1,pasted);const sentBeforeFormat=(await starts()).length;await button("Format SQL").click();await button("Undo formatting").waitFor();
    let format=(await calls("validate_format")).at(-1);assert.equal(format.sql,pasted);assert.match(format.formatted,/SELECT[\s\S]*\n/);
    await button("Undo formatting").click();await note("Formatting undone.").waitFor();
    await run();assert.equal((await starts()).at(-1).sql,pasted);assert.equal((await starts()).length,sentBeforeFormat+1);
    const part=["SELECT 'paid; 💳' AS marker","SELECT 'it''s ready' AS phase"];
    const delim="DELIMITER $$\n"+part[0]+"$$\n"+part[1]+"$$\nDELIMITER ;";await declare(delim,part);
    await setText(1,delim);await run();const d=(await starts()).at(-1);assert.equal(d.sql,delim);assert.equal(d.scope,"all");
    assert.equal(await note("Formatting undone.").count(),0,"A format notice belongs to the draft that produced it.");
    assert.deepEqual(await page.evaluate(()=>window.mysqlSql.dispatched.slice(-2).map(i=>i.sql)),part);
    const pair=["SELECT '💳' AS tag","SELECT 22"],two=pair.join(";\n")+";";await declare(two,pair);await setText(1,two);
    const firstLine=async()=>{
      await editor(1).focus();await page.keyboard.press(process.platform==="darwin"?"Meta+ArrowUp":"Control+Home");await page.keyboard.press("Home");
    };
    await page.getByRole("status",{name:"Statement 2 of 2",exact:true}).waitFor();
    const outlines=(await calls("outline")).length, previews=(await calls("preview")).length;
    await firstLine();
    await page.getByRole("status",{name:"Statement 1 of 2",exact:true}).waitFor();
    await page.keyboard.press("ArrowRight");await page.keyboard.press("ArrowLeft");
    await page.waitForTimeout(165);
    assert.equal((await calls("outline")).length,outlines);
    assert.equal((await calls("preview")).length,previews);
    assert.ok(await button("Format SQL").isEnabled());
    await firstLine();await page.keyboard.press("Shift+End");await button("Run selection").waitFor();await run("Run selection");
    let capture=(await starts()).at(-1);assert.deepEqual([capture.sql,capture.start,capture.end,capture.scope],[two,0,pair[0].length+1,"selection"]);
    await firstLine();await page.keyboard.press("Shift+ArrowRight");await page.waitForFunction(()=>document.querySelector(".mysql-query:not([hidden]) .sql-primary")?.disabled);
    assert.ok(await button("Run selection").isDisabled());await button("Run options").click();
    await dialog("Run SQL").getByRole("button",{name:"Run current statement"}).click();
    await page.waitForFunction(()=>window.mysqlSql.calls.filter(c=>c.command==="mysql_editor_run").at(-1).args.scope==="statement");
    const formatParts=["select 'paid; ready' as marker","SELECT 2"],rangeDoc=formatParts.join(";\n")+";";
    await declare(rangeDoc,formatParts);await setText(1,rangeDoc);await firstLine();await page.keyboard.press("Shift+End");
    await button("Format SQL").click();await button("Undo formatting").waitFor();
    format=(await calls("validate_format")).at(-1);assert.deepEqual([format.sql,format.start,format.end],[rangeDoc,0,formatParts[0].length+1]);assert.match(format.formatted,/'paid; ready'/);
    await editor(1).focus();await page.keyboard.press("ControlOrMeta+z");await note("Formatting undone.").waitFor();
    const beforeShortcut=(await starts()).length;await page.keyboard.press("Control+Enter");await waitRuns(beforeShortcut+1);
    capture=(await starts()).at(-1);assert.deepEqual([capture.sql,capture.start,capture.end,capture.scope],[rangeDoc,0,formatParts[0].length+1,"selection"]);
    await setText(1,"SELECT 789;");const immediate=(await starts()).length;await page.keyboard.press("Control+Shift+Enter");await waitRuns(immediate+1);
    assert.equal((await starts()).at(-1).scope,"all");
    await editor(1).focus();await page.keyboard.press("F6");assert.ok(await tab("Query 1").evaluate(el=>el===document.activeElement));
    await page.keyboard.press("F6");await page.waitForFunction(()=>document.activeElement?.getAttribute("aria-label")==="SQL editor Query 1");
    const ambiguous="/*! unsupported executable comment */ SELECT 1;";await setText(1,ambiguous);
    await note("The document has an unsupported SQL boundary.").waitFor();assert.ok(await button("Run all").isDisabled());
    await button("Transaction · Idle").click();await button("Start transaction").click();await button("Transaction · Open").waitFor();
    await page.getByRole("contentinfo",{name:/SQL session · Query 1.*Autocommit on · Transaction open/}).waitFor();
    await button("New query tab").click();await editor(2).waitFor();await button("Transaction · Idle").waitFor();
    const owned=await calls("open");assert.deepEqual(owned[0].source,owned[1].source);assert.notEqual(owned[0].requestId,owned[1].requestId);
    await tab("Query 1").click();await button("Transaction · Open").click();await button("Rollback transaction").click();await button("Transaction · Idle").waitFor();
    await tab("Query 2").click();await setText(2,"SELECT 2;");await run();
    const second=(await starts()).at(-1);assert.equal(second.editorId,"mysql-sql-2");assert.equal(second.previousRunId,null);
    await setText(2,"SET autocommit=0;");await run();await page.getByRole("contentinfo",{name:/SQL session · Query 2.*Autocommit off · Transaction idle/}).waitFor();
    await setText(2,"SELECT 777;");await page.waitForFunction(()=>!document.querySelector(".mysql-query:not([hidden]) .sql-run-all")?.disabled);
    await set({defer:"mysql_editor_preview"});const beforeLate=(await starts()).length;await button("Run all").click();
    await page.waitForFunction(()=>!!window.mysqlSql.release);await tab("Query 1").click();await tab("Query 2").click();
    await page.evaluate(()=>window.mysqlSql.release());await page.waitForFunction(()=>!document.querySelector(".mysql-query:not([hidden]) .sql-run-all")?.disabled);
    assert.equal((await starts()).length,beforeLate,"Revisiting an editor cannot revive an abandoned Run preflight.");
    await tab("Query 1").click();
    const batch=["SELECT 1","SELECT absent_column","SELECT 3"],bad=batch.join(";\n")+";";await declare(bad,batch);await setText(1,bad);
    await run();await tab("Statement 2 · Failed").waitFor();await tab("Statement 3 · Not run").waitFor();await note("1054 · SQLSTATE 42S22").waitFor();
    await tab("Statement 1 · Completed").click();await by("sample","1, 1").waitFor();
    await setText(1,"CALL multiple_sets();");await run();await page.getByLabel("Result set",{exact:true}).selectOption("1");await by("sample","1, 2").waitFor();
    const slow=["SELECT 1","SELECT SLEEP(8)","SELECT 3"],sleep=slow.join(";\n")+";";await declare(sleep,slow);await setText(1,sleep);
    await run();await tab("Statement 2 · Running").waitFor();
    await tab("Query 2").click();await setText(2,"SELECT 246;");await run();await by("sample","1, 1").waitFor();
    assert.equal((await starts()).at(-1).editorId,"mysql-sql-2");await tab("Query 1").click();await tab("Statement 2 · Running").waitFor();
    assert.ok(await button("Run all").isDisabled(),"The first editor keeps its own active execution.");
    await tab("Statement 1 · Completed").click();await by("sample","1, 1").waitFor();
    await button("Cancel").click();await tab("Statement 2 · Cancellation requested").waitFor();
    assert.ok(await button("Run all").isDisabled());await page.evaluate(()=>window.mysqlSql.finish("mysql-sql-1","cancelled"));
    await tab("Statement 2 · Cancelled").click();await note("1317 · SQLSTATE 70100").waitFor();await tab("Statement 3 · Not run").waitFor();
    await set({denyCancel:true});await run();await button("Cancel").click();
    await note("Cancellation rejected · 1095 · SQLSTATE HY000").waitFor();await page.evaluate(()=>window.mysqlSql.finish("mysql-sql-1","completed"));
    await page.getByText("Batch stopped. The active statement completed before cancellation took effect.").waitFor();await tab("Statement 3 · Not run").waitFor();
    await set({denyCancel:false,dropRun:true});await setText(1,"SELECT 123;");const beforeLost=(await starts()).length;await run();await by("sample","1, 1").waitFor();
    assert.equal((await starts()).length,beforeLost+1);
    await set({rejectRun:true});await run();await note("Native admission rejected this run.").waitFor();await button("Run all").waitFor();
    const beforeUnknown=(await starts()).length;
    await set({loseCommit:true});await setText(1,"COMMIT;");await run();await tab("Statement 1 · Outcome unknown").waitFor();await button("Open fresh query").click();
    await editor(3).waitFor();await note("The SQL draft is unsent.").waitFor();assert.ok(await button("Run all").isDisabled());assert.equal((await starts()).length,beforeUnknown+1);
    await tab("Query 1").click();assert.ok(await button("Run all").isDisabled());await button("Open fresh query").waitFor();
    await button("Close Query 1").click();await dialog("Close Query 1?").getByRole("button",{name:"Keep editing"}).click();await tab("Query 1").waitFor();
    await set({closeFailure:"unconfirmed"});
    await button("Close Query 1").click();await dialog("Close Query 1?").getByRole("button",{name:"Close query"}).click();
    await note("The close acknowledgement is pending.").waitFor();await set({closeFailure:"released"});await button("Retry close").click();
    await note("The socket was released. The local activity could not be confirmed.").waitFor();
    await page.waitForFunction(()=>!document.querySelector('[role=tab][aria-label="Query 1"]'));
    await set({mode:null,dropOpen:true});await button("New query tab").click();await button("Check query opening").click();await editor(4).waitFor();
    const verifiedOpen=await calls("open");assert.equal(verifiedOpen.at(-1).requestId,verifiedOpen.at(-2).requestId);
    await setText(4,"SELECT 1;");await page.getByText("Run is paused until the native editor confirms its quote and escape rules.").waitFor();
    assert.ok(await button("Run all").isDisabled());
    await tab("Query 2").click();
    await tab("Connection").click();await button("Connection profile").click();await button("Disconnect").click();
    await dialog("Disconnect this session?").getByRole("button",{name:"Keep editing"}).click();await button("Close connection setup").click();
    await tab("Query 2").click();await setText(2,"SELECT 999;");await set({beforeSend:true});await run();await button("Check status").waitFor();
    assert.ok(await button("Run all").isDisabled());
    const commands=(await starts()).length;await button("Check status").click();assert.equal((await starts()).length,commands);
    await page.evaluate(()=>{window.mysqlCatalog.retire("revised",true);window.dispatchEvent(new Event("focus"));});
    await page.getByRole("tabpanel",{name:"Query 2",exact:true}).getByText("Saved profile changed",{exact:true}).waitFor();assert.ok(await button("Run all").isDisabled());
    assert.equal((await starts()).length,commands);await button("Open saved profile").waitFor();
    assert.ok((await starts()).every(args=>Object.keys(args).sort().join(",")==="editorId,end,previousRunId,scope,source,sql,start,timeLimitSeconds"&&args.timeLimitSeconds===0));
  } finally {await page.close();}
}
export async function verifyMysqlSql(browser,origin,watch) {
  for(const family of ["MySQL","MariaDB"]) await exercise(browser,origin,watch,family);
  console.log("MySQL and MariaDB SQL workspace passed · exact scopes, independent editor sessions, lossless results, native outcomes and six responsive layouts");
}
