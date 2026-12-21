import assert from "node:assert/strict";
import { mcpEventFixture } from "./mcp-event-fixture.mjs";
import { savedComparison } from "./schema-comparison-browser.mjs";
import { migrationFixture } from "./migration-plan-browser.mjs";

function grantedPair() {
  const native=window.__TAURI_INTERNALS__, invoke=native.invoke;
  const [reference,target]=window.comparisonTest.receipts;
  const client={id:"paired",label:"Codex CLI",keyFingerprint:"b".repeat(64),clientKeyFingerprint:null,connected:true,status:"paired",grant:null};
  const state={pending:[],clients:[client],activity:[],message:"",configuration:null};
  const f=window.grantTest={calls:[],order:[],ackFails:false,open:null};
  let scope=0;
  const originalRows=["quantity","ta\u202Ex","route","<packing>"].map(name=>({table:"Orders",kind:"column",name,classification:"changed"}));
  function review(r,t) {
    const limited=t.coverage==="limited";
    const result={schema:r.schema,reference:r.id,target:t.id,observations:limited?[]:originalRows,uncertainCount:limited?4:0};
    return {id:"review-"+ ++scope,reference:r,target:t,resultJson:JSON.stringify(result),canPropose:!limited};
  }
  f.open=(id,bad=false)=>{f.bad=bad;window.emitMcpFixture("mcp-migration-request",id);};
  native.invoke=async(cmd,args={})=>{
    if(cmd==="mcp_clients_state"){f.order.push(cmd);return structuredClone(state);}
    if(!cmd.startsWith("mcp_comparison_"))return invoke(cmd,args);
    f.calls.push({cmd,args});
    if(cmd==="mcp_comparison_captures")return args.offset===0 ? {offset:0,items:[],nextOffset:96} : args.offset===96 ? {offset:96,items:[],nextOffset:64} :
      {offset:64,items:[reference,target,window.comparisonTest.receipts.find(r=>r.id==="restricted")],nextOffset:null};
    if(cmd==="mcp_comparison_review"){
      f.review=review(window.comparisonTest.receipts.find(r=>r.id===args.referenceId),window.comparisonTest.receipts.find(r=>r.id===args.targetId));return structuredClone(f.review);
    }
    if(cmd==="mcp_comparison_grant"){
      if(args.reviewId!==f.review.id || args.consent!==true)throw Error("Unexpected consent");
      client.comparison={id:"grant-1",review:f.review,expiresAt:"2099-12-02T15:15:00Z",allowProposal:args.allowProposal,delivered:false,opened:false};
      return structuredClone(state);
    }
    if(cmd==="mcp_comparison_revoke"){
      if(client.comparison?.id!==args.grantId)throw Error("Unexpected grant");
      // The revoke answers nothing; the page reads the state after it.
      delete client.comparison;f.order.push(cmd);return null;
    }
    if(cmd==="mcp_comparison_take")return {reference,target,planFingerprint:(f.bad?"e":"d").repeat(64)};
    if(cmd==="mcp_comparison_opened"){
      if(f.ackFails)throw Error("Revoked during handoff");
      client.comparison.opened=true;client.comparison.delivered=true;
      return;
    }
    throw Error(cmd);
  };
}

