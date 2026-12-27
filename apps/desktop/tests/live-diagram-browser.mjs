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
    if (command === "mongo_open" && args.slot === "collection") {
      if (args.collection !== "later_collection") throw new Error("The diagram opened the wrong collection.");
      return { sessionId: target.sessionId, generation: args.generation, pageId: "opened-from-diagram",
        data: { kind: "documents", documents: [], end: "exhausted" } };
    }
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
  const later = ["later_notes", "later_warehouse", "later_audit"].map(name=>table(name,[field("id","integer",1)]));
  const foreignKey = {enforcement:engine==="sqlite" ? "connection_dependent" : "enforced", nativeId:"41", advanced:false};
  const keys = [{...foreignKey,source:ref(source.name), target:ref("orders"), name:"fk_order",
    pairs:[{source:"region_id",target:"region"},{source:"order_id",target:"id"}], onUpdate:"NO ACTION", onDelete:"CASCADE"}];
  const relatedKeys = [...keys,
    {...foreignKey,source:ref("orders"),target:ref("later_warehouse"),name:"fk_warehouse",pairs:[{source:"id",target:"id"}],onUpdate:null,onDelete:null},
    {...foreignKey,source:ref("later_audit"),target:ref("orders"),name:"fk_audit",pairs:[{source:"id",target:"id"}],onUpdate:null,onDelete:null}];
  const fixture = window.diagramFixture = { calls:[], reviews:0, applies:0, stale:false, uncertain:false, currentReview:null, pending:null };
  const assertPairs = pairs => {
    if (pairs.length!==2 || pairs[0].source!=="region_id" || pairs[1].target!=="id") throw "The form did not preserve the order of the composite relationship.";
  };
  const database = engine === "sqlserver" ? "Diagram SQL Server" : "Diagram fixture";
  const data = (objects,relationships=[],nextAfter=null,notes=[]) => ({engine,database,objects,relationships,nextAfter,notes});
  let sqliteTable;
  let openedSqlServer=0;
  window.__TAURI_INTERNALS__.invoke = async (command, args={}) => {
    if (engine === "sqlserver" && command === "sqlserver_launcher") return true;
    if (engine === "sqlserver" && command === "sqlserver_open") {
      const sequence=++openedSqlServer;
      return {sessionId:sequence===1?`${sessionId}-query`:sessionId,identity:{spid:162+sequence,database,login:"owner",databaseUser:"owner",version:"16",edition:"Developer"}};
    }
    if (engine === "sqlserver" && command === "sqlserver_close") {fixture.calls.push({command,args});return;}
    if (engine === "sqlite" && command === "sqlite_catalog_objects") {
      if (args.sessionId !== sessionId || args.pageId !== null || args.direction !== "first" || !args.inventory) {
        throw new Error("The diagram did not request the SQLite inventory on its owning session.");
      }
      return {sessionId,pageId:"sqlite-diagram-inventory",schemaVersion:15,offset:0,hasPrevious:false,hasNext:false,
        objects:[...objects,...later].map(object=>({objectId:"inventory-"+object.name,name:object.name,kind:"table",
          strict:false,withoutRowid:false,columnCount:object.columns.length}))};
    }
    if (engine === "sqlite" && command === "sqlite_table_open") {
      if (args.sessionId !== sessionId || args.pageId !== "sqlite-diagram-inventory" || args.objectId !== "inventory-later_warehouse") {
        throw new Error("The diagram did not open the chosen table from the SQLite inventory.");
      }
      fixture.sqliteOpen = structuredClone(args);
      sqliteTable = {sessionId,requestId:args.requestId,dataId:"sqlite-diagram-table",objectName:"later_warehouse",objectKind:"table",
        schemaVersion:15,access:"read_write",version:1,page:1,hasNext:false,hasPrevious:false,limited:false,readOnlyReason:null,
        columns:[{name:"id",declaredType:"INTEGER",editable:false,nullable:false,hasDefault:false,insertable:true}],
        columnOptions:["id"],columnLimit:1,keyColumns:[0],rows:[{rowId:"warehouse-1",readOnlyReason:null,values:[{kind:"int64",value:"51"}]}],
        draft:null,receipt:null,readError:null,query:{filters:[],order:[],limit:25},canDelete:true,
        batch:{version:0,changes:[]},batchReview:null,batchReceipt:null,batchVerification:null};
      return structuredClone(sqliteTable);
    }
    if (engine === "sqlite" && command === "sqlite_table_status") return structuredClone(sqliteTable);
    if (!command.includes("diagram")) return base(command,args);
    fixture.calls.push({command,args:structuredClone(args)});
    if ((args.source?.sessionId ?? args.sessionId)!==sessionId || args.source && args.source.engine!==engine) throw "This diagram request belongs to a different session.";
    if (command.endsWith("_schema_pending")) return fixture.pending;
    if (command.endsWith("_schema_review")) {
      let sql;
      if (args.change.kind==="replace_foreign_key" || args.change.kind==="drop_foreign_key") {
        const change = args.change;
        const observed = keys.find(key=>key.name===change.existing.name);
        if (!observed || observed.nativeId!==change.existing.nativeId || args.expected[0]?.name!==source.name) throw "The relationship changed.";
        const mysqlFamily = engine==="mysql" || engine==="mariadb";
        const q = name => mysqlFamily ? "`"+name+"`" : engine==="sqlserver" ? "["+name+"]" : '"'+name+'"';
        const base = `ALTER TABLE ${q(schema)}.${q(source.name)}`;
        const drop = `DROP ${mysqlFamily?"FOREIGN KEY":"CONSTRAINT"} ${q(observed.name)}`;
        if (change.kind==="drop_foreign_key") sql = [`${base} ${drop};`];
        else {
          const replacement = change.replacement;
          assertPairs(replacement.pairs);
          const sourceColumns = replacement.pairs.map(pair=>q(pair.source)).join(", ");
          const targetColumns = replacement.pairs.map(pair=>q(pair.target)).join(", ");
          const add = `ADD CONSTRAINT ${q(replacement.name)} FOREIGN KEY (${sourceColumns}) REFERENCES ${q(schema)}.${q(replacement.target.name)} (${targetColumns}) ON UPDATE NO ACTION ON DELETE SET NULL`;
          sql = engine==="sqlserver" ? [`${base} ${drop};`, `${base} WITH CHECK ${add};`] : [`${base} ${drop}, ${add};`];
        }
      } else {
        if (args.expected.length!==1 || args.expected[0].name!==inventory.name) throw "The reviewed table does not match this diagram.";
        sql = args.change.kind==="add_column"
          ? `ALTER TABLE "${schema}"."${inventory.name}" ADD COLUMN "${args.change.column}" INTEGER NULL;`
          : ({postgres:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
          sqlite:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
          duckdb:`ALTER TABLE "${schema}"."${inventory.name}" RENAME TO "${args.change.name}";`,
          mysql:`RENAME TABLE \`${schema}\`.\`${inventory.name}\` TO \`${schema}\`.\`${args.change.name}\`;`,
          mariadb:`RENAME TABLE \`${schema}\`.\`${inventory.name}\` TO \`${schema}\`.\`${args.change.name}\`;`,
          sqlserver:`EXEC sys.sp_rename @objname=N'[${schema}].[${inventory.name}]', @newname=N'${args.change.name}', @objtype=N'OBJECT';`})[engine];
        sql = [sql];
      }
      const id = `diagram-review-${++fixture.reviews}`;
      const review = {id, sql, database, implicitCommit:engine==="mysql"||engine==="mariadb"};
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
      else if(current.change.kind==="drop_foreign_key") keys.splice(keys.findIndex(key=>key.name===current.change.existing.name),1);
      else if(current.change.kind==="replace_foreign_key") {
        const edit = current.change.replacement;
        const index = keys.findIndex(key=>key.name===current.change.existing.name);
        keys[index] = {...keys[index],name:edit.name,target:edit.target,pairs:edit.pairs,onDelete:"SET NULL",nativeId:"42"};
      }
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
    if (engine==="mongodb") {
      const collections = ["orders", "later_collection"].map(name => ({...ref(name),kind:"collection",columns:args.page.namesOnly ? [] : [field("_id","ObjectId")],details:[]}));
      const notes = ["MongoDB collections have no declared foreign-key relationships."];
      if (args.page.exact) return data(collections.filter(item=>item.name===args.page.exact.name),[],null,notes);
      if (args.page.search) return data(collections.filter(item=>item.name.includes(args.page.search)),[],null,notes);
      return data(collections.slice(0,1),[],ref("orders"),notes);
    }
    if (engine==="redis" || engine==="valkey") return data([{...ref("orders"),kind:"key_group",columns:[],details:[{label:"Type",value:"hash"}]}]);
    const page = args.page;
    if (page.relatedTo) {
      if (page.relatedTo.name !== "orders") return data([...objects,...later].filter(table=>table.name===page.relatedTo.name));
      return page.after ? data(later.slice(1),relatedKeys.slice(2)) : data(objects.slice(0,2),relatedKeys.slice(0,2),ref("line_items"));
    }
    if (page.exact) {
      return data([...objects,...later].filter(table=>table.schema===page.exact.schema && table.name===page.exact.name),
        relatedKeys.filter(edge=>edge.source.name===page.exact.name));
    }
    if (page.search) {
      if (fixture.delayedSearch === page.search) {
        await new Promise(resolve=>setTimeout(resolve,500));
        fixture.finishedDelayedSearch = true;
      }
      const matching = [...objects,...later].filter(table => `${table.schema}.${table.name}`.includes(page.search))
        .map(table=>page.namesOnly ? {...table,columns:[]} : table);
      if (matching.length>1 && !page.after) return data(matching.slice(0,1),[],ref(matching[0].name));
      return data(page.after ? matching.slice(1) : matching);
    }
    if (page.after) return data(later);
    return data(page.includeSystemTables ? [...objects,{...table("pg_class",[field("oid","oid")]),schema:"pg_catalog"}] : objects,keys,ref(inventory.name));
  };
}

