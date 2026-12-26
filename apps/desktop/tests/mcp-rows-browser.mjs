import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";

// The normal Explorer and table commands come from the shared workbench fixture.
// This companion exposes native receipts, without making a delivery from the UI.
function rowBridge() {
  const original=window.__TAURI_INTERNALS__.invoke;
  const client={id:"row-client",label:"Row fixture",keyFingerprint:"a".repeat(64),clientKeyFingerprint:null,connected:true,status:"paired",grant:null};
  const state={pending:[],clients:[client],activity:[],message:"",configuration:null};
  const columns=[["id","bigint",false],["status","text",true],["visible","boolean",true],["other","bigint",true]]
    .map(([name,nativeType,nullable])=>({name,nativeType,nullable}));
  const scope={id:"scope-1",database:"postgres",connectionName:"Development",connectionRevision:"3",role:"ds_mcp_reader",schema:"public",table:"orders",primaryKey:"id",columns};
  const sample=[
    {id:"9007199254740992",status:"",visible:false},
    {id:"9007199254740993",status:"sample\u202E <img>",visible:true},
    {id:"9223372036854775807",status:null,visible:null},
  ];
  const f=window.rowFixture={calls:[],order:[],scope,review:null,client,reviews:0,scopes:0,oversized:false,stale:false,
    terminal(status){client.rowRead.status=status; client.rowRead.review.resultJson="";client.rowRead.review.afterKey=null;window.dispatchEvent(new Event("focus"));}};
  window.__TAURI_INTERNALS__.invoke=async function(cmd,a={}) {
    if(cmd==="mcp_clients_state"){f.order.push(cmd);return structuredClone(state);}
    if(!cmd.startsWith("mcp_row_"))return original(cmd,a);
    f.calls.push({cmd,...a});
    if(a.clientId!==client.id)throw Error("Wrong client");
    if(cmd==="mcp_row_scope"){
      if(f.rejectOnce) { f.rejectOnce=false; throw "Confirm the selected table and retry."; }
      if(a.sessionId!=="pg-session" || a.schema!=="public" || a.table!=="orders")throw Error("Wrong Explorer table");
      client.rowRead=null;scope.id="scope-"+ ++f.scopes;return structuredClone(scope);
    }
    if(cmd==="mcp_row_review"){
      if(a.scopeId!==scope.id || a.columns[0]!=="id" || a.columns.length>3 || ![1,3,5].includes(a.limit))throw Error("Invalid row scope");
      if(f.oversized)throw "The complete row page exceeds the 4 KiB disclosure limit.";
      const rows=sample.filter(r=>a.afterKey===null || BigInt(r.id)>BigInt(a.afterKey)).slice(0,a.limit)
        .map(row=>a.columns.map(c=>row[c]??null));
      const body={schema:scope.schema,table:scope.table,columns:a.columns.map(name=>({name,type:columns.find(c=>c.name===name).nativeType})),rows};
      f.review={id:"review-"+ ++f.reviews,scope,columns:a.columns,afterKey:a.afterKey,limit:a.limit,resultJson:JSON.stringify(body),rowCount:rows.length};
      return structuredClone(f.review);
    }
    if(cmd==="mcp_row_grant"){
      if(f.stale)throw "The reviewed page, source or access changed. Review a fresh page.";
      if(a.reviewId!==f.review.id || a.consent!==true || ![15,60].includes(a.minutes))throw Error("Invalid consent");
      client.rowRead={id:"grant-"+f.reviews,expiresAt:"2099-01-01T00:00:00Z",status:"active",review:structuredClone(f.review)};
    }else if(cmd==="mcp_row_revoke" && a.grantId===client.rowRead.id){
      // The revoke answers nothing; the page reads the state after it.
      f.terminal("revoked");f.order.push(cmd);return null;}
    else throw Error(cmd);
    return structuredClone(state);
  };
}
export async function verifyMcpRows(browser,origin,watch) {
  const p=await browser.newPage({viewport:{width:1440,height:900}});
  watch(p);
  const b=name=>p.getByRole("button",{name,exact:true}), h=name=>p.getByRole("heading",{name,exact:true});
  const c=name=>p.getByRole("checkbox",{name});
  const consent=c("Allow this client to receive the exact result shown."), submit=b("Grant one row read");
  const preview=b("Preview rows locally"), after=p.getByLabel("Start after id");
  const table=p.getByRole("table",{name:"Exact rows offered to the client"});
  const scope=async()=>{await h("Choose a row window").waitFor();await after.waitFor();};
  const chooseClient=()=>p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Row fixture/}).click();
  const calls=cmd=>p.evaluate(cmd=>window.rowFixture.calls.filter(args=>args.cmd===cmd),cmd);
  try {
    await p.addInitScript({content:[aiContextBridge,rowBridge].map(fn=>"("+fn.toString()+")();").join("\n")});
    await p.goto(origin);await b("AI integrations").click();await chooseClient();await b("Review row-read grant").click();
    await p.getByText(/Select a base table in a saved PostgreSQL connection/).waitFor();assert.equal((await calls("mcp_row_scope")).length,0);
    await b("Close AI integrations").click();await b("orders").click();await b("AI integrations").click();await chooseClient();
    await p.evaluate(()=>{window.rowFixture.rejectOnce=true;});
    await b("Review row-read grant").click();
    await p.getByText("Confirm the selected table and retry.").waitFor();
    assert.equal((await calls("mcp_row_review")).length,0);
    await b("Check selected table").click();await scope();
    assert(await c(/primary key, included/).isChecked());assert(await c(/primary key, included/).isDisabled());
    await after.fill("9223372036854775808");await preview.click();await p.getByRole("alert").getByText(/signed 64-bit/).waitFor();assert.equal((await calls("mcp_row_review")).length,0);
    await after.fill("-9223372036854775808");await c(/status · text/).check();await c(/visible · boolean/).check();assert(await c(/other · bigint/).isDisabled());
    await p.getByLabel("Row limit").selectOption("3");await p.evaluate(()=>{window.rowFixture.oversized=true;});await preview.click();
    await p.getByRole("alert").getByText(/4 KiB disclosure limit/).waitFor();assert.equal(await submit.count(),0);
    await p.evaluate(()=>{window.rowFixture.oversized=false;});await preview.click();await table.waitFor();
    assert(await submit.isDisabled());await table.getByRole("cell",{name:"9007199254740993",exact:true}).waitFor();
    assert.equal(await table.getByRole("cell",{name:"SQL NULL",exact:true}).count(),2);
    assert.equal(await table.getByRole("cell",{name:"false",exact:true}).count(),1);
    assert.equal(await table.getByRole("cell",{name:'""',exact:true}).count(),1);assert.equal(await table.locator("img").count(),0);
    const raw=await p.evaluate(()=>window.rowFixture.review.resultJson);
    await p.getByText("Exact result · "+Buffer.byteLength(raw)+" UTF-8 bytes",{exact:true}).click();
    await p.getByText("Exact UTF-8 bytes",{exact:true}).click();
    const bytes=await p.locator(".mr-layout details details pre").textContent();
    assert.equal(Buffer.from(bytes.replaceAll(" ",""),"hex").toString("utf8"),raw);
    assert((await p.locator(".mr-layout details > pre").first().innerText()).includes("\\u{202E}"));
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && e.clientWidth>0 && document.documentElement.scrollWidth<=innerWidth+1),"Row review overflow at "+width);
    }
    await p.setViewportSize({width:1440,height:900});
    await consent.check();await p.getByLabel("Expires after").selectOption("60");assert(!(await consent.isChecked()));
    await consent.check();await b("Change scope").click();await scope();await after.fill("9223372036854775807");
    await preview.click();await table.waitFor();await p.getByText(/No rows match this window/).waitFor();assert(await submit.isDisabled());
    await consent.check();await p.evaluate(()=>{window.rowFixture.stale=true;});await submit.click();
    await h("Check the row window").waitFor();assert.equal(await submit.count(),0);await p.evaluate(()=>{window.rowFixture.stale=false;});
    await b("Check selected table").click();await scope();await after.fill("9007199254740992");await c(/status · text/).check();await preview.click();
    await consent.check();await submit.click();await h("Active row grant").waitFor();
    const grants=await calls("mcp_row_grant");assert.deepEqual(grants.at(-1),{cmd:"mcp_row_grant",clientId:"row-client",reviewId:"review-3",minutes:15,consent:true});
    await b("Revoke row grant…").click();assert.equal(await p.evaluate(()=>document.activeElement.textContent),"Cancel");await p.keyboard.press("Escape");
    assert(await b("Revoke row grant…").evaluate(n=>n===document.activeElement));
    await p.evaluate(()=>window.rowFixture.terminal("delivered"));await h("Page delivered").waitFor();await p.getByText(/STDIO stream/).waitFor();
    assert(!(await p.locator(".mr-layout").innerText()).includes("from first key"));assert(!(await p.locator(".mr-layout").innerText()).includes("9007199254740993"));
    for(const [status,title] of [["uncertain","Delivery unconfirmed"],["expired","Row grant expired"],["changed","Row access changed"]]){
      await p.evaluate(s=>window.rowFixture.terminal(s),status);await h(title).waitFor();assert.equal(await submit.count(),0);
    }
    await b("Review another page").click();await scope();await after.fill("9223372036854775807");await preview.click();await consent.check();await submit.click();
    await h("Active row grant").waitFor();await b("Revoke row grant…").click();await b("Revoke row access").click();await h("Row grant revoked").waitFor();
    await p.evaluate(()=>{window.rowFixture.client.connected=false;window.rowFixture.client.status="disconnected";window.rowFixture.terminal("disconnected");});
    await h("Bridge disconnected").waitFor();assert(await b("Review another page").isDisabled());
    assert.equal((await calls("mcp_row_grant")).length,3);assert.equal((await calls("mcp_row_revoke")).length,1);
    const order=await p.evaluate(()=>window.rowFixture.order);assert.equal(order[order.indexOf("mcp_row_revoke")+1],"mcp_clients_state");
    console.log("MCP row renderer passed Explorer binding, exact typed and empty pages, byte inspection, limits, 7 viewport sizes, consent reset, stale review, one-use and terminal receipts.");
  } finally {await p.close();}
}
