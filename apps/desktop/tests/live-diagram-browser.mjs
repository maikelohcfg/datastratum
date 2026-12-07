import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";
import { mcpEventFixture } from "./mcp-event-fixture.mjs";
import { openMysqlCatalogSession } from "./mysql-catalog-browser.mjs";
import { fileHost } from "./sqlite-file-browser.mjs";
import { sourceHost } from "./duckdb-source-browser.mjs";
import { keyHost } from "./key-browser.mjs";

function mongoHost() {
  window.isTauri = true;
  const target = { connectionId: "mongo-diagram-profile", connectionRevision: 1, environmentLaunched: true,
    sessionId: "mongo-diagram", connectionName: "Diagram fixture", environment: "Development", database: "commerce",
    schema: "", host: "localhost", port: 27017, engine: "MongoDB", transaction: "Idle" };
  window.__TAURI_INTERNALS__ = { async invoke(command, args) {
    if (command === "workbench_context") return { state: "connected", target };
    if (command === "profiles_list" || command === "export_list") return [];
    if (command === "shell_ready" || command === "mongo_close") return;
    if (command === "mongo_open" && args.slot === "catalog") return { sessionId: target.sessionId, generation: args.generation,
      pageId: "diagram-collections", data: { kind: "catalog", collections: ["orders", "inventory"], hasMore: false } };
    throw new Error("Unexpected MongoDB diagram fixture command " + command);
  }};
}

function duckWritableHost() {
  const base=window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke=async(command,args)=>{
    const response=await base(command,args);
    if(command==="duckdb_source_select" && response?.kind==="database") return {...response,canWrite:true};
    if(command==="duckdb_source_open" && args.writable) {
      window.duck.current.receipt.writable=true;
      return {...response,receipt:{...response.receipt,writable:true}};
    }
    return response;
  };
}

