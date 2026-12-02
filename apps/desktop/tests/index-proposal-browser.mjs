import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";

export async function verifyIndexProposal(browser, origin, watch) {
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);
  await page.addInitScript(aiContextBridge);
  const button = name => page.getByRole("button", {name, exact:true});
  const heading = name => page.getByRole("heading", {name, exact:true});
  const badge = phase => page.locator(".idx-badge").filter({hasText:phase}).waitFor();
  const count = action => page.evaluate(a => window.aiFixture.calls.filter(([cmd]) => cmd === a).length,action);
  const entry = () => button("Open index proposal").click();
  const back = () => button("Close index proposal for orders").click();
  const approval = () => button("Review approval…").click();
  const modal = page.getByRole("dialog");
  async function revisit(phase, seconds=0) {
    await back();
    await page.evaluate(([phase,seconds]) => {
      const current = Array.from(window.aiFixture.proposals.values()).at(-1);
      current.phase=phase;
      current.remainingSeconds=seconds;
    },[phase,seconds]);
    await entry();
    await heading("Create an index on orders").waitFor();
  }
  try {
    await page.goto(origin);
    await button("orders").click();
    await button("Configure one turn").click();
    await heading("Prepare an assistant turn").waitFor();
    assert.equal(await page.getByLabel("Assistant task").inputValue(),"metadata");
    await page.getByLabel("Assistant task").selectOption("index");
    await page.getByLabel("Return column").selectOption("id");
    await page.getByLabel("Equality column").selectOption("customer_id");
    await page.getByLabel("Order by descending").selectOption("placed_at");
    await page.getByLabel("Equality value · bigint").fill("9223372036854775808");
    assert(await button("Review first request").isDisabled());
    await page.getByLabel("Equality value · bigint").fill("42");
    await button("Review first request").click();
    await heading("Review first request").waitFor();
    assert.equal(await count("send"),0);
    await page.getByText(/Inspect complete disclosure/).click();
    let disclosure=JSON.parse(await page.locator(".ai-payload pre").first().textContent());
    assert.deepEqual(disclosure.query,{projection:"id",equality:"customer_id",ordering:"placed_at",value:"42"});
    await button("Send first request once").click();
    await heading("Allow this estimated plan?").waitFor();
    assert.equal(await count("allow"),0);
    await button("Allow one estimated plan").click();
    await heading("Review plan disclosure").waitFor();
    await page.getByText(/Inspect complete disclosure/).click();
    disclosure=JSON.parse(await page.locator(".ai-payload pre").first().textContent());
    assert.equal(disclosure.messages[1].plan[1].node,"Sort");
    assert.equal(await count("send"),1);
    await button("Send plan once").click();
    await entry();
    await badge("Awaiting approval");
    assert.equal(await count("index_approve"),0);
    const proposed=await page.evaluate(() => Array.from(window.aiFixture.proposals.values())[0]);
    assert.equal(await page.locator(".idx-panel").first().locator(".idx-sql code").textContent(),proposed.sql);
    await page.getByText("Inspect query and estimate").click();
    assert.equal(await page.locator(".idx-panel details .idx-sql code").textContent(),proposed.query);
    await page.getByText(/Bound parameter \$1 · bigint · 42/).waitFor();
    for (const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await page.setViewportSize({width,height});
      assert(await page.locator(".idx-scroll").evaluate(e => e.scrollWidth <= e.clientWidth+1),"Proposal overflow at " + width);
      await approval(); await modal.waitFor();
      assert(await button("Back to review").evaluate(e=>e===document.activeElement));
      assert.equal(await modal.locator("code").nth(1).textContent(),proposed.sql);
      assert(await modal.evaluate(e=> e.clientWidth >= e.scrollWidth && e.getBoundingClientRect().right <= innerWidth));
      await page.keyboard.press("Escape");
      await modal.waitFor({state:"detached"});
      assert(await button("Review approval…").evaluate(e=>e===document.activeElement));
    }
    await page.setViewportSize({width:1440,height:900});
    await approval();
    await page.evaluate(() => {
      const current = Array.from(window.aiFixture.proposals.values())[0];
      current.digest = "replaced-digest";
      window.dispatchEvent(new Event("focus"));
    });
    await modal.waitFor({state:"detached"});
    assert.equal(await count("index_approve"),0);
    await approval();
    await button("Approve and run once").click();
    await badge("Commit acknowledged");
    assert.equal(await count("index_approve"),1);
    const grant=await page.evaluate(()=>window.aiFixture.calls.find(([cmd])=>cmd==="index_approve")[1]);
    assert.deepEqual(grant,{sessionId:"pg-session",proposalId:proposed.id,digest:"replaced-digest"});
    await button("Verify in fresh session").click();
    await badge("Index verified");
    assert.equal(await count("index_verify"),1);
    assert.equal(await button("Review approval…").count(),0);
    await revisit("review",300);
    await page.evaluate(()=>window.aiFixture.mode="lost-commit");
    await approval();
    await button("Approve and run once").click();
    await badge("Outcome unknown");
    assert.equal(await count("index_approve"),2);
    for (const [phase,label] of [["busy","Writer still active"],["unavailable","Verification unavailable"],["observed","Definition matches"]]) {
      await page.evaluate(p=>window.aiFixture.verifyPhase=p,phase);
      await button("Verify in fresh session").click();
      await badge(label);
    }
    assert.equal(await count("index_approve"),2);
    for (const [phase,label] of [["absent","Index absent"],["conflict","Different definition"],["production","Blocked by policy"],["changed","Connection changed"],["stale","Precondition changed"],["failed","Build failed"]]) {
      await revisit(phase);
      await badge(label);
      assert.equal(await button("Review approval…").count(),0);
    }
    await revisit("review",300);
    await button("Decline").click();
    await badge("Declined");
    assert.equal(await count("index_decline"),1);
    await revisit("review",1);
    await approval();
    await modal.waitFor({state:"detached"});
    assert(await button("Review approval…").isDisabled());
    await back();
    await button("Prepare new turn").click();
    await heading("Prepare an assistant turn").waitFor();
    await page.getByText(/Saved index proposals · 1/).click();
    await button("Open orders_customer_id_placed_at_idx · "+proposed.id.slice(0,8)).click();
    await heading("Create an index on orders").waitFor();
    assert.equal(await count("index_approve"),2);
  } finally { await page.close(); }
  console.log("Index proposal renderer passed both disclosure grants, seven viewport sizes, one-time review, recovery and fresh verification.");
}
