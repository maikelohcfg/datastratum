import assert from "node:assert/strict";
import {closeReviewHost} from "../scripts/table-data-browser.mjs";

// Exercise the desktop workbench through its native command surface. The independent
// PostgreSQL fixture verifies actual catalog preservation, locks and transactions.
function bridge() {
  window.isTauri=true;
  const table="Shipment Items",schema="dispatch";
  const target={connectionId:"profile-A",connectionRevision:3,sessionId:crypto.randomUUID(),schema,database:"fixture_db",connectionName:"Fixture staging",
    environment:"Staging",host:"localhost",port:5432,engine:"PostgreSQL 16",transaction:"Idle"};
  const f=window.designerFixture={target,table,connected:true,mode:"",verify:"expected",calls:[],count:0,denied:false,readOnly:false,unavailableData:false};
  const source=()=>({connectionId:target.connectionId,connectionRevision:target.connectionRevision,sessionId:target.sessionId,database:target.database,schema,table});
  const col=(name,nativeType,nullable,expression)=>({name,nativeType,nullable,expression});
  const cols=[col("id","bigint",false,null),col("quantity","integer",false,"1"),col("total","numeric(12,2)",true,"price * quantity")];
  const base=()=>({schema,table,database:"fixture_db",role:f.denied?"ds_reader":"ds_designer",login:"ds_auth",serverVersion:"16.16 (Debian)",maxIdentifierBytes:63,
    canAlter:!f.denied&&!f.readOnly,fingerprint:"baseline-fingerprint",columns:cols,definitions:[{kind:"constraint",name:"quantity_positive",definition:"CHECK (quantity > 0)"},
      {kind:"index",name:"quantity_index",definition:"CREATE INDEX quantity_index ON dispatch.orders (quantity) INCLUDE (id)"},
      {kind:"column",name:"total",definition:"numeric(12,2) GENERATED ALWAYS AS (price * quantity) STORED"},
      {kind:"comment",name:table,definition:"Shipping quantities."}]});
  const err=(kind,message,sqlstate=null)=>({kind,message,sqlstate});
  const quote=id=>'"'+id.replaceAll('"','""')+'"';
  const sql=d=>['ALTER TABLE ONLY '+quote(schema)+'.'+quote(table)+'\n  ADD COLUMN '+quote(d.column)+' '+d.dataType+';'].concat(d.uniqueName===null?[]:[
    'ALTER TABLE ONLY '+quote(schema)+'.'+quote(table)+'\n  ADD CONSTRAINT '+quote(d.uniqueName)+' UNIQUE ('+quote(d.column)+');']);
  const saved=()=>JSON.parse(sessionStorage.getItem("designer-run")||"null");
  const save=v=>sessionStorage.setItem("designer-run",JSON.stringify(v));
  let v=null;
  window.__TAURI_INTERNALS__={async invoke(cmd,args={}) {
    f.calls.push({cmd,args:structuredClone(args)});
    if(cmd==="workbench_context")return f.connected?{state:"connected",target:{...target}}:{state:"profile_closed",changed:true};
    if(["shell_ready","profiles_list","export_list","export_jobs_list"].includes(cmd))return [];
    if(cmd==="schema_objects")return {schema,context:{...target,operationId:"browse"},objects:[{name:table,kind:"BASE TABLE"}],nextAfter:null};
    if(cmd==="table_open"){
      if(f.unavailableData)throw err("unavailable","Table Data unavailable.");
      return {...target,name:table,kind:"table",role:"ds_reader",columns:[{number:1,name:"id",nativeType:"bigint",nullable:false}],tabId:"data-tab",foreignKeys:[],keyColumns:[1],canInsert:false,canUpdate:false,canDelete:false,readOnlyReason:null};
    }
    if(cmd==="table_draft")return {version:0,changes:[]};
    if(cmd==="table_page")return {rows:[],hasMore:false,nextCursor:null};
    if(cmd==="table_available")return true;
    if(["table_close","table_release"].includes(cmd))return null;
    if(!cmd.startsWith("pg_designer_"))throw Error(cmd);
    for(const [k,val] of Object.entries(source())) if(args.source[k]!==val)throw Error("wrong source "+k);
    if(cmd==="pg_designer_open"){
      if(f.mode==="limit")throw err("limit","The table definition exceeds the native size limit.");
      const existing=saved();
      v=!args.fresh && existing?{...existing,source:source()}:{phase:"draft",baselineId:crypto.randomUUID(),reviewId:null,source:source(),baseline:base(),verification:"unchecked",observed:null,
        error:f.denied?err("denied","The effective role cannot alter this table.","42501"):null,draft:null,sql:[]};
      return structuredClone(v);
    }
    if(cmd==="pg_designer_preview" || cmd==="pg_designer_review"){
      if(args.baselineId!==v.baselineId)throw Error("wrong baseline");
      const d=structuredClone(args.draft);
      if([d.column,d.uniqueName].some(n=>n!==null && new TextEncoder().encode(n).length>63))throw err("invalid","Enter a name of 1–63 UTF-8 bytes.");
      if(cols.some(c=>d.column===c.name))throw err("invalid","A column already has this exact name.");
      if(d.uniqueName==="other_table_index")throw err("invalid","That index name is already in use.");
      const statements=sql(d);
      if(cmd==="pg_designer_preview"){
        if(f.mode==="delay-preview" && d.column==="old"){await new Promise(resolve=>{f.resolvePreview=resolve;});}
        return statements;
      }
      const reviewed={...v,phase:"reviewed",draft:d,sql:statements,reviewId:crypto.randomUUID()};
      if(f.mode==="wrong-review"){return {...reviewed,source:{...source(),database:"unrelated"}};}
      if(f.mode==="changed-sql"){return {...reviewed,sql:statements.map(s=>s+" /* changed */")};}
      v=reviewed;return structuredClone(v);
    }
    if(args.reviewId!==v.reviewId || Object.hasOwn(args,"sql") || Object.hasOwn(args,"draft"))throw Error("incorrect capability or payload");
    if(cmd==="pg_designer_apply"){
      if(v.phase!=="reviewed")throw Error("write replay");
      if(f.mode==="expired")throw err("expired","The review expired before admission.");
      if(f.mode==="lost-preflight")throw err("busy","Could not send.");
      const phase=f.mode==="lost-ack" || f.mode==="lost-status"?"unknown":f.mode==="lock" || f.mode==="drift"?"failed":f.mode==="progress"?"committing":"committed";
      v={...v,phase,error:f.mode==="lock"?err("database","The lock timed out.","55P03"):f.mode==="drift"?err("stale","The quantity default changed."):null};
      save(v);if(phase==="unknown")throw err("unavailable","Lost response");
    }else if(cmd==="pg_designer_status"){
      if(f.mode==="expired")throw err("expired","The review has no admitted operation.");
      if(f.mode==="lost-status")throw err("unavailable","The native receipt is temporarily unavailable.");
      if(v.phase==="committing"){v={...v,phase:"committed"};save(v);}
    }else if(cmd==="pg_designer_verify"){
      if(!["unknown","committed"].includes(v.phase))throw Error("unsettled receipt");
      const o=structuredClone(v.baseline);o.fingerprint="observed-"+f.verify;
      if(["expected","different"].includes(f.verify)){
        o.columns.push(col(v.draft.column,v.draft.dataType,true,f.verify==="different"?"later_default":null));
        if(v.draft.uniqueName!==null)o.definitions.push({kind:"constraint",name:v.draft.uniqueName,definition:"UNIQUE ("+quote(v.draft.column)+")"},
          {kind:"index",name:v.draft.uniqueName,definition:"CREATE UNIQUE INDEX "+quote(v.draft.uniqueName)});
      }
      v={...v,verification:f.verify,observed:["expected","original","different"].includes(f.verify)?o:null,
        error:f.verify==="unavailable"?err("unavailable","The fresh connection could not be opened."):null};
      save(v);
    }else throw Error(cmd);
    return structuredClone(v);
  }};
}

