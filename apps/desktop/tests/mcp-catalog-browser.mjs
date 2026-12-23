import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function catalogFixture(){
  const dispatcher=window.__TAURI_INTERNALS__,base=dispatcher.invoke.bind(dispatcher);
  const client={id:"catalog-peer",label:"Codex CLI",keyFingerprint:"a".repeat(64),clientKeyFingerprint:null,status:"paired",connected:true,grant:null};
  const local={client,grant:null,scope:null,review:null,mode:"",granted:[],handle:null,resume:null,order:[],failReads:false,failReadsAfterRevoke:false};
  window.catalogFixture=local;
  dispatcher.invoke=async(cmd,a={})=>{
    if(cmd==="mcp_clients_state")return structuredClone({pending:[],clients:[client],activity:[],message:"",configuration:null});
    if(!cmd.startsWith("mcp_catalog_"))return base(cmd,a);
    if(a.clientId!==client.id)throw Error("Wrong client");
    if(cmd==="mcp_catalog_status"||cmd==="mcp_catalog_revoke")local.order.push(cmd);
    if(cmd==="mcp_catalog_status"){if(local.failReads)throw "The connection was lost.";return structuredClone(local.grant);}
    if(cmd==="mcp_catalog_scope"){
      if(a.sessionId!=="catalog-sql")throw Error("Wrong session");
      const from={schema:a.fromSchema,table:a.fromTable},to={schema:a.toSchema,table:a.toTable};
      const edges=a.toTable==="absent" ? [] : ["fk_invoice_customer","fk_billing_customer"].map((constraint,i)=>({constraint,from,to,
        pairs:[{from:"tenant_id",to:"tenant_id"},{from:i?"billing_customer":"customer\u202e_id",to:"id"}]}));
      local.scope={id:crypto.randomUUID(),connectionRevision:4,connectionName:"Workbench QA",database:"fixture",role:"ds_ai_meta",from,to,edges};
      return structuredClone(local.scope);
    }
    if(cmd==="mcp_catalog_review"){
      if(a.scopeId!==local.scope.id)throw "Source changed.";
      const edge=local.scope.edges.find(e=>e.constraint===a.constraint),handle=crypto.randomUUID();
      const objects=JSON.stringify(edge.from)===JSON.stringify(edge.to)?[edge.from]:[edge.from,edge.to];
      if(local.mode==="extra")objects.push({schema:"private",table:"unreviewed"});
      const body={get_relationships:{relationships:[edge]},list_connections:{connections:[{connection:handle}]},list_objects:{objects},
        get_connection_capabilities:{operations:["list_connections","get_connection_capabilities","list_objects","get_relationships"]}};
      local.review={id:crypto.randomUUID(),edge,scope:local.scope,disclosureJson:JSON.stringify(body)};local.handle=handle;
      if(local.mode==="held")await new Promise(r=>{local.resume=r;});
      return structuredClone(local.review);
    }
    if(cmd==="mcp_catalog_grant"){
      if(!a.consent || a.reviewId!==local.review.id)throw Error("Wrong consent");
      local.granted.push(a.reviewId);local.grant={id:local.handle,status:"active",expiresUtc:"2099-01-01T00:00:00Z"};
      if(local.mode==="lost")throw "Lost reply after enable";
      return structuredClone(local.grant);
    }
    if(cmd==="mcp_catalog_revoke"){
      if(a.grantId!==local.grant?.id)throw Error("Wrong grant");
      // The revoke answers nothing; the page reads the status after it. An armed
      // failReadsAfterRevoke makes every read from here on fail, so no periodic read
      // can fail before the revoke and take the active grant's button away.
      local.grant.status="revoked";
      if(local.failReadsAfterRevoke){local.failReadsAfterRevoke=false;local.failReads=true;}
      return null;
    }
    throw Error(cmd);
  };
}
export async function verifyMcpCatalog(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1280,height:800}});watch(p);
  const b=name=>p.getByRole("button",{name,exact:true}),h=name=>p.getByRole("heading",{name,exact:true});
  const label=n=>p.getByLabel(n,{exact:true}),mode=m=>p.evaluate(v=>{window.catalogFixture.mode=v;},m);
  const check=label("Share this catalog disclosure with Codex CLI."),constraint=p.getByRole("combobox",{name:/Foreign key constraint/});
  async function select(tbl="customers",foreignKey="fk_invoice_customer"){
    await label("Referencing table").fill("invoices");await label("Referenced table").fill(tbl);await b("Find foreign keys").click();
    await constraint.selectOption(foreignKey);await b("Preview disclosure").click();
  }
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,catalogFixture].map(f=>"("+f.toString()+")();").join("")});
    await p.goto(origin);await b("AI integrations").click();await p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Codex CLI/}).click();
    await b("Review catalog access").click();await h("Relationship endpoints").waitFor();assert(await b("Find foreign keys").isDisabled());
    await label("Referencing table").fill("invoices");await label("Referenced table").fill("absent");await b("Find foreign keys").click();
    await p.getByText("The metadata role found no visible foreign key in this direction.").waitFor();
    await mode("extra");await select();await p.getByRole("alert").waitFor();assert.equal(await b("Grant catalog access").count(),0);
    await mode("held");await select();await p.waitForFunction(()=>!!window.catalogFixture.resume);
    await label("Referenced table").fill("different");await p.evaluate(()=>window.catalogFixture.resume());
    await p.waitForTimeout(30);assert.equal(await b("Grant catalog access").count(),0);
    await mode("");await select();await h("Review catalog disclosure").waitFor();assert(await b("Grant catalog access").isDisabled());
    const pairs=p.getByRole("table",{name:"Foreign key column pairs in constraint order"});
    assert.deepEqual(await pairs.getByRole("row").allTextContents(),["Referencing columnReferenced column","tenant_idtenant_id",'"customer\\u{202E}_id"id']);
    await p.getByText(/^Exact client responses ·/).click();
    const exact=await p.locator(".mcp-card pre").first().textContent();assert(exact.includes("\\u{202E}"));assert(!exact.includes("Workbench QA"));
    await p.getByText("Exact UTF-8 bytes",{exact:true}).click();
    const hex=await p.locator(".mcp-card pre").nth(1).textContent(),raw=await p.evaluate(()=>window.catalogFixture.review.disclosureJson);
    assert.equal(Buffer.from(hex.replaceAll(" ",""),"hex").toString("utf8"),raw);
    for(const width of [1280,820,390,360]){
      await p.setViewportSize({width,height:750});assert(await p.locator(".mcp-scroll").evaluate(el=>el.scrollWidth<=el.clientWidth+1),"Overflow at "+width);
    }
    await p.setViewportSize({width:1280,height:800});await check.check();await b("Change relationship").click();
    await constraint.selectOption("fk_billing_customer");await b("Preview disclosure").click();assert(!(await check.isChecked()));
    await check.check();await b("Grant catalog access").click();await h("Catalog grant active").waitFor();
    assert.equal(await p.evaluate(()=>window.catalogFixture.granted.length),1);
    await b("Revoke grant…").click();assert.equal(await p.evaluate(()=>document.activeElement.textContent),"Cancel");await p.keyboard.press("Escape");
    await b("Revoke grant…").click();await b("Revoke catalog access").click();await h("Catalog grant revoked").waitFor();
    const order=await p.evaluate(()=>window.catalogFixture.order);assert.equal(order[order.indexOf("mcp_catalog_revoke")+1],"mcp_catalog_status");
    await b("Review another relationship").click();await mode("lost");await select("invoices");await check.check();await b("Grant catalog access").click();
    await h("Catalog grant active").waitFor();assert.equal(await p.evaluate(()=>window.catalogFixture.granted.length),2);
    assert.equal(await p.evaluate(()=>JSON.parse(window.catalogFixture.review.disclosureJson).list_objects.objects.length),1);
    // The revoke is carried out but the status read after it fails: the panel says the revoke
    // was carried out, never that it failed, and shows no active grant until a read succeeds.
    // Reads start failing only once the fixture has handled the revoke: failing them before
    // the click would let the panel's one-second read remove the Revoke button first.
    await p.evaluate(()=>{window.catalogFixture.failReadsAfterRevoke=true;});
    await b("Revoke grant…").click();await b("Revoke catalog access").click();
    await p.getByText("The revoke was carried out, but the list could not be refreshed. Refresh to see the current state.").waitFor();
    await h("Checking catalog grant").waitFor();
    assert.equal(await p.getByText("The receipt could not be confirmed",{exact:false}).count(),0);
    assert.equal(await b("Revoke grant…").count(),0);
    assert.equal(await p.evaluate(()=>window.catalogFixture.grant.status),"revoked");
    assert(await p.evaluate(()=>window.catalogFixture.failReads && !window.catalogFixture.failReadsAfterRevoke));
    await b("Refresh catalog status").waitFor();
    // The panel also reads the status every second, so the next read shows the receipt.
    await p.evaluate(()=>{window.catalogFixture.failReads=false;});await h("Catalog grant revoked").waitFor();
    await p.evaluate(()=>{window.catalogFixture.grant.status="active";window.dispatchEvent(new Event("focus"));});await h("Catalog grant active").waitFor();
    for(const status of ["changed","expired"]){
      await p.evaluate(s=>{window.catalogFixture.grant.status=s;window.dispatchEvent(new Event("focus"));},status);
      await h(status==="changed"?"Catalog access changed":"Catalog grant expired").waitFor();
    }
    await p.evaluate(()=>{window.catalogFixture.client.connected=false;window.dispatchEvent(new Event("focus"));});
    await p.getByRole("heading",{name:"AI integrations"}).waitFor();assert.equal(await b("Review catalog access").count(),0);
    console.log("External MCP catalog renderer passed exact composite FK disclosure, self-reference, withheld and stale previews, UTF-8 controls, changed consent, active/revoke/expired/disconnected states, lost acknowledgement and compact layout.");
  }catch(error){console.log(await p.locator(".mcp-scroll").innerText().catch(()=>""));throw error;}finally{await p.close();}
}