function diagramHost({engine, schema, sessionId, parquet}) {
  const base = window.__TAURI_INTERNALS__.invoke;
  const ref = name => ({ schema, name });
  const field = (name, nativeType, primaryKeyPosition = null) => ({name, nativeType, nullable:false, primaryKeyPosition});
  const table = (name, columns) => ({...ref(name), kind:"table", columns, details:[]});
  const inventory = table("inventory", [field("sku","text",1)]);
  const source = table("line_items", [field("region_id","integer"),field("order_id","bigint")]);
  const objects = [table("orders", [field("region","integer",1),field("id","bigint",2)]), source, inventory];
  const keys = [{source:ref(source.name), target:ref("orders"), name:"fk_order",
    pairs:[{source:"region_id",target:"region"},{source:"order_id",target:"id"}], onUpdate:"NO ACTION", onDelete:"CASCADE"}];
  const fixture = window.diagramFixture = { calls:[], reviews:0, applies:0, stale:false, uncertain:false, currentReview:null, pending:null };
  const database = engine === "sqlserver" ? "Diagram SQL Server" : "Diagram fixture";
  const data = (objects,relationships=[],nextAfter=null,notes=[]) => ({engine,database,objects,relationships,nextAfter,notes});
  let openedSqlServer=0;
  window.__TAURI_INTERNALS__.invoke = async (command, args={}) => {
    if (engine === "sqlserver" && command === "sqlserver_launcher") return true;
    if (engine === "sqlserver" && command === "sqlserver_open") {
      const sequence=++openedSqlServer;
      return {sessionId:sequence===1?`${sessionId}-query`:sessionId,identity:{spid:162+sequence,database,login:"owner",databaseUser:"owner",version:"16",edition:"Developer"}};
    }
    if (engine === "sqlserver" && command === "sqlserver_close") {fixture.calls.push({command,args});return;}
    if (!command.includes("diagram")) return base(command,args);
    fixture.calls.push({command,args:structuredClone(args)});
    if ((args.source?.sessionId ?? args.sessionId)!==sessionId || args.source && args.source.engine!==engine) throw "This diagram request belongs to a different session.";
    if (command.endsWith("_schema_pending")) return fixture.pending;
    if (command.endsWith("_schema_review")) {
      if (args.expected.length!==1 || args.expected[0].name!==inventory.name) throw "The reviewed table does not match this diagram.";
      const sql = args.change.kind==="add_column"
        ? `ALTER TABLE "${schema}"."${inventory.name}" ADD COLUMN "${args.change.column}" INTEGER NULL;`
        : ({postgres:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
        sqlite:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
        duckdb:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
        mysql:`RENAME TABLE \`${schema}\`.\`${inventory.name}\` TO \`${schema}\`.\`${args.change.name}\`;`,
        mariadb:`RENAME TABLE \`${schema}\`.\`${inventory.name}\` TO \`${schema}\`.\`${args.change.name}\`;`,
        sqlserver:`EXEC sys.sp_rename @objname=N'[${schema}].[${inventory.name}]', @newname=N'${args.change.name}', @objtype=N'OBJECT';`})[engine];
      const id = `diagram-review-${++fixture.reviews}`;
      const review = {id, sql:[sql], database, implicitCommit:engine==="mysql"||engine==="mariadb"};
      fixture.currentReview = {review,change:structuredClone(args.change)};
      return review;
    }
    if (command.endsWith("_schema_apply")) {
      if (fixture.currentReview?.review.id!==args.reviewId) throw "This schema review has expired.";
      const current = fixture.currentReview;
      fixture.currentReview = null;
      fixture.applies++;
      if (fixture.stale) return {state:"drifted",message:"Schema changed since review. Refresh the diagram."};
      if(current.change.kind==="rename_table")inventory.name=current.change.name;
      else inventory.columns.push({...field(current.change.column,"integer"),nullable:current.change.nullable});
      if (fixture.uncertain) {
        const outcome = {state:"outcome_unknown",message:"PostgreSQL did not acknowledge the commit."};
        fixture.pending = {...current,outcome};
        return outcome;
      }
      return {state:"applied",message:"Database acknowledged the schema change."};
    }
    if (command.endsWith("_schema_verify")) {
      if (fixture.pending?.review.id!==args.reviewId) throw "This schema review has expired.";
      fixture.pending=null;
      return {state:"applied",message:"Fresh inspection confirmed the schema change."};
    }
    if (parquet) return {...data([{...ref("samples.parquet"),kind:"file",details:[],columns:[
      {...field("event_id","BIGINT"),nullable:null},{...field("amount","DECIMAL(18,2)"),nullable:null},
    ]}],[],null,["Parquet exposes file fields. Table keys and relationships are unavailable."]),database:"samples.parquet"};
    if (engine==="mongodb") return data([{...ref("orders"),kind:"collection",columns:[field("_id","ObjectId")],details:[]}]);
    if (engine==="redis" || engine==="valkey") return data([{...ref("orders"),kind:"key_group",columns:[],details:[{label:"Type",value:"hash"}]}]);
    const page = args.page;
    if (page.search) {
      const matching = [...objects,table("later_notes",[field("id","integer",1)])]
        .filter(table => `${table.schema}.${table.name}`.includes(page.search));
      return data(matching,keys.filter(edge=>matching.some(table=>table.name===edge.source.name)));
    }
    if (page.after) return data([table("later_notes",[field("id","integer",1)])]);
    return data(page.includeSystemTables ? [...objects,{...table("pg_class",[field("oid","oid")]),schema:"pg_catalog"}] : objects,keys,ref(inventory.name));
  };
}

const button = (parent, name) => parent.getByRole("button", {name,exact:true});
const commands = page => page.evaluate(() => window.diagramFixture.calls);
const card = (root, name) => root.locator(".live-diagram-card-name").filter({hasText:name});

