import assert from "node:assert/strict";

export function analyticsHost() {
  window.isTauri=true;
  const fixture=window.analysisFixture={calls:[],cancellable:false,completionWins:false,lose:null,nextError:"",cancelPicker:false,statusOffline:false,holdStatus:false,release:null};
  const uid=()=>crypto.randomUUID(), clone=structuredClone;
  let workspace=null,picked=null,review=null,finish=null,openRequest=null;
  const definitions=[],column=(name,nativeType)=>({name,nativeType}),val=(kind,value)=>({kind,value});
  const pg=[column("id","INTEGER"),column("exact_integer","BIGINT"),column("amount","DECIMAL(30,8)"),column("notes","VARCHAR")];
  const db=[column("id","INTEGER"),column("region","VARCHAR")];
  const data=[[val("int64","1"),val("int64","9007199254740993"),val("decimal","123456789012345.12345678"),{kind:"null"}],
    [val("int64","2"),val("int64","-9007199254740993"),val("decimal","-0.00000001"),val("text","")]];
  const origin=kind=>kind==="database"?"analytics.duckdb":"samples.parquet";
  function job(operation,kind,id,commit) {
    workspace.job={id,kind,operation,state:"running",message:null,...(operation==="copy"?{copiedRows:"1",expectedRows:"2"}:{})};workspace.output=null;workspace.revision++;
    finish=()=>{
      const error=fixture.nextError, cancelled=workspace.job.state==="cancelling"&&!fixture.completionWins;
      fixture.nextError="";
      workspace.job.state=error?"failed":cancelled?"cancelled":"completed";
      workspace.job.message=error|| (cancelled?"The operation was cancelled.":fixture.completionWins?"The operation completed before cancellation took effect.":null);
      if(!error&&!cancelled){commit();if(operation==="copy")workspace.job.copiedRows="2";}
      workspace.revision++;finish=null;
    };
    if(!fixture.cancellable)finish();
  }
  fixture.settle=()=>finish?.();
  const newWorkspace = definition => ({workspaceId:uid(),duckdbVersion:"1.4.2",revision:0,datasets:[],definition,job:null,output:null,storage:{usedBytes:"1048576",budgetBytes:"68719476736"}});
  fixture.openElsewhere = () => {workspace=newWorkspace(null);openRequest=uid();};
  fixture.closeElsewhere = () => {workspace=null;openRequest=null;};
  window.__TAURI_INTERNALS__={async invoke(cmd,args={}) {
    fixture.calls.push({cmd,args:clone(args)});
    if(cmd==="shell_ready")return;
    if(cmd==="profiles_list"||cmd==="export_list")return [];
    if(cmd==="workbench_context")return workspace?{state:"analytics",workspaceId:workspace.workspaceId}:{state:"disconnected"};
    if(cmd==="analytics_definitions")return clone(definitions);
    if(cmd==="analytics_open"){
      if(workspace && (openRequest!==args.requestId || (workspace.definition?.id??null)!==args.definitionId))throw Error("Another workspace is open.");
      if(!workspace){workspace=newWorkspace(definitions.find(d=>d.id===args.definitionId)??null);openRequest=args.requestId;}
      if(fixture.lose===cmd){fixture.lose=null;throw Error("Reply lost");}
      return clone(workspace);
    }
    if(!workspace || args.workspaceId!==workspace.workspaceId)throw {kind:"stale",message:"Workspace closed."};
    let response;
    switch(cmd) {
      case "analytics_status":
        if(fixture.statusOffline)throw {kind:"unavailable",message:"Native status unavailable."};
        response=clone(workspace);
        if(fixture.holdStatus){fixture.holdStatus=false;await new Promise(resolve=>fixture.release=resolve);}
        break;
      case "analytics_select": {
        if(fixture.cancelPicker){fixture.cancelPicker=false;return null;}
        const kind=args.kind,name=origin(kind);
        picked={selectionId:uid(),kind,name,path:"/fixture/"+name,tablesLimited:false,
          tables:kind==="parquet"?[]:[{tableId:"wrong",name:"type_samples"},{tableId:"regions",name:"materialized_customers"}]};
        response=picked;break;
      }
      case "analytics_release": picked=null;review=null;return;
      case "analytics_review": {
        if(picked?.selectionId!==args.selectionId)throw Error("Previous selection.");
        const group=args.tableId==="regions";
        const columns=group?db:pg;
        const expected=workspace.definition?.inputs.find(i=>i.kind===picked.kind);
        review={...picked,reviewId:uid(),table:picked.tables.find(t=>t.tableId===args.tableId)?.name??null,columns,
          schemaMatches:!expected||JSON.stringify(columns)===JSON.stringify(expected.columns),
          estimatedRows:"2",neededBytes:"1024",availableBytes:fixture.full?"512":"68718428160",fits:!fixture.full};
        response=review;break;
      }
      case "analytics_copy": {
        if(args.reviewId!==review?.reviewId || !review.schemaMatches)throw Error("Invalid review");
        const d={kind:review.kind,name:review.name,path:review.path,table:review.table,alias:args.alias,columns:review.columns,rows:"2",storedBytes:"1024"};
        picked=null;review=null;job("copy",d.kind,args.requestId,()=>workspace.datasets.push(d));response=workspace;break;
      }
      case "analytics_join": {
        const config=args.config,empty=config.leftKey==="notes"&&config.rightKey==="region";
        job("join",null,args.requestId,()=>{
          workspace.output={config,joinedColumns:pg,joinedRows:empty?[]:data,matchedRows:empty?"0":fixture.manyMatches?"2500":"2",joinedValueTooLarge:!!fixture.manyMatches,chartColumns:[db[1],column("total",config.measure==="amount"?"DECIMAL(38,8)":"HUGEINT")],
            chartRows:empty?[]:data.map((row,i)=>[val("text",i?"south":"north"),row[config.measure==="amount"?2:1]]),
            joinedSql:'SELECT * FROM "samples" INNER JOIN "regions" USING (id);',chartSql:'SELECT region, SUM("'+config.measure+'") FROM "samples" INNER JOIN "regions" USING (id) GROUP BY region;'};
        });response=workspace;break;
      }
      case "analytics_cancel": assertJob();workspace.job.state="cancelling";workspace.revision++;response=workspace;break;
      case "analytics_save": {
        assertJob();
        const saved={id:args.requestId,name:args.name,inputs:workspace.datasets.map(({kind,alias,columns})=>({kind,alias,columns})),config:workspace.output.config};
        const old=definitions.find(d=>d.id===args.requestId);
        if(!old){definitions.push(saved);workspace.definition=saved;workspace.revision++;}
        response=old??saved;break;
      }
      case "analytics_close": workspace=null;picked=null;review=null;return;
      default: throw Error("Unexpected command "+cmd);
    }
    if(fixture.lose===cmd){fixture.lose=null;throw Error("Reply lost");}
    return clone(response);
    function assertJob(){if(workspace.job.id!==args.jobId)throw Error("Wrong job");}
  }};
}

