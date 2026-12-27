import assert from "node:assert/strict";

// Exercise table creation through the desktop's native command surface. The PostgreSQL
// fixture (crates/postgres/tests/designer_fixture.py) proves the statements themselves.
export function bridge() {
  window.isTauri=true;
  const schema="dispatch",taken="Shipment Items";
  const target={connectionId:"profile-A",connectionRevision:3,sessionId:crypto.randomUUID(),schema,database:"fixture_db",connectionName:"Fixture staging",
    environment:"Staging",host:"localhost",port:5432,engine:"PostgreSQL 16",transaction:"Idle"};
  const f=window.createFixture={target,mode:"",verify:"expected",denied:false,readOnly:false,calls:[],created:[]};
  const err=(kind,message,sqlstate=null)=>({kind,message,sqlstate});
  const quote=id=>'"'+id.replaceAll('"','""')+'"';
  const native=c=>c.dataType==="varchar"?"character varying"+(c.length?"("+c.length+")":""):c.dataType==="timestamptz"?"timestamp with time zone":c.dataType;
  const fallback=d=>d===null?"":d.kind==="literal"?" DEFAULT '"+d.value.replaceAll("'","''")+"'":d.kind==="now"?" DEFAULT now()":" DEFAULT NULL";
  function sql(table,t) {
    const inKey=n=>!!t.primaryKey?.columns.includes(n);
    const lines=t.columns.map(c=>quote(c.name)+" "+native(c)+(c.identity?" GENERATED "+(c.identity==="always"?"ALWAYS":"BY DEFAULT")+" AS IDENTITY":"")+fallback(c.default)+(!c.nullable || inKey(c.name)?" NOT NULL":""));
    if(t.primaryKey)lines.push("CONSTRAINT "+quote(table+"_pkey")+" PRIMARY KEY ("+t.primaryKey.columns.map(quote).join(", ")+")");
    for(const u of t.uniques)lines.push("CONSTRAINT "+quote(table+"_"+u.columns.join("_")+"_key")+" UNIQUE ("+u.columns.map(quote).join(", ")+")");
    const qualified=quote(schema)+"."+quote(table);
    return ["CREATE TABLE "+qualified+" (\n  "+lines.join(",\n  ")+"\n);"].concat(t.comment?["COMMENT ON TABLE "+qualified+" IS '"+t.comment+"';"]:[]);
  }
  // A vacancy lists the default privileges the new table would start with.
  const base=(table,columns=[],definitions=columns.length?[]:f.privileges??[])=>({schema,table,database:"fixture_db",role:f.denied?"ds_reader":"ds_designer",login:"ds_auth",serverVersion:"16.16 (Debian)",
    maxIdentifierBytes:63,canAlter:!f.denied&&!f.readOnly,fingerprint:columns.length?"table-fingerprint":"absent",columns,definitions});
  const observed=(table,t)=>base(table,t.columns.map(c=>({name:c.name,nativeType:native(c),nullable:c.nullable && !t.primaryKey?.columns.includes(c.name),
    expression:c.default?.kind==="literal"?"'"+c.default.value+"'":c.default?.kind==="now"?"now()":null})),
    (t.primaryKey?[{kind:"constraint",name:table+"_pkey",definition:"PRIMARY KEY ("+t.primaryKey.columns.map(quote).join(", ")+")"}]:[])
      .concat(t.uniques.map(u=>({kind:"constraint",name:table+"_"+u.columns.join("_")+"_key",definition:"UNIQUE ("+u.columns.map(quote).join(", ")+")"}))));
  const saved=()=>JSON.parse(sessionStorage.getItem("create-run")||"null");
  const save=v=>sessionStorage.setItem("create-run",JSON.stringify(v));
  let v=null;
  window.__TAURI_INTERNALS__={async invoke(cmd,args={}) {
    f.calls.push({cmd,args:structuredClone(args)});
    if(cmd==="workbench_context")return {state:"connected",target:{...target}};
    if(["shell_ready","profiles_list","export_list","export_jobs_list"].includes(cmd))return [];
    if(cmd==="schema_objects")return {schema,context:{...target,operationId:"browse"},objects:[taken,...f.created].map(name=>({name,kind:"BASE TABLE"})),nextAfter:null};
    if(!cmd.startsWith("pg_designer_"))throw Error(cmd);
    const source={connectionId:target.connectionId,connectionRevision:target.connectionRevision,sessionId:target.sessionId,database:target.database,schema};
    for(const [k,val] of Object.entries(source)) if(args.source[k]!==val)throw Error("wrong source "+k);
    const table=args.source.table;
    if(cmd==="pg_designer_open"){
      if(typeof args.create!=="boolean")throw Error("missing create flag");
      const exists=table===taken || f.created.includes(table);
      const prior=saved();
      // A receipt is settled once it failed or a fresh session established the outcome.
      const settled=prior && (prior.phase==="failed" || ["expected","original","different"].includes(prior.verification));
      if(args.create && prior && prior.source.table===table && (!args.fresh || !settled))return structuredClone(v={...prior,source:args.source});
      if(args.create && exists)throw err("database","A table, view, index, sequence or type named "+table+" already exists in this schema.","42P07");
      if(!args.create && !exists)throw err("stale","The table no longer exists.");
      const made=prior && prior.source.table===table?prior.draft.create:null;
      v={phase:"draft",baselineId:crypto.randomUUID(),reviewId:null,source:args.source,baseline:args.create || !made?base(table):observed(table,made),verification:"unchecked",observed:null,error:null,draft:null,sql:[]};
      return structuredClone(v);
    }
    if(cmd==="pg_designer_preview" || cmd==="pg_designer_review"){
      if(args.baselineId!==v.baselineId || table!==v.source.table)throw Error("wrong baseline");
      const d=structuredClone(args.draft),t=d.create;
      if(!t || d.column!=="" || d.uniqueName!==null)throw Error("not a table creation");
      if(new Set(t.columns.map(c=>c.name)).size!==t.columns.length)throw err("invalid","A column already has this exact name.");
      for(const c of t.columns)if(c.dataType==="integer" && c.default?.kind==="literal" && !/^-?\d+$/.test(c.default.value.trim()))
        throw err("limit","Enter a whole number that fits integer for this column's default.");
      const statements=sql(table,t);
      if(cmd==="pg_designer_preview")return statements;
      v={...v,phase:"reviewed",draft:d,sql:statements,reviewId:crypto.randomUUID()};return structuredClone(v);
    }
    if(args.reviewId!==v.reviewId || Object.hasOwn(args,"sql") || Object.hasOwn(args,"draft"))throw Error("incorrect capability or payload");
    if(cmd==="pg_designer_apply"){
      if(v.phase!=="reviewed")throw Error("write replay");
      const phase=f.mode==="lost-ack"?"unknown":f.mode==="taken"?"failed":"committed";
      v={...v,phase,error:f.mode==="taken"?err("database","A table, view, index, sequence or type named "+table+" already exists in this schema.","42P07"):null};
      if(phase==="committed")f.created.push(table);
      save(v);if(phase==="unknown")throw err("unavailable","Lost response");
    }else if(cmd==="pg_designer_verify"){
      if(!["unknown","committed"].includes(v.phase))throw Error("unsettled receipt");
      // "moved": the created relation now has another name. "other": something else holds the name and is not read.
      const seen=f.verify==="original"?base(table):f.verify==="moved"?base(table+"_archived"):f.verify==="other"?null:observed(table,v.draft.create);
      if(f.verify==="different")seen.columns.push({name:"outside",nativeType:"text",nullable:true,expression:null});
      v={...v,verification:["moved","other"].includes(f.verify)?"different":f.verify,observed:seen};save(v);
    }else if(cmd!=="pg_designer_status")throw Error(cmd);
    return structuredClone(v);
  }};
}