async function open(page, origin, engine) {
  const schema = { postgres:"public", mysql:"datastratum_fixture", mariadb:"datastratum_fixture",
    sqlite:"main", duckdb:"main", parquet:"", sqlserver:"dbo", mongodb:"", redis:"", valkey:"" }[engine];
  let sessionId;
  if (engine==="mysql" || engine==="mariadb") {
    await openMysqlCatalogSession(page,origin,engine==="mysql"?"MySQL":"MariaDB");
    sessionId=await page.evaluate(()=>window.mysqlProfiles.target.sessionId);
  } else if (engine==="sqlite" || engine==="duckdb" || engine==="parquet") {
    if(engine==="sqlite")await page.addInitScript(fileHost);
    else await page.addInitScript({content:`(${sourceHost.toString()})();(${duckWritableHost.toString()})();`});
    await page.goto(origin);
    await button(page,"New connection").click();
    await button(page,engine==="sqlite"?"SQLite":"DuckDB").click();
    if (engine==="parquet") {
      await page.getByRole("radio",{name:"Parquet file"}).check();
      await page.evaluate(()=>{window.duck.pick="samples.parquet";});
    }
    await button(page,"Choose file…").click();
    if (engine!=="parquet") await page.getByRole("radio",{name:/Read and write/}).check();
    await button(page,engine==="parquet"?"Open Parquet":"Open database").click();
    await button(page,engine==="parquet"?"File diagram":"Database diagram").waitFor();
    sessionId=await page.evaluate(value=>(value==="sqlite"?window.files:window.duck).current.receipt.sessionId,engine);
  } else {
    sessionId=({postgres:"catalog-sql",sqlserver:"tds-diagram",mongodb:"mongo-diagram",redis:"keys-1",valkey:"keys-1"})[engine];
    const base = engine==="mongodb" ? `(${mongoHost.toString()})();` : engine==="redis"||engine==="valkey"
      ? `(${keyHost.toString()})(${JSON.stringify(engine==="redis"?"Redis 7.4.12":"Valkey 8.1.3")});`
      : `(${installSqlFixture.toString()})();(${mcpEventFixture.toString()})();`;
    await page.addInitScript({content:`${base}(${diagramHost.toString()})(${JSON.stringify({engine,schema,sessionId})});`});
    await page.goto(origin);
    if (engine==="sqlserver") await button(page,"Open SQL Server session").click();
  }
  if (["mysql","mariadb","sqlite","duckdb","parquet"].includes(engine)) await page.evaluate(diagramHost,
    {engine:engine==="parquet"?"duckdb":engine,schema,sessionId,parquet:engine==="parquet"});
  assert.equal((await commands(page)).filter(call=>!call.command.endsWith("_schema_pending")).length,0);
  const tabName=engine==="parquet"?"File diagram":"Database diagram";
  await button(page,tabName).click();
  const tab = page.getByRole("tab",{name:tabName,exact:true});
  await tab.waitFor();
  assert.equal(await tab.getAttribute("aria-selected"),"true");
  const title=({mongodb:"Collection diagram",redis:"Keyspace diagram",valkey:"Keyspace diagram",parquet:"Parquet schema"})[engine]??"Database diagram";
  const root=page.getByRole("region",{name:title,exact:true});
  await root.getByRole("heading",{name:title,exact:true}).waitFor();
  return {root,tab,schema,sessionId};
}