const button = (parent, name) => parent.getByRole("button", {name,exact:true});
const commands = page => page.evaluate(() => window.diagramFixture.calls);
const card = (root, name) => root.locator(".live-diagram-card-name").filter({hasText:name});
const contrast = control => control.evaluate(element => {
  function lightness(color) {
    const components = color.match(/\d+(?:\.\d+)?/g).slice(0,3).map(value => {
      const fraction = Number(value) / 255;
      return fraction <= 0.04045 ? fraction / 12.92 : ((fraction + 0.055) / 1.055) ** 2.4;
    });
    return components[0] * 0.2126 + components[1] * 0.7152 + components[2] * 0.0722;
  }
  const foreground = lightness(getComputedStyle(element).color);
  let surface = element;
  while (surface.parentElement && getComputedStyle(surface).backgroundColor === "rgba(0, 0, 0, 0)") surface = surface.parentElement;
  const background = lightness(getComputedStyle(surface).backgroundColor);
  return (Math.max(foreground,background) + 0.05) / (Math.min(foreground,background) + 0.05);
});

export async function open(page, origin, engine) {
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
  await button(inspector,"Open rows").waitFor();
  if (engine==="postgres") {
    const controls=[button(inspector,"Open rows"),button(inspector,"Show related tables"),button(root,"Fit visible tables"),inspector.getByText("Edit structure",{exact:true})];
    for (const scheme of ["dark","light"]) {
      await page.emulateMedia({colorScheme:scheme});
      await page.waitForFunction(value=>document.documentElement.dataset.appearance===value,scheme);
      for (const control of controls) assert.ok(await contrast(control) >= 4.5);
    }
  }
  await button(inspector,"Show related tables").click();
  await card(canvas,"inventory").waitFor({state:"detached"});
  await card(canvas,"later_warehouse").waitFor();
  await card(canvas,"later_audit").waitFor();
  assert.equal(await canvas.locator(".live-diagram-card").count(),4);
  // orders and later_warehouse are stacked. The incoming arrow should end
  // outside the card, even when the diagram has scaled to fit the window.
  const arrow=button(canvas,`Inspect fk_warehouse on ${schema}.orders`).locator(".live-diagram-edge");
  assert.ok(await arrow.evaluate(path=>{
    const card=[...path.closest(".live-diagram-chart").querySelectorAll(".live-diagram-card")]
      .find(item=>item.querySelector("strong")?.textContent==="later_warehouse").getBoundingClientRect();
    const point=path.getPointAtLength(path.getTotalLength()-5).matrixTransform(path.getScreenCTM());
    return point.y>card.top && point.y<card.bottom && (point.x>card.right || point.x<card.left);
  }),"the arrow to later_warehouse is hidden under the card");
  assert.deepEqual((await commands(page)).filter(call=>call.args.page?.relatedTo).map(call=>call.args.page.after),[null,{schema,name:"line_items"}]);
  await button(root,"Zoom in").click();
  const beforeFit=(await commands(page)).length;
  await button(root,"Fit visible tables").press("Enter");
  assert.equal((await commands(page)).length,beforeFit);
  assert.equal(await canvas.locator(".live-diagram-card").count(),4);
  assert.equal(await card(canvas,"inventory").count(),0);
  await inspector.getByRole("heading",{name:`${schema}.orders`,exact:true}).waitFor();
  await button(root,"Back to catalog diagram").press("Enter");
  await card(canvas,"inventory").waitFor();
  await card(canvas,"later_warehouse").waitFor({state:"detached"});
  assert.equal((await commands(page)).length,beforeFit);
  assert.ok(await card(canvas,"orders").evaluate(element=>element===document.activeElement));
  const search=root.getByRole("combobox",{name:"Find any table",exact:true});
  await search.fill("later_");
  await root.getByRole("option",{name:`${schema}.later_warehouse`,exact:true}).waitFor();
  assert.equal((await commands(page)).filter(call=>call.args.page?.namesOnly).length,2);
  await search.press("ArrowDown");
  await search.press("ArrowDown");
  await search.press("Enter");
  await inspector.getByRole("heading",{name:`${schema}.later_warehouse`,exact:true}).waitFor();
  assert.deepEqual((await commands(page)).at(-1).args.page.exact,{schema,name:"later_warehouse"});
  assert.equal(await card(canvas,"later_warehouse").locator("xpath=..").getAttribute("data-selected"),"true");
  await page.waitForFunction(() => {
    const viewport=document.querySelector(".live-diagram-viewport"), selected=viewport?.querySelector(".live-diagram-card[data-selected='true']");
    if (!selected) return false;
    const v=viewport.getBoundingClientRect(), s=selected.getBoundingClientRect();
    return Math.abs(s.left+s.width/2-v.left-viewport.clientWidth/2)<3 && Math.abs(s.top+s.height/2-v.top-viewport.clientHeight/2)<3;
  });
  await button(root,"Load more tables").click();
  await card(canvas,"later_notes").waitFor();
  await card(canvas,"inventory").waitFor();
  assert.deepEqual((await commands(page)).at(-1).args.page.after,{schema,name:"inventory"});
  await button(root,"Catalog list").click();
  await root.getByRole("region",{name:"Objects in the diagram"}).getByRole("button",{name:`${schema}.later_notes`}).waitFor();
  await button(root,"Diagram").click();
  await search.fill("no-such-table");
  await root.getByText("No matching objects in the accessible catalog.",{exact:true}).waitFor();
  await search.press("Escape");
  if (engine==="sqlite") {
    await card(canvas,"later_warehouse").click();
    await button(inspector,"Open rows").press("Enter");
    await page.getByRole("gridcell",{name:/^id, row 1,.*51/}).waitFor();
    assert.equal(await page.evaluate(()=>window.diagramFixture.sqliteOpen.objectId),"inventory-later_warehouse");
    await page.getByRole("tab",{name:"Database diagram",exact:true}).click();
    await verifyLayout(page,root,canvas,schema);
  }
  if(engine==="postgres") {
    await page.evaluate(()=>{window.diagramFixture.delayedSearch="inventory";});
    await search.fill("inventory");
    await page.waitForFunction(()=>window.diagramFixture.calls.some(call=>call.args.page?.search==="inventory"));
    await search.fill("line_item");
    await root.getByRole("option",{name:`${schema}.line_items`,exact:true}).waitFor();
    await page.waitForFunction(()=>window.diagramFixture.finishedDelayedSearch);
    assert.equal(await root.getByRole("option",{name:`${schema}.inventory`,exact:true}).count(),0);
    await search.press("Escape");
    await root.getByRole("checkbox",{name:"Include system tables"}).check();
    await card(canvas,"pg_class").waitFor();
    assert.equal((await commands(page)).at(-1).args.page.includeSystemTables,true);
  }
}