export async function verifyTableDesigner(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);await page.addInitScript(closeReviewHost);await page.addInitScript(bridge);
  // The window close check sees unsent edits, reviewed or applied DDL and unknown outcomes.
  const unfinished=expected=>page.waitForFunction(expected=>!!window.closeReview.pending()===expected,expected);
  const panel=page.getByRole("region",{name:"PostgreSQL table designer"}),dialog=page.getByRole("dialog",{name:"Apply this table change?"});
  const btn=(name,scope=panel)=>scope.getByRole("button",{name,exact:true});
  const note=(value,scope=panel)=>scope.getByText(value,{exact:true}).first().waitFor();
  const calls=cmd=>page.evaluate(cmd=>window.designerFixture.calls.filter(c=>c.cmd===cmd).length,cmd);
  const set=fields=>page.evaluate(fields=>Object.assign(window.designerFixture,fields),fields);
  const name=panel.getByLabel("Column name",{exact:true}),select=panel.getByLabel("Native type");
  const sql=()=>panel.getByLabel("Exact SQL",{exact:true}).innerText();
  const open=async(structure=false)=>{
    await btn("Shipment Items",page.getByRole("complementary",{name:"Workspace navigation"})).click();
    if(structure)await page.getByRole("tab",{name:"Structure",exact:true}).click();
    await btn("Open table designer",page).click();await panel.waitFor();
  };
  const nextReview=async()=>{await btn("Review SQL…").click();await note("Review SQL");};
  const confirm=async()=>{await btn("Review and apply…").click();await dialog.waitFor();assert(await btn("Cancel",dialog).evaluate(el=>el===document.activeElement));};
  const apply=async()=>{await confirm();await btn("Apply reviewed DDL",dialog).click();};
  const fresh=async(fields={})=>{
    await page.setViewportSize({width:1440,height:900});
    await page.evaluate(()=>sessionStorage.clear());await page.reload();await set(fields);await open();
  };
  const draft=async(n="notes")=>{await name.fill(n);await nextReview();};
  try {
    await page.goto(origin);await open(true);await note("Add a column");assert(await btn("Review SQL…").isDisabled());await unfinished(false);
    await panel.locator("summary").click();await note("numeric(12,2) GENERATED ALWAYS AS (price * quantity) STORED");
    await note("CHECK (quantity > 0)");await note("Shipping quantities.");assert(!await panel.getByRole("textbox",{name:"Exact SQL"}).count());
    await name.fill("quantity");await note("A column already has this exact name.");await unfinished(true);
    await name.fill("北".repeat(22));await note("Enter a name of 1–63 UTF-8 bytes.");
    await set({mode:"delay-preview"});await name.fill("old");await page.waitForFunction(()=>!!window.designerFixture.resolvePreview);
    await name.fill('Ref "B"');await select.selectOption("bigint");const unique=panel.getByLabel("Add a UNIQUE constraint");
    await unique.check();const constraint=panel.getByLabel("Constraint name");await constraint.fill("other_table_index");await note("That index name is already in use.");
    await constraint.fill('U "B"');await page.waitForFunction(()=>document.querySelector("pre.dsnr-code")?.textContent.includes('UNIQUE ("Ref ""B""")'));
    await page.evaluate(()=>window.designerFixture.resolvePreview());assert((await sql()).includes('ADD COLUMN "Ref ""B""" bigint;'));
    await set({mode:"wrong-review"});await btn("Review SQL…").click();await note("Designer request unavailable");assert.equal(await btn("Review and apply…").count(),0);
    await set({mode:"changed-sql"});await btn("Review SQL…").click();await note("Designer request unavailable");assert.equal(await btn("Review and apply…").count(),0);
    await set({mode:""});await nextReview();const exact=await sql();await confirm();assert.equal(await dialog.getByLabel("Exact SQL").innerText(),exact);
    for(const expected of ["Fixture staging · Revision 3","fixture_db",'dispatch."Shipment Items"',"ds_designer","ACCESS EXCLUSIVE"])await note(expected,dialog);
    await page.keyboard.press("Escape");assert.equal(await dialog.count(),0);assert(await btn("Review and apply…").evaluate(el=>el===document.activeElement));
    await btn("Edit column").click();assert.equal(await name.inputValue(),'Ref "B"');await unique.uncheck();await nextReview();assert(!(await sql()).includes("UNIQUE"));
    for(const [width,height] of [[1440,900],[1100,700],[820,630],[760,500],[620,700],[390,844],[360,640]]){
      await page.setViewportSize({width,height});await btn("Edit column").click();assert(await panel.evaluate(el=>el.querySelector(".snap-scroll").scrollWidth<=el.querySelector(".snap-scroll").clientWidth+1),"Draft overflow "+width);
      await nextReview();assert(await panel.evaluate(el=>el.querySelector(".snap-scroll").scrollWidth<=el.querySelector(".snap-scroll").clientWidth+1),"Review overflow "+width);
      await confirm();const box=await dialog.boundingBox();assert(box.x>=0 && box.width<=width && box.height<=height,"Confirmation overflow "+width);await btn("Cancel",dialog).click();
    }
    assert.equal(await calls("pg_designer_apply"),0);await page.setViewportSize({width:1440,height:900});await btn("Edit column").click();
    await unique.check();await constraint.fill("new_unique");await nextReview();await set({mode:"progress"});await apply();await note("Commit acknowledged");await unfinished(true);
    assert.equal(await calls("pg_designer_apply"),1);assert.equal(await calls("pg_designer_verify"),0);
    await btn("Verify from fresh session").click();await note("Reviewed table shape observed");await note('UNIQUE ("Ref ""B""")');await note('CREATE UNIQUE INDEX "new_unique"');
    await btn("Inspect native definitions").click();await note("Shipping quantities.");
    await btn("Start new design").click();await note("Add a column");assert.equal(await name.inputValue(),"");await unfinished(false);
    await set({mode:"lock"});await draft();await apply();await note("Table lock timed out");assert((await panel.innerText()).includes("55P03"));
    await btn("Return to draft").click();await note("Add a column");await set({mode:"drift"});await nextReview();await apply();await note("Table changed before DDL");
    await btn("Inspect current table").click();await note("Add a column");
    await fresh({readOnly:true,unavailableData:true});await note("Table changes unavailable");
    await note("Read only");await note("Connected as ds_designer.");await note("This connection can inspect the table’s definition.");
    await note("Shipping quantities.");
    assert.equal(await name.count(),0);assert.equal(await btn("Review SQL…").count(),0);assert.equal(await calls("pg_designer_preview"),0);
    await fresh({denied:true,unavailableData:true});await note("Table changes unavailable");
    await note("The effective role cannot alter this table. · SQLSTATE 42501");assert.equal(await name.count(),0);
    await fresh({mode:"limit"});await note("The table definition exceeds the native size limit.");assert.equal(await btn("Review SQL…").count(),0);
    await set({mode:"expired"});await btn("Read current table").click();await draft();await apply();await note("SQL review expired");
    assert.equal(await btn("Verify from fresh session").count(),0);assert.equal(await btn("Review and apply…").count(),0);
    assert.equal(await panel.getByText("Receipt unconfirmed",{exact:true}).count(),0);assert.equal(await calls("pg_designer_apply"),1);
    await set({mode:"lost-preflight"});await btn("Read current table").click();await note("Add a column");assert.equal(await calls("pg_designer_apply"),1);
    await nextReview();await apply();await note("Apply not confirmed");assert.equal(await calls("pg_designer_apply"),2);
    await set({mode:"lost-status"});await apply();await note("Check transaction receipt");assert.equal(await btn("Review and apply…").count(),0);
    await set({mode:"lost-ack"});await btn("Read transaction receipt").click();await note("Commit outcome unknown");assert.equal(await calls("pg_designer_apply"),3);await unfinished(true);
    await page.evaluate(()=>{window.designerFixture.connected=false;window.dispatchEvent(new Event("focus"));});await note("Designer connection unavailable");
    assert((await panel.innerText()).includes("ADD COLUMN"));assert.equal(await btn("Verify from fresh session").count(),0);
    await page.reload();await open();await note("Commit outcome unknown");assert.equal(await calls("pg_designer_apply"),0);
    await set({verify:"writer_active"});await btn("Verify from fresh session").click();await note("Original writer still active");assert.equal(await btn("Start new design").count(),0);
    await set({verify:"unavailable"});await btn("Verify from fresh session").click();await note("Fresh session unavailable");
    await set({verify:"original"});await btn("Verify from fresh session").click();await note("Original table shape observed");assert.equal(await calls("pg_designer_apply"),0);
    await fresh({mode:"lost-ack",verify:"different"});await draft();await apply();await note("Commit outcome unknown");await btn("Verify from fresh session").click();
    await note("Table differs from both reviewed shapes");assert((await panel.innerText()).includes("later_default"));assert.equal(await calls("pg_designer_apply"),1);
    console.log("PostgreSQL table designer passed · typed native previews, immutable SQL and target, explicit apply, read-only and lock states, drift, durable unknown receipts, fresh verification, keyboard and seven widths.");
  }finally{await page.close();}
}