export async function verifyTableCreate(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);await page.addInitScript(bridge);
  const panel=page.getByRole("region",{name:"PostgreSQL table designer"}),dialog=page.getByRole("dialog",{name:"Create this table?"});
  const side=page.getByRole("complementary",{name:"Workspace navigation"});
  const btn=(name,scope=panel)=>scope.getByRole("button",{name,exact:true});
  const note=(value,scope=panel)=>scope.getByText(value,{exact:true}).first().waitFor();
  const field=(what,n)=>panel.getByLabel(what+" for column "+n,{exact:true});
  const calls=cmd=>page.evaluate(cmd=>window.createFixture.calls.filter(c=>c.cmd===cmd).length,cmd);
  const set=fields=>page.evaluate(fields=>Object.assign(window.createFixture,fields),fields);
  const sql=()=>panel.getByLabel("Exact SQL",{exact:true}).innerText();
  const shown=text=>page.waitForFunction(text=>document.querySelector("pre.dsnr-code")?.textContent.includes(text),text);
  const name=async table=>{await panel.getByLabel("Table name",{exact:true}).fill(table);await btn("Continue").click();};
  const start=async(table,fields={})=>{
    await page.evaluate(()=>sessionStorage.clear());await page.reload();await set(fields);
    await btn("New table…",side).click();await note("Name the table");await name(table);
  };
  const fits=()=>panel.evaluate(el=>el.querySelector(".snap-scroll").scrollWidth<=el.querySelector(".snap-scroll").clientWidth+1);
  try {
    await page.goto(origin);await btn("New table…",side).click();await note("Name the table");
    assert(await btn("Continue").isDisabled());assert.equal(await calls("pg_designer_open"),0);
    // An occupied name is refused by the native check before any column is entered.
    await name("Shipment Items");await note("Designer request unavailable");assert((await panel.innerText()).includes("42P07"));
    await btn("Choose another name").click();await name('Parcel "Log"');await note("Create a table");
    assert(await page.getByRole("tab",{name:'New table · Parcel "Log"'}).isVisible());
    await shown('"id" bigint GENERATED ALWAYS AS IDENTITY NOT NULL');assert((await sql()).startsWith('CREATE TABLE "dispatch"."Parcel ""Log""" ('));
    assert(await field("Required",1).isDisabled());assert(await field("Default",1).isDisabled());assert(await field("Unique",1).isDisabled());
    assert(await btn("Remove column 1").isDisabled());

    await btn("Add column").click();await note("Name every column and enter each default value.");assert(await btn("Review SQL…").isDisabled());
    await field("Name",2).fill("id");await note("A column already has this exact name.");
    await field("Name",2).fill("label");await field("Type",2).selectOption("varchar");await field("Length",2).fill("80");
    await field("Default",2).selectOption("literal");await field("Default value",2).fill("it's new");await field("Unique",2).check();await field("Required",2).check();
    assert.equal(await field("Default",2).locator("option",{hasText:"NULL"}).count(),0);
    await btn("Add column").click();await field("Name",3).fill("created");await field("Type",3).selectOption("timestamptz");await field("Default",3).selectOption("now");
    await btn("Add column").click();await field("Name",4).fill("count");await field("Type",4).selectOption("integer");
    await field("Default",4).selectOption("literal");await field("Default value",4).fill("many");await note("Enter a whole number that fits integer for this column's default.");
    await btn("Remove column 4").click();await panel.getByLabel("Table comment",{exact:true}).fill("Parcels");
    await shown("COMMENT ON TABLE");await shown('"label" character varying(80) DEFAULT \'it\'\'s new\' NOT NULL');
    const column=(name,dataType,more={})=>({name,dataType,length:null,precision:null,scale:null,nullable:true,default:null,identity:null,...more});
    const expected={column:"",dataType:"text",uniqueName:null,length:null,precision:null,scale:null,default:null,create:{
      columns:[column("id","bigint",{nullable:false,identity:"always"}),column("label","varchar",{length:80,nullable:false,default:{kind:"literal",value:"it's new"}}),
        column("created","timestamptz",{default:{kind:"now"}})],
      primaryKey:{name:null,columns:["id"]},uniques:[{name:null,columns:["label"]}],comment:"Parcels"}};
    assert.deepEqual(await page.evaluate(()=>window.createFixture.calls.filter(c=>c.cmd==="pg_designer_preview").at(-1).args.draft),expected);

    // Renaming keeps the columns and reads a new native baseline for the new name.
    await btn("Rename…").click();await note("Name the table");await name("parcel_log");await note("Create a table");
    assert.equal(await field("Name",2).inputValue(),"label");assert(await field("Unique",2).isChecked());await shown('CREATE TABLE "dispatch"."parcel_log" (');
    for(const [width,height] of [[1440,900],[1100,700],[820,630],[760,500],[620,700],[390,844],[360,640]]){
      await page.setViewportSize({width,height});assert(await fits(),"Draft overflow "+width);
    }
    await page.setViewportSize({width:1440,height:900});
    await note("Owner only · no default privileges");
    await btn("Review SQL…").click();await note("Review SQL");const exact=await sql();assert.equal(await calls("pg_designer_apply"),0);
    await note("Owner only · no default privileges");
    assert.deepEqual(await page.evaluate(()=>window.createFixture.calls.filter(c=>c.cmd==="pg_designer_review").at(-1).args.draft),expected);
    await btn("Edit table").click();assert.equal(await field("Name",3).inputValue(),"created");await btn("Review SQL…").click();await note("Review SQL");
    await btn("Review and apply…").click();await dialog.waitFor();assert(await btn("Cancel",dialog).evaluate(el=>el===document.activeElement));
    assert.equal(await dialog.getByLabel("Exact SQL").innerText(),exact);
    for(const text of ["Fixture staging · Revision 3","fixture_db","dispatch.parcel_log","ds_designer","Not changed"])await note(text,dialog);
    await page.keyboard.press("Escape");assert.equal(await dialog.count(),0);assert.equal(await calls("pg_designer_apply"),0);
    await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();await note("Commit acknowledged");assert.equal(await calls("pg_designer_apply"),1);
    await btn("Verify from fresh session").click();await note("Reviewed table created");await note("character varying(80) · required · default 'it's new'");
    assert((await panel.innerText()).includes('parcel_log_pkey · PRIMARY KEY ("id")'));
    // The verified table continues in the ordinary designer and appears in the Explorer.
    const reads=await calls("schema_objects");await btn("Design this table").click();await note("Add a column");
    await btn("parcel_log",side).waitFor();assert(await calls("schema_objects")>reads);
    assert(await page.getByRole("tab",{name:"Table designer · parcel_log"}).isVisible());
    assert.equal(await page.evaluate(()=>window.createFixture.calls.filter(c=>c.cmd==="pg_designer_open").at(-1).args.create),false);

    await start("late",{mode:"taken"});await note("Create a table");await btn("Add column").click();await field("Name",2).fill("note");
    await btn("Review SQL…").click();await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();
    await note("Name already in use");assert((await panel.innerText()).includes("42P07"));
    await set({mode:""});await btn("Return to draft").click();await note("Create a table");assert.equal(await field("Name",2).inputValue(),"note");

    await start("unsure",{mode:"lost-ack",verify:"original"});await note("Create a table");await btn("Review SQL…").click();
    await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();await note("Commit outcome unknown");
    await page.reload();await btn("New table…",side).click();await name("unsure");await note("Commit outcome unknown");assert.equal(await calls("pg_designer_apply"),0);
    // A free name after an unacknowledged COMMIT is not presented as proof that nothing was committed.
    await set({mode:"lost-ack",verify:"original"});await btn("Verify from fresh session").click();await note("No table has this name");
    const unproven=await panel.innerText();
    assert(unproven.includes("Either PostgreSQL did not commit the creation, or the table was dropped afterwards."));
    assert(unproven.includes("The original commit acknowledgement remains unknown."));assert(!unproven.includes("Nothing was committed"));
    assert.equal(await btn("Design this table").count(),0);await btn("Return to draft").click();await note("Create a table");
    await set({verify:"different"});await btn("Review SQL…").click();await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();
    await note("Commit outcome unknown");await btn("Verify from fresh session").click();await note("A different table has this name");
    await btn("Choose another name").click();await note("Name the table");

    // The created table is followed by its identity: a rename is reported with the name it has now.
    await start("renamed",{mode:"lost-ack",verify:"moved",privileges:[{kind:"default privilege",name:"this schema",definition:"{ds_reader=r/ds_designer}"}]});
    await note("Create a table");await btn("Review SQL…").click();await note("Review SQL");
    const granted=await panel.innerText();assert(granted.includes("Default privileges of role ds_designer apply"));assert(granted.includes("this schema · {ds_reader=r/ds_designer}"));
    await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();await note("Commit outcome unknown");
    await btn("Verify from fresh session").click();await note("The created table has another name");
    assert((await panel.innerText()).includes("The table this review created is now dispatch.renamed_archived."));
    assert.equal(await btn("Inspect native definitions").count(),0);assert.equal(await btn("Design this table").count(),0);
    // Something else holding the name is reported without being read.
    await start("shadowed",{mode:"lost-ack",verify:"other"});await note("Create a table");await btn("Review SQL…").click();
    await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();await note("Commit outcome unknown");
    await btn("Verify from fresh session").click();await note("Something else has this name");
    await btn("Choose another name").click();await note("Name the table");
    // An acknowledged creation whose table is gone is reported as dropped, not as never created.
    await start("dropped",{mode:"",verify:"original"});await note("Create a table");await btn("Review SQL…").click();
    await btn("Review and apply…").click();await btn("Apply reviewed DDL",dialog).click();await note("Commit acknowledged");
    await btn("Verify from fresh session").click();await note("The created table no longer exists");

    await start("read_only",{readOnly:true});await note("Table creation unavailable");
    await note("Read only");await note("Connected as ds_designer.");await note("This connection cannot create a table in the selected schema.");
    assert.equal(await btn("Review SQL…").count(),0);assert.equal(await field("Name",1).count(),0);assert.equal(await calls("pg_designer_preview"),0);
    await start("forbidden",{denied:true});await note("Table creation unavailable");
    assert.equal(await btn("Review SQL…").count(),0);assert.equal(await field("Name",1).count(),0);
    await page.keyboard.press((process.platform==="darwin"?"Meta":"Control")+"+k");
    await page.getByRole("textbox",{name:"Search commands"}).fill("New table");await page.keyboard.press("Enter");
    assert.equal(await page.getByRole("tab",{name:"New table",exact:true}).count(),1);
    console.log("PostgreSQL table creation passed · native name check, typed columns, keys and defaults, rename, exact SQL review, explicit apply, occupied name, unknown outcome, fresh verification, adoption and seven widths.");
  }finally{await page.close();}
}