async function verifyLayout(page, root, canvas, schema) {
  const panel = card(canvas,"inventory").locator("xpath=..");
  const position = () => panel.evaluate(node => ({ x:parseFloat(node.style.left), y:parseFloat(node.style.top) }));
  await button(root,"Fit visible tables").click();
  await button(root,"Zoom in").click();
  const scale = () => canvas.locator(".live-diagram-chart").evaluate(node=>Number(node.style.transform.slice(6,-1)));
  const originalScale = await scale();
  const original = await position();
  await card(canvas,"inventory").scrollIntoViewIfNeeded();
  const header = await card(canvas,"inventory").boundingBox();
  const start = { x:header.x+20, y:header.y+header.height/2 };
  await page.mouse.move(start.x,start.y);
  await page.mouse.down();
  await page.mouse.move(start.x+125,start.y+70,{steps:6});
  assert.equal(await scale(),originalScale);
  await page.mouse.up();
  assert.equal(await scale(),originalScale);
  const moved = await position();
  assert.ok(Math.abs(moved.x-original.x-125/originalScale)<1);
  assert.ok(Math.abs(moved.y-original.y-70/originalScale)<1);
  const handle = canvas.getByRole("button",{name:`Move ${schema}.inventory on the diagram`,exact:true});
  await handle.press("ArrowRight");
  const keyboard = await position();
  assert.deepEqual(keyboard,{x:moved.x+24,y:moved.y});
  await button(root,"Catalog list").click();
  await button(root,"Diagram").click();
  assert.deepEqual(await position(),keyboard);
  await page.getByRole("button",{name:/^Close database diagram$/i}).click();
  await root.waitFor({state:"detached"});
  await button(page,"Database diagram").click();
  await card(canvas,"inventory").waitFor();
  assert.deepEqual(await position(),keyboard);
}