async function inspectRelations(page, root, schema, engine) {
  const inspector = root.getByRole("complementary",{name:"Diagram inspector"});
  const canvas=root.getByRole("region",{name:"Database diagram canvas"});
  await card(canvas,"inventory").waitFor();
  assert.equal(await canvas.locator(".live-diagram-card").count(),3);
  const relationship=button(canvas,`Inspect fk_order on ${schema}.line_items`);
  await relationship.press("Enter");
  await inspector.getByText("Composite foreign key",{exact:true}).waitFor();
  const pairs=inspector.getByRole("table",{name:"Ordered column pairs"});
  const rows=pairs.getByRole("row");
  assert.deepEqual(await rows.nth(1).getByRole("cell").allTextContents(),["1","region_id","region"]);
  assert.deepEqual(await rows.nth(2).getByRole("cell").allTextContents(),["2","order_id","id"]);
  await button(inspector,`${schema}.orders`).click();
  await inspector.getByRole("heading",{name:`${schema}.orders`,exact:true}).waitFor();
  await button(inspector,"Focus loaded neighbors").click();
  await card(canvas,"inventory").waitFor({state:"detached"});
  assert.equal(await canvas.locator(".live-diagram-card").count(),2);
  await button(root,"Fit database").click();
  await card(canvas,"inventory").waitFor();
  await button(root,"Load more tables").click();
  await card(canvas,"later_notes").waitFor();
  await card(canvas,"inventory").waitFor();
  assert.deepEqual((await commands(page)).at(-1).args.page.after,{schema,name:"inventory"});
  await button(root,"Catalog list").click();
  await root.getByRole("region",{name:"Objects in the diagram"}).getByRole("button",{name:`${schema}.later_notes`}).waitFor();
  await button(root,"Diagram").click();
  const search=root.getByRole("searchbox",{name:"Search tables",exact:true});
  await search.fill("inventory");
  await button(root,"Search").click();
  await card(canvas,"line_items").waitFor({state:"detached"});
  await card(canvas,"inventory").waitFor();
  assert.equal((await commands(page)).at(-1).args.page.search,"inventory");
  await button(root,"Clear").click();
  await card(canvas,"line_items").waitFor();
  if(engine==="postgres") {
    await root.getByRole("checkbox",{name:"Include system tables"}).check();
    await card(canvas,"pg_class").waitFor();
    assert.equal((await commands(page)).at(-1).args.page.includeSystemTables,true);
  }
}

async function reviewChange(page, root, schema, engine) {
  await card(root,"inventory").click();
  await button(root,"Rename table").click();
  const form=page.getByRole("dialog",{name:"Rename table"});
  await form.getByLabel("New name",{exact:true}).fill("inventory_archive");
  await button(form,"Stage change").click();
  const staged = root.getByRole("region",{name:"Staged schema changes"});
  assert.equal((await commands(page)).filter(call=>call.command.endsWith("_schema_apply")).length,0);
  const sql=page.getByRole("dialog",{name:"Review schema SQL"});
  await button(staged,"Review SQL").click();
  await sql.waitFor();
  const escaped=engine==="mysql"||engine==="mariadb";
  const expected=engine==="sqlserver" ? `EXEC sys.sp_rename @objname=N'[${schema}].[inventory]', @newname=N'inventory_archive', @objtype=N'OBJECT';`
    : escaped ? `RENAME TABLE \`${schema}\`.\`inventory\` TO \`${schema}\`.\`inventory_archive\`;`
      : `ALTER TABLE "${schema}"."inventory" RENAME TO "inventory_archive";`;
  assert.equal(await sql.locator("pre").textContent(),expected);
  if(escaped) await sql.getByText("This engine commits schema changes immediately.",{exact:false}).waitFor();
  let reads=await commands(page);
  assert.deepEqual(reads.at(-1).args.change,{kind:"rename_table",table:{schema,name:"inventory"},name:"inventory_archive"});
  assert.equal(reads.at(-1).args.expected[0].name,"inventory");
  assert.equal(reads.filter(call=>call.command.endsWith("_schema_apply")).length,0);
  await page.evaluate(()=>{window.diagramFixture.stale=true;});
  await button(sql,"Apply change").click();
  await sql.getByRole("status").getByText("Schema changed since review. Refresh the diagram.",{exact:true}).waitFor();
  assert.equal(await button(sql,"Apply change").count(),0);
  await button(sql,"Done").click();
  await card(root,"inventory").waitFor();
  await page.evaluate(()=>{window.diagramFixture.stale=false;});
  await button(staged,"Review SQL").click();
  await button(sql,"Apply change").click();
  await sql.getByRole("status").getByText("Database acknowledged the schema change.",{exact:true}).waitFor();
  await button(sql,"Done").click();
  await card(root,"inventory_archive").waitFor();
  await staged.waitFor({state:"detached"});
  reads=await commands(page);
  assert.deepEqual(reads.filter(call=>call.command.endsWith("_schema_apply")).map(call=>call.args.reviewId),["diagram-review-1","diagram-review-2"]);
  if(engine==="postgres")await resumeUnknownOutcome(page,root);
}

