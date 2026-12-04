import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {button,calls,openTab,write} from "../scripts/sql-parameters-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
function describeColumns(){
  const bridge=window.__TAURI_INTERNALS__,base=bridge.invoke.bind(bridge);
  window.columnFixture={calls:[],mode:"",resume:null};
  bridge.invoke=async(cmd,args)=>{
    if(cmd!=="schema_columns")return base(cmd,args);
    const fixture=window.columnFixture;fixture.calls.push(args);
    const ok=args.sessionId==="catalog-sql" && args.schema==="Mixed.Schema" && args.table==='Order"Rows';
    if(!ok || fixture.mode==="denied")throw "Permission denied";
    if(fixture.mode==="held")await new Promise(r=>{fixture.resume=r;});
    return {schema:args.schema,table:args.table,sessionId:fixture.mode==="stale"?"old-session":args.sessionId,connectionRevision:4,truncated:false,
      columns:[{name:'Order"Number',nativeType:"numeric(30,0)"},{name:"status",nativeType:"text"}]};
  };
}
export async function verifyPgCompletion(browser,origin,watch){
  const p=await browser.newPage();watch(p);const chunks=new Set();
  p.on("response",r=>{if(r.url().includes("/assets/"))chunks.add(new URL(r.url()).pathname);});
  const sqlRequest=async(text,caret=text.length)=>{
    await p.keyboard.press("Escape");await write(p,text);await p.keyboard.press("Home");
    for(let i=0;i<caret;i++)await p.keyboard.press("ArrowRight");
    await p.keyboard.press("Control+Space");
  };
  const rows=p.locator(".suggest-widget.visible .monaco-list-row"),result=rows.filter({hasText:'Order"Number'}).first();
  const mode=v=>p.evaluate(s=>{window.columnFixture.mode=s;},v);
  const count=()=>p.evaluate(()=>window.columnFixture.calls.length);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,describeColumns].map(f=>"("+f.toString()+")();").join("")});
    await p.goto(origin);await button(p,"type_cases").waitFor();
    assert(![...chunks].some(n=>/\/(?:sql-editor|sqlite-workbench|connection-sheet|export-jobs)-/.test(n)),"A deferred feature loaded on initial Explorer paint");
    await openTab(p);const source='SELECT r. FROM "Mixed.Schema"."Order""Rows" AS r';
    await sqlRequest(source,9);await result.waitFor();assert.equal(await p.evaluate(()=>window.columnFixture.calls.at(-1).table),'Order"Rows');
    assert.equal((await calls(p,"editor_open")).length,0,"Column lookup allocated a SQL editor session");
    await result.dblclick();await button(p,"Run all").click();await p.waitForFunction(()=>window.sqlCalls.some(c=>c.command==="editor_start"));
    assert.equal((await calls(p,"editor_start")).at(-1).source,'SELECT r."Order""Number" FROM "Mixed.Schema"."Order""Rows" AS r');
    await sqlRequest('SELECT "Mixed.Schema"."Order""Rows".');await result.waitFor();
    const cte='WITH local_rows AS (SELECT id AS ident FROM "Mixed.Schema"."Order""Rows") SELECT local_rows. FROM local_rows';
    const beforeCte=await count();
    await sqlRequest(cte,cte.indexOf(". FROM")+1);
    await rows.filter({hasText:"ident"}).first().waitFor();
    assert.equal(await count(),beforeCte,"Explicit CTE projected columns are local to the draft");
    const probes=[["SELECT * FROM notpublic.ty"],["SELECT * FROM \"PUBLIC\".ty"],
      ["SELECT '; r.' FROM \"Mixed.Schema\".\"Order\"\"Rows\" AS r",12],
      ["SELECT $$r.;$$ FROM \"Mixed.Schema\".\"Order\"\"Rows\" AS r",11],
      ["SELECT /* outer /* nested */ r. */ 1",31],["SELECT r. FROM (SELECT * FROM \"Mixed.Schema\".\"Order\"\"Rows\") AS r",9]];
    const common='WITH r AS (SELECT * FROM "Mixed.Schema"."Order""Rows") SELECT r.';
    probes.push([common],[source.replace("AS r","AS r JOIN public.other AS r"),9],[source+"(renamed)",9],[source+", public.other AS r",9]);
    for(const [q,at] of probes){
      const before=await count();await sqlRequest(q,at??q.length);await p.waitForTimeout(90);assert.equal(await count(),before,q);assert.equal(await rows.count(),0,q);
    }
    for(const failure of ["denied","stale"]){
      await mode(failure);const before=await count();await sqlRequest(source,9);await p.waitForFunction(n=>window.columnFixture.calls.length>n,before);
      await p.waitForTimeout(70);assert.equal(await rows.count(),0,failure);
    }
    await mode("held");await sqlRequest(source,9);await p.waitForFunction(()=>!!window.columnFixture.resume);
    await write(p,"SELECT 1");await p.evaluate(()=>window.columnFixture.resume());await p.waitForTimeout(120);assert.equal(await result.count(),0);
    await button(p,"New connection").click();await p.getByRole("dialog").waitFor();
    assert([...chunks].some(n=>/\/connection-sheet-/.test(n)),"Real connection editor did not load on demand");
    console.log("Compiled PostgreSQL metadata completion passed exact qualified table and alias access before opening Table Data, lossless quoted insertion, denied/stale IPC and edited-before-reply. Cold Explorer deferred Monaco, SQLite, connection setup and export panels.");
  }finally{await p.close();}
}