export async function verifyAnalytics(browser,origin,watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  const button=(name,root=page)=>root.getByRole("button",{name,exact:true});
  const dlg=label=>page.getByRole("dialog",{name:label,exact:true});
  const calls=cmd=>page.evaluate(cmd=>window.analysisFixture.calls.filter(c=>c.cmd===cmd).map(c=>c.args),cmd);
  const set=patch=>page.evaluate(p=>Object.assign(window.analysisFixture,p),patch);
  const status=()=>page.evaluate(()=>window.dispatchEvent(new Event("focus")));
  const select=(name,value,root=page)=>root.getByRole("combobox",{name,exact:true}).selectOption({label:value});
  const review=dlg("Review dataset copy");
  const begin=async(kind)=>{await button(kind==="database"?"Choose DuckDB database":"Choose Parquet file").click();await review.waitFor();};
  const issueCopy=async(kind)=>{await begin(kind);if(kind==="database")await select("Base table","main.materialized_customers",review);await button("Copy dataset",review).click();await review.waitFor({state:"hidden"});};
  const settle=async()=>{await page.evaluate(()=>window.analysisFixture.settle());await status();};
  const close=async()=>{await button("Close workspace").click();await button("Close workspace",dlg("Close analytics workspace?")).click();await button("New analytics workspace").waitFor();};
  try{
    await page.addInitScript(analyticsHost);await page.goto(origin);
    await button("Join DuckDB & Parquet").click();await button("New analytics workspace").waitFor();
    await page.evaluate(()=>window.analysisFixture.openElsewhere());
    await button("New analytics workspace").click();await page.getByText("Another workspace is open.",{exact:true}).waitFor();
    assert.equal((await calls("analytics_status")).length,0);
    await page.evaluate(()=>window.analysisFixture.closeElsewhere());
    await set({lose:"analytics_open"});await button("New analytics workspace").click();await button("Choose Parquet file").waitFor();
    const attempts=await calls("analytics_open");assert.equal(attempts.at(-1).requestId,attempts.at(-2).requestId);
    assert.equal((await calls("analytics_select")).length,0);
    await button("Close local analytics").click();
    await page.getByRole("tab",{name:"Local analytics",exact:true}).waitFor({state:"detached"});
    assert.deepEqual(await calls("analytics_close"),[]);
    await button("Open local analytics").click();await button("Choose Parquet file").waitFor();
    assert.equal((await calls("analytics_open")).length,attempts.length);
    await set({cancelPicker:true});await button("Choose Parquet file").click();await page.getByText("File selection cancelled.").waitFor();
    await begin("database");assert(await button("Copy dataset",review).isDisabled());
    await select("Base table","main.materialized_customers",review);await review.getByText("region",{exact:true}).waitFor();
    await review.getByText("About 2 rows · about 1.00 KiB on disk · 64.00 GiB left in the workspace. Every row is copied; Cancel stops the copy and discards it.",{exact:true}).waitFor();
    await button("Cancel",review).click();await review.waitFor({state:"hidden"});assert.equal((await calls("analytics_release")).length,1);
    // An estimate larger than the space left warns; the copy itself stops at the budget.
    await set({full:true});await begin("parquet");
    await review.getByRole("status").filter({hasText:"about 1.00 KiB on disk, more than the 512 B left in the workspace"}).waitFor();
    assert(await button("Copy dataset",review).isEnabled());
    await button("Cancel",review).click();await review.waitFor({state:"hidden"});await set({full:false});
    await page.getByText("1.00 MiB of 64.00 GiB disk",{exact:true}).waitFor();
    await set({cancellable:true});await issueCopy("database");
    await page.getByText("1 of about 2 rows copied (50%).",{exact:true}).waitFor();
    await button("Cancel").click();await page.getByText("Cancellation requested",{exact:true}).waitFor();
    await settle();await page.getByText("The operation was cancelled.").waitFor();await button("Choose DuckDB database").waitFor();
    await set({completionWins:true});await issueCopy("database");await button("Cancel").click();await settle();await page.getByText("The operation completed before cancellation took effect.").waitFor();
    await set({cancellable:false,completionWins:false,nextError:"Copy limit reached. The pending copy was discarded."});
    await issueCopy("parquet");await page.getByText(/Copy limit reached/).waitFor();
    assert.equal(await button("Choose DuckDB database").count(),0);
    await set({lose:"analytics_copy"});await issueCopy("parquet");await button("Run join").waitFor();
    await button("View dataset details for samples").click();
    await dlg("samples").getByText(/Independent of the original file/).waitFor();
    await button("Close",dlg("samples")).click();
    const left=page.getByRole("combobox",{name:"samples · Join column"}),right=page.getByRole("combobox",{name:"regions · Join column"});
    await left.selectOption("amount");assert(await button("Run join").isDisabled());await page.getByText("Choose join columns with the same native type.").waitFor();
    await set({manyMatches:true});await left.selectOption("id");await button("Run join").click();await button("Chart data").waitFor();
    await page.getByText("2,500 matched rows · Joined rows shows the first 2; the next row holds a value too large to show · 2 groups · Workspace copies",{exact:true}).waitFor();
    await set({manyMatches:false});
    await page.getByRole("region",{name:"Chart",exact:true}).getByText("-9007199254740993",{exact:true}).waitFor();
    await button("Chart data").click();await page.getByRole("table").getByText("9007199254740993",{exact:true}).waitFor();
    await button("Joined rows").click();await page.getByRole("table").getByText("123456789012345.12345678",{exact:true}).waitFor();
    await page.getByRole("cell",{name:"SQL NULL",exact:true}).waitFor();await page.getByRole("cell",{name:"Empty text, zero characters",exact:true}).waitFor();
    await button("SQL",page.getByRole("group",{name:"Result views"})).click();await page.getByText(/SUM\("exact_integer"\)/).waitFor();
    await page.locator(".an-configure summary").click();await left.selectOption("notes");await right.selectOption("region");
    assert.equal(await page.getByRole("region",{name:"Join result"}).count(),0);assert(await button("Save definition").isDisabled());
    await button("Run join").click();await page.getByText("No matching rows for these join columns.").waitFor();
    await page.locator(".an-configure summary").click();await left.selectOption("id");await right.selectOption("id");
    await select("Chart measure","Sum of amount");await button("Run join").click();
    await page.getByRole("region",{name:"Chart",exact:true}).getByText("-0.00000001",{exact:true}).waitFor();
    for(const [w,h] of [[1440,900],[1100,780],[850,650],[720,520],[680,500],[390,844],[360,640]]){
      await page.setViewportSize({width:w,height:h});
      assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth+1));
      const box=await button("Chart data").boundingBox();assert(box&&box.x>=0&&box.x+box.width<=w+1);
    }
    await page.setViewportSize({width:1440,height:900});
    await set({statusOffline:true});await status();await button("Check workspace status").waitFor();
    assert.equal(await page.getByRole("region",{name:"Join result"}).count(),0);
    await set({statusOffline:false});await button("Check workspace status").click();await button("Chart data").waitFor();
    await button("Save definition").click();const save=dlg("Save analysis definition");await save.getByRole("textbox",{name:"Definition name"}).fill("Regional totals");
    await set({lose:"analytics_save"});await button("Save definition",save).click();await save.getByRole("alert").waitFor();
    await button("Save definition",save).click();await save.waitFor({state:"hidden"});const saves=await calls("analytics_save");assert.equal(saves[0].requestId,saves[1].requestId);
    await close();const beforeRuns=(await calls("analytics_join")).length;
    await button("Open Regional totals").click();await page.getByText(/Choose and copy both inputs/).waitFor();
    assert.equal((await calls("analytics_join")).length,beforeRuns);assert.equal(await button("Run join").count(),0);
    await begin("database");await select("Base table","main.type_samples",review);await review.getByText(/does not match the saved schema/).waitFor();
    assert(await button("Copy dataset",review).isDisabled());await select("Base table","main.materialized_customers",review);
    await button("Copy dataset",review).click();await issueCopy("parquet");assert.equal((await calls("analytics_join")).length,beforeRuns);
    await button("Run join").click();await page.getByRole("region",{name:"Chart",exact:true}).getByText("-0.00000001",{exact:true}).waitFor();
    await close();await button("Back to Explorer").click();await button("Join DuckDB & Parquet").waitFor();
    console.log("Local analytics passed · explicit source grants, atomic copy receipts, exact joined and chart values, three recovery paths, restored definitions and seven viewport sizes.");
  }finally {await page.close();}
}
