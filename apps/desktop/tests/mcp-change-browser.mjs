import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";
import { mcpEventFixture } from "./mcp-event-fixture.mjs";
import { readFileSync } from "node:fs";

function changeBridge(sql) {
  const original=window.__TAURI_INTERNALS__.invoke;
  const owner=window.aiFixture.source;Object.assign(owner,{environment:"Staging",connectionName:"Staging"});
  const user={id:"c1",label:"Codex CLI",keyFingerprint:"b".repeat(64),clientKeyFingerprint:null,connected:true,status:"paired",grant:null};
  const alternative={...user,id:"c2",label:"Another client"};
  const view={clients:[user,alternative],pending:[],configuration:null,message:"",activity:[],changeReceipts:[]};
  const key="9007199254740993",old="open <img>",replacement="paid\u202e<img>";
  const columns=[["id","bigint",false],["status","text",false],["comment","text",true]].map(([name,nativeType,nullable],i)=>({
    name,nativeType,nullable,number:i+1,comparable:true,hasDefault:false,generated:false,identity:false,insertable:false,updatable:false}));
  const scope={id:"scope",connectionId:"pg",connectionName:"Staging",connectionRevision:3,database:"postgres",schema:"public",table:"orders",keyColumn:"id",keyValue:key,
    column:"status",expected:old,writer:"ds_mcp_row_writer",relationOid:"16388",xmin:"740",wrapBoundary:"4294968036",sql};
  const f=window.changeTest={view,user,scope,calls:[],order:[],result:"committed",nextObservation:"intended",scopeReads:0,
    phase(phase,value=replacement){const g=user.change;Object.assign(g,{phase,canRevoke:true,replacement:value,proposalId:"p",approvalId:"a",digest:"d".repeat(64),decisionExpiresAt:g.expiresAt});
      window.dispatchEvent(new Event("focus"));},
    finish(status){const g=user.change;g.phase=status;g.jobId="j";Object.assign(g,status==="conflict"?{observation:"different",observed:"shipped"}:{});
      view.changeReceipts=[{jobId:"j",approvalId:"a",status,...(status==="failed"?{sqlstate:"42501"}:{}),canVerify:["unknown","conflict"].includes(status),observation:g.observation}];
      window.dispatchEvent(new Event("focus"));},
    expire(){user.change.phase="expired";user.change.canRevoke=false;window.dispatchEvent(new Event("focus"));}};
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(cmd==="table_open")return {tabId:"table-1",connectionId:"pg",connectionRevision:3,schema:"public",name:"orders",kind:"table",role:"operator",columns,
      foreignKeys:[],keyColumns:[1],canInsert:false,canUpdate:false,canDelete:false,readOnlyReason:null};
    if(cmd==="table_page")return {rows:[{rowId:"opaque-row",hasEditIdentity:true,values:[{kind:"int64",value:key},{kind:"text",value:old},{kind:"text",value:"nullable"}]}],hasMore:false,nextCursor:null};
    if(cmd==="mcp_clients_state"){f.order.push(cmd);return structuredClone(view);}
    if(!cmd.startsWith("mcp_change_"))return original(cmd,a);
    f.calls.push({cmd,...a});
    if(cmd==="mcp_change_scope"){
      if(a.clientId!==user.id && a.clientId!==alternative.id || a.column!==2 || a.sessionId!==owner.sessionId || a.tabId!=="table-1" || a.rowId!=="opaque-row")throw "Wrong selected cell";
      const copy={...scope,id:"scope-"+ ++f.scopeReads};if(f.mismatch)copy.expected="different version";return copy;
    }
    if(cmd==="mcp_change_grant"){
      if(a.clientId!==user.id || !a.consent)throw "Unexpected grant";
      user.change={id:"grant-"+f.scopeReads,scope,canRevoke:true,expiresAt:"2099-01-01T00:00:00Z",phase:"granted",replacement:null,proposalId:null,approvalId:null,jobId:null,digest:null,
        decisionExpiresAt:null,observation:null,observed:null};
    }else if(cmd==="mcp_change_decide"){
      if(user.change.phase!=="review" || a.approvalId!==user.change.approvalId || a.digest!==user.change.digest || a.clientId!==user.id)throw "Request changed";
      if(a.approve)f.finish(f.result);else f.phase("declined");
    }else if(cmd==="mcp_change_revoke"){user.change.canRevoke=false;if(["proposed","review","granted"].includes(user.change.phase))user.change.phase="revoked";
      // The revoke answers nothing; the page reads the state after it.
      f.order.push(cmd);return null;}
    else if(cmd==="mcp_change_verify"){
      const receipt=view.changeReceipts.find(r=>r.jobId===a.jobId && r.canVerify); if(!receipt)throw "Missing receipt";
      receipt.observation=f.nextObservation;
      if(user.change)Object.assign(user.change,{observation:f.nextObservation,observed:f.nextObservation==="intended"?replacement:null});
    }else if(cmd==="mcp_change_archive"){f.finish("archived");}
    else throw Error(cmd);
    return structuredClone(view);
  };
}
export async function verifyMcpChange(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  const sqlExample=readFileSync(new URL("../../../fixtures/mcp/row-proposal.sql",import.meta.url),"utf8").trimEnd();
  const b=name=>p.getByRole("button",{name,exact:true}),h=name=>p.getByRole("heading",{name,exact:true});
  const entry=b("Allow a row change proposal…"),consent=p.getByRole("checkbox",{name:"Allow this client to submit one replacement text value."});
  const calls=cmd=>p.evaluate(cmd=>window.changeTest.calls.filter(c=>c.cmd===cmd),cmd);
  const phase=state=>p.evaluate(s=>window.changeTest.phase(s),state);
  const grid=p.getByRole("grid");
  try{
    await p.addInitScript({content:[aiContextBridge,mcpEventFixture].map(fn=>"("+fn.toString()+")();").join("")+"("+changeBridge.toString()+")("+JSON.stringify(sqlExample)+");"});
    await p.goto(origin);await b("orders").click();await grid.getByRole("gridcell",{name:"open <img>",exact:true}).waitFor();
    assert(await entry.isDisabled());await grid.getByRole("gridcell",{name:"nullable",exact:true}).click();assert(await entry.isDisabled());
    await grid.getByRole("gridcell",{name:"open <img>",exact:true}).click();await entry.click();
    await p.getByLabel("Paired client").selectOption("c1");await consent.waitFor();assert(await b("Allow one proposal").isDisabled());
    await consent.check();await p.getByLabel("Paired client").selectOption("c2");await consent.waitFor();assert(!(await consent.isChecked()));
    await p.evaluate(()=>window.changeTest.mismatch=true);await p.getByLabel("Paired client").selectOption("c1");await b("Check selected cell").waitFor();
    assert.equal(await consent.count(),0);await p.evaluate(()=>window.changeTest.mismatch=false);await b("Check selected cell").click();
    await consent.check();await b("Allow one proposal").click();await h("Proposal scope active").waitFor();
    const scopes=await calls("mcp_change_scope");assert.deepEqual(Object.keys(scopes[0]).sort(),["cmd","clientId","column","rowId","sessionId","tabId"].sort());
    await phase("proposed");await h("Row change proposed").waitFor();assert.equal(await b("Review approval…").count(),0);
    await phase("review");await h("Review staging row change").waitFor();await p.getByText("Exact SQL and six typed parameters",{exact:true}).click();
    assert.equal(await p.locator(".mcp-scroll details pre").first().textContent(),sqlExample);
    assert.equal(await p.locator(".mcp-scroll img").count(),0);await p.getByText("$6 · numeric",{exact:true}).waitFor();
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]){
      await p.setViewportSize({width,height});assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1),"Overflow at "+width);
    }
    await b("Review approval…").click();const modal=p.getByRole("dialog");
    assert(await b("Back to review").evaluate(e=>e===document.activeElement));assert.equal(await modal.locator("pre").first().textContent(),sqlExample);
    await modal.getByText("ds_mcp_row_writer",{exact:true}).waitFor();await modal.getByText("4294968036",{exact:true}).waitFor();
    await p.keyboard.press("Escape");assert.equal((await calls("mcp_change_decide")).length,0);
    await b("Review approval…").click();await p.evaluate(()=>window.changeTest.expire());await h("Proposal expired").waitFor();assert.equal(await modal.count(),0);
    await phase("review");await b("Review approval…").click();await p.evaluate(()=>window.changeTest.result="unknown");await b("Approve and apply once").click();
    await h("Commit outcome unknown").waitFor();assert.equal(await b("Approve and apply once").count(),0);
    const decisions=await calls("mcp_change_decide");assert.deepEqual(decisions,[{cmd:"mcp_change_decide",clientId:"c1",approvalId:"a",digest:"d".repeat(64),approve:true}]);
    await p.evaluate(()=>window.changeTest.nextObservation="busy");await b("Verify on fresh session").click();await h("Original writer still active").waitFor();
    await p.evaluate(()=>window.changeTest.nextObservation="oversized");await b("Verify on fresh session").click();await h("Current value exceeds the preview limit").waitFor();
    await p.evaluate(()=>window.changeTest.nextObservation="intended");await b("Verify on fresh session").click();await h("Intended value observed").waitFor();await h("Commit outcome unknown").waitFor();
    await p.evaluate(()=>window.changeTest.finish("conflict"));await h("Row changed before apply").waitFor();await b("Keep database value").click();await h("Conflict reviewed").waitFor();
    await phase("running");await b("Revoke scope…").click();
    await modal.getByText(/A commit already sent to PostgreSQL can finish/).waitFor();await b("Revoke scope").click();await h("Applying approved change").waitFor();
    assert.equal(await b("Revoke scope…").count(),0);
    await p.evaluate(()=>window.changeTest.finish("failed"));await h("Staging change rolled back").waitFor();await p.getByText("42501",{exact:true}).waitFor();
    await p.evaluate(()=>{const f=window.changeTest;f.phase("review",f.scope.expected);});
    await p.getByText("The proposed text matches the current value. Decline this request.").waitFor();
    assert(await b("Review approval…").isDisabled());
    await b("Decline").click();await h("Request declined").waitFor();assert.equal((await calls("mcp_change_decide")).at(-1).approve,false);
    await phase("granted");await b("Revoke scope…").click();await b("Revoke scope").click();await h("Proposal scope revoked").waitFor();
    {const order=await p.evaluate(()=>window.changeTest.order);assert.equal(order[order.lastIndexOf("mcp_change_revoke")+1],"mcp_clients_state");}assert.equal(await b("Review selected cell").count(),0);
    await p.setViewportSize({width:1440,height:900});await phase("review");await p.evaluate(()=>window.emitMcpFixture("mcp-change-request",{clientId:"c1"}));
    await b("Review staging row change").click();await h("Review staging row change").waitFor();
    await p.evaluate(()=>window.changeTest.result="committed");await b("Review approval…").click();await b("Approve and apply once").click();await h("Staging change committed").waitFor();
    await b("Revoke scope…").click();await modal.getByText(/End this client’s access to the job status/).waitFor();await b("Revoke scope").click();
    await h("Staging change committed").waitFor();assert.equal(await b("Revoke scope…").count(),0);
    await p.evaluate(()=>{const f=window.changeTest;f.finish("unknown");f.view.clients=[];window.dispatchEvent(new Event("focus"));});
    await h("Local row change receipts").waitFor();
    await p.evaluate(()=>window.changeTest.nextObservation="original");await b("Verify on fresh session").click();await p.getByText("Original value observed",{exact:true}).waitFor();
    assert.equal((await calls("mcp_change_verify")).at(-1).jobId,"j");
    console.log("MCP change renderer passed staging grid/cell identity, consent, exact six parameters, seven widths, single-use decisions, expiry, verification, conflicts, revocation and retained receipts.");
  }finally{await p.close();}
}