async function resumeUnknownOutcome(page,root) {
  await card(root,"inventory_archive").click();
  await button(root,"Add column").click();
  const form=page.getByRole("dialog",{name:"Add column"});
  await form.getByLabel("Column name",{exact:true}).fill("stock_count");
  await button(form,"Stage change").click();
  await button(root,"Review SQL").click();
  const dialog=page.getByRole("dialog",{name:"Review schema SQL"});
  await page.evaluate(()=>{window.diagramFixture.uncertain=true;});
  await button(dialog,"Apply change").click();
  await dialog.getByRole("status").getByText("PostgreSQL did not acknowledge the commit.",{exact:true}).waitFor();
  assert.equal(await button(dialog,"Apply change").count(),0);
  await button(dialog,"Done").click();
  await button(root,"Open outcome verification").waitFor();
  await button(page,"Close database diagram").click();
  await root.waitFor({state:"detached"});
  await button(page,"Database diagram").click();
  await button(root,"Open outcome verification").click();
  assert.equal(await button(dialog,"Apply change").count(),0);
  await button(dialog,"Verify outcome").click();
  await dialog.getByRole("status").getByText("Fresh inspection confirmed the schema change.",{exact:true}).waitFor();
  await button(dialog,"Done").click();
  await card(root,"inventory_archive").click();
  await root.getByRole("complementary",{name:"Diagram inspector"}).getByText("stock_count",{exact:true}).waitFor();
  const calls=await commands(page);
  assert.equal(calls.filter(call=>call.command.endsWith("_schema_apply")).length,3);
  assert.deepEqual(calls.filter(call=>call.command.endsWith("_schema_verify")).map(call=>call.args.reviewId),["diagram-review-3"]);
}

async function exercise(browser,origin,watch,engines,check) {
  for (const engine of engines) {
    const page=await browser.newPage({viewport:{width:1440,height:900}});
    watch(page);
    try {
      const {root,tab,schema,sessionId}=await open(page,origin,engine);
      await check(page,root,schema,engine);
      await page.getByRole("button",{name:engine==="parquet"?"Close file diagram":/^Close database diagram$/i}).click();
      await tab.waitFor({state:"detached"});
      const calls=await commands(page);
      const entry=calls.find(call=>call.command.endsWith("diagram_read") || call.command.endsWith("_live_diagram"));
      assert.equal(entry.args.source?.sessionId ?? entry.args.sessionId,sessionId);
      if(engine==="sqlserver") assert.equal(calls.at(-1).args.sessionId,sessionId);
    } catch(error) {throw new Error(`The ${engine} diagram fixture did not complete.`,{cause:error});}
    finally {await page.close();}
  }
}

const relational=["postgres","mysql","mariadb","sqlite","duckdb","sqlserver"];
const nonrelational=["mongodb","redis","valkey"];

export async function verifyLiveDiagram(browser,origin,watch) {
  await exercise(browser,origin,watch,[...relational,...nonrelational,"parquet"],async (page,root,schema,engine)=>{
    if(relational.includes(engine)) {await inspectRelations(page,root,schema,engine);return;}
    if(engine==="parquet") {
      await card(root,"samples.parquet").click();
      const inspector=root.getByRole("complementary",{name:"Diagram inspector"});
      await inspector.getByRole("heading",{name:"samples.parquet",exact:true}).waitFor();
      await inspector.getByText("DECIMAL(18,2)",{exact:true}).waitFor();
      await root.getByText("Parquet exposes file fields. Table keys and relationships are unavailable.",{exact:true}).waitFor();
      assert.equal(await root.getByRole("button",{name:/^Rename table$|^Add column$|^Add foreign key$/}).count(),0);
      assert.equal(await root.locator(".live-diagram-edge").count(),0);
      return;
    }
    await card(root,"orders").click();
    await root.getByRole("complementary",{name:"Diagram inspector"}).getByRole("heading",{name:"orders",exact:true}).waitFor();
    assert.equal(await button(root,"Rename table").count(),0);
  });
}

export async function verifyLiveDiagramSchema(browser,origin,watch) {
  await exercise(browser,origin,watch,relational,reviewChange);
}