export async function verifyMcpComparison(browser,origin,watch) {
  const p=await browser.newPage({viewport:{width:1440,height:900}});watch(p);
  try{
    await p.addInitScript({content:[savedComparison,migrationFixture,mcpEventFixture,grantedPair].map(fn=>"("+fn.toString()+")();").join("")});
    await p.goto(origin);
    const b=name=>p.getByRole("button",{name,exact:true}), h=name=>p.getByRole("heading",{name,exact:true});
    const check=name=>p.getByRole("checkbox",{name,exact:true}), pick=p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Codex CLI/});
    const entry=async(label)=>{await pick.click();await b(label).click();};
    await b("AI integrations").click();await entry("Review comparison grant");
    await b("Load more captures").click();await b("Load more captures").click();await p.getByLabel("Target capture").selectOption("restricted");
    await b("Review selected captures").click();
    const open=check("Allow the client to open a migration proposal in DataStratum");
    const consent=check("Allow this session to receive the exact comparison result.");
    await p.getByText(/0 confirmed · 4 uncertain/).waitFor();assert(await open.isDisabled());
    await consent.check();await b("Change captures").click();await p.getByLabel("Target capture").selectOption("stage");
    await b("Review selected captures").click();await h("What the client can read").waitFor();
    assert(!(await consent.isChecked()));
    const exact=p.getByText(/^Exact comparison result · \d+ bytes$/);
    await exact.click();
    const payload=await p.evaluate(()=>window.grantTest.review.resultJson);
    assert.equal(await p.locator(".mcg-layout pre").first().textContent(),payload.replace("\u202E","\\u{202E}"));
    await p.getByText("Exact UTF-8 bytes",{exact:true}).click();
    assert.equal(await p.locator(".mcg-layout pre").last().textContent(),Buffer.from(payload).toString("hex").match(/../g).join(" "));
    await b("Show all 4 differences").click();await p.getByText("<packing>",{exact:true}).waitFor();
    await consent.check();await open.check();assert(!(await consent.isChecked()));await consent.check();
    await p.getByLabel("Duration").selectOption("60");assert(!(await consent.isChecked()));
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]){
      await p.setViewportSize({width,height});
      assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1),"overflow at "+width);
    }
    await p.setViewportSize({width:1280,height:800});
    assert(await b("Grant comparison access").isDisabled());await consent.check();await b("Grant comparison access").click();
    await h("Schema comparison grant").waitFor();
    assert.deepEqual(await p.evaluate(()=>window.grantTest.calls.find(c=>c.cmd==="mcp_comparison_grant").args),
      {clientId:"paired",reviewId:"review-2",minutes:60,allowProposal:true,consent:true});
    // A failed acknowledgement must retire the tentative new document.
    await p.evaluate(()=>{window.grantTest.ackFails=true;window.grantTest.open("revoked");});
    await p.waitForFunction(()=>window.grantTest.calls.some(c=>c.cmd==="mcp_comparison_opened" && c.args.requestId==="revoked"));
    await p.waitForFunction(()=>!document.querySelector('[id^="mcp-plan-"][role="tab"]'));
    // A changed native plan fingerprint must never produce an opened receipt.
    await p.evaluate(()=>window.grantTest.open("changed",true));
    await p.waitForFunction(()=>window.grantTest.calls.some(c=>c.args.requestId==="changed"));
    await p.getByRole("tab",{name:"AI integrations"}).click();
    assert(!(await p.evaluate(()=>window.grantTest.calls.some(c=>c.cmd==="mcp_comparison_opened" && c.args.requestId==="changed"))));
    for(const id of ["first","again"]){
      await p.evaluate(id=>{window.grantTest.ackFails=false;window.grantTest.open(id);},id);
      const plan=p.getByRole("region",{name:"PostgreSQL migration plan"});await plan.getByRole("heading",{name:"Migration plan"}).waitFor();
      await p.waitForFunction(id=>window.grantTest.calls.some(c=>c.cmd==="mcp_comparison_opened" && c.args.requestId===id),id);
      assert.equal(await p.getByRole("tab",{name:"Migration plan · Staging"}).count(),1);
      assert.equal(await p.getByRole("tab",{name:"Migration plan · Staging"}).getAttribute("aria-selected"),"true");
      await p.getByRole("tab",{name:"AI integrations"}).click();
    }
    await h("Schema comparison grant").waitFor();await b("Revoke comparison grant…").click();
    assert.equal(await p.evaluate(()=>document.activeElement?.textContent),"Cancel");
    await p.keyboard.press("Escape");await b("Revoke comparison grant…").click();await b("Revoke comparison access").click();
    await h("Comparison grant ended").waitFor();
    assert.equal(await p.getByRole("tab",{name:"Migration plan · Staging"}).count(),1);
    assert.equal(await p.evaluate(()=>window.grantTest.calls.filter(c=>c.cmd==="mcp_comparison_revoke").length),1);
    const order=await p.evaluate(()=>window.grantTest.order);assert.equal(order[order.indexOf("mcp_comparison_revoke")+1],"mcp_clients_state");
    console.log("MCP comparisons passed · pagination, limited visibility, exact result, separate consent, expiry choice, reviewed fingerprint, focused plan, revoke and 7 viewport sizes.");
  }finally{await p.close();}
}