async function reviewChange(page, root, schema, engine) {
  await card(root,"inventory").click();
  const inspector=root.getByRole("complementary",{name:"Diagram inspector"});
  const disclosure=inspector.getByText("Edit structure",{exact:true});
  await inspector.getByRole("heading",{name:`${schema}.inventory`,exact:true}).waitFor();
  assert.equal(await button(inspector,"Rename table").count(),0);
  assert.equal(await button(inspector,"Rename column sku").count(),0);
  await disclosure.press("Enter");
  await button(inspector,"Rename column sku").waitFor();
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
  await root.getByText("Edit structure",{exact:true}).press("Enter");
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

async function reviewRelationship(page, root, schema, engine) {
  const inspector = root.getByRole("complementary",{name:"Diagram inspector"});
  const rows = root.getByRole("region",{name:"Relationships in the diagram"});
  const staged = root.getByRole("region",{name:"Staged schema changes"});
  const sql = page.getByRole("dialog",{name:"Review schema SQL"});
  await button(root,"Relationships").click();
  await button(rows,"fk_order").click();
  await inspector.getByRole("heading",{name:"fk_order"}).waitFor();
  if (engine==="sqlite" || engine==="duckdb") {
    assert.equal(await button(inspector,"Drop foreign key").count(),0);
    assert.equal(await button(inspector,"Edit foreign key").count(),0);
    if (engine==="sqlite") await inspector.getByText("Enforcement depends on connection",{exact:true}).waitFor();
    return;
  }
  const name = engine==="mariadb" ? "fk_order_updated" : "fk_order";
  if (engine==="mysql") {
    assert.equal(await button(inspector,"Edit foreign key").count(),0);
    await inspector.getByText(/MySQL requires separate reviewed changes/).waitFor();
  } else {
    await button(inspector,"Edit foreign key").click();
    const form = page.getByRole("dialog",{name:"Edit foreign key"});
    assert.equal(await form.getByLabel("Source column 1").inputValue(),"region_id");
    assert.equal(await form.getByLabel("Target column 2").inputValue(),"id");
    assert.equal(await form.getByLabel("On delete").inputValue(),"cascade");
    await form.getByLabel("On delete").selectOption("set_null");
    if (engine==="mariadb") await form.getByLabel("Constraint name").fill(name);
    await button(form,"Stage change").click();
    assert.equal((await commands(page)).filter(call=>call.command.endsWith("_schema_apply")).length,0);
    await button(staged,"Review SQL").click();
    await sql.getByText(/FOREIGN KEY .* ON DELETE SET NULL/).waitFor();
    await button(sql,"Cancel").click();
    assert.equal((await commands(page)).filter(call=>call.command.endsWith("_schema_apply")).length,0);
    await button(staged,"Review SQL").click();
    await button(sql,"Apply change").click();
    await sql.getByRole("status").waitFor();
    await button(sql,"Done").click();
    await button(rows,name).click();
    await inspector.getByText("SET NULL",{exact:true}).waitFor();
  }
  await button(inspector,"Drop foreign key").click();
  const drop = page.getByRole("dialog",{name:"Drop foreign key"});
  await drop.getByText(name,{exact:true}).waitFor();
  await button(drop,"Stage change").click();
  await button(staged,"Review SQL").click();
  await sql.getByText(/DROP (?:CONSTRAINT|FOREIGN KEY)/).waitFor();
  const lastReview = (await commands(page)).filter(call=>call.command.endsWith("_schema_review")).at(-1);
  assert.equal(lastReview.args.change.existing.name,name);
  assert.equal(lastReview.args.change.existing.nativeId,engine==="mysql" ? "41" : "42");
  assert.deepEqual(lastReview.args.change.table,{schema,name:"line_items"});
  await button(sql,"Apply change").click();
  await sql.getByRole("status").waitFor();
  await button(sql,"Done").click();
  await rows.getByText("No foreign keys in the current view.",{exact:true}).waitFor();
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
      assert.equal(await button(inspector,"Open rows").count(),0);
      // A file diagram keeps its Find box.
      const find=root.getByRole("combobox",{name:"Find files",exact:true});
      await find.fill("samples");
      await root.getByRole("option",{name:/samples\.parquet/}).waitFor();
      await find.fill("");
      assert.equal(await root.locator(".live-diagram-edge").count(),0);
      return;
    }
    await card(root,"orders").click();
    const inspector = root.getByRole("complementary",{name:"Diagram inspector"});
    await inspector.getByRole("heading",{name:"orders",exact:true}).waitFor();
    assert.equal(await button(root,"Rename table").count(),0);
    assert.equal(await button(inspector,"Show related tables").count(),0);
    if (engine==="mongodb") {
      const find=root.getByRole("combobox",{name:"Find collections",exact:true});
      await find.fill("later");
      await root.getByRole("option",{name:"later_collection",exact:true}).click();
      await inspector.getByRole("heading",{name:"later_collection",exact:true}).waitFor();
      await inspector.getByRole("table",{name:"Observed and declared fields"}).waitFor();
      await button(inspector,"Open documents").press("Enter");
      await page.getByRole("heading",{name:"later_collection",exact:true}).waitFor();
      await page.getByRole("heading",{name:"No documents on this read",exact:true}).waitFor();
    } else {
      assert.equal(await button(inspector,"Open rows").count(),0);
      const find=root.getByRole("combobox",{name:"Find key groups",exact:true});
      const before=(await commands(page)).length;
      await find.fill("not-observed");
      await root.getByText("No matching key groups in this SCAN capture.",{exact:true}).waitFor();
      assert.equal((await commands(page)).length,before);
    }
  });
}

export async function verifyLiveDiagramSchema(browser,origin,watch) {
  await exercise(browser,origin,watch,relational,reviewChange);
  await exercise(browser,origin,watch,relational,reviewRelationship);
}
