import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";
import { mcpEventFixture } from "./mcp-event-fixture.mjs";

// Compiled WebView with the assistant's instrumented bridge and the native event channel.
// Reply text appears while a reviewed request is in flight and is replaced when the turn settles.
export async function verifyAiStream(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p); await p.addInitScript(aiContextBridge); await p.addInitScript(mcpEventFixture);
  const b = n => p.getByRole("button",{name:n,exact:true});
  const h = n => p.getByRole("heading",{name:n,exact:true});
  const mode = v => p.evaluate(v => window.aiFixture.mode=v,v);
  const resume = () => p.evaluate(() => window.aiFixture.resume());
  const so = p.getByLabel("Received so far, not yet checked",{exact:true});
  const report = p.getByLabel("Provider report",{exact:true});
  const toMetadata = async () => {
    await b("Review first request").click();await h("Review first request").waitFor();
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();
    await b("Allow one metadata read").click();await h("Review metadata disclosure").waitFor();
  };
  const fresh = async () => {await b("Prepare new turn").click();await h("Prepare an assistant turn").waitFor();};
  // The workbench sizes its panes after a resize, so the panel is measured once that has settled.
  const fitted = what => p.waitForFunction(() => { const s = document.querySelector(".ai-scroll"); return s.scrollWidth <= s.clientWidth+1; },null,{timeout:3000})
    .catch(() => assert.fail(what));
  try {
    await p.goto(origin);await b("orders").click();await b("Configure one turn").click();await h("Prepare an assistant turn").waitFor();
    await toMetadata();
    assert.equal(await so.count(),0);assert.equal(await report.count(),0);

    // Text arrives in order while the request is in flight. Nothing else reaches the panel.
    await mode("stream");await b("Send metadata once").click();
    await h("Waiting for the provider").waitFor();await so.waitFor();
    assert.equal(await so.innerText(),"The selected columns are ");
    await p.getByText("Received so far · not yet checked",{exact:true}).waitFor();
    await p.getByText("Incomplete text from the provider, shown as it arrives. The desktop checks the complete reply before the turn continues, and may refuse it.").waitFor();
    assert(await b("Stop waiting").isEnabled());
    for (const [width,height] of [[1440,900],[820,680],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      await fitted("Reply stream overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});

    // The settled turn replaces the streamed text and shows what the provider reported.
    await resume();await h("Provider reply").waitFor();
    assert.equal(await so.count(),0);
    assert.match(await p.locator(".ai-part > .ai-plain").innerText(),/^A literal <img src=x> provider reply\.$/);
    assert.equal(await p.locator(".ai-panel img").count(),0);
    assert.deepEqual(await report.locator("div").allInnerTexts().then(rows => rows.map(r => r.replace(/\s+/g," "))),
      ["Tokens 412 input · 1,087 output · 2 requests","Rate limit 59 requests remaining · 149,000 tokens remaining · resets 6m0s"]);
    for (const [width,height] of [[820,680],[360,640]]) {
      await p.setViewportSize({width,height});
      await fitted("Provider report overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});

    // Stopping mid-stream keeps the delivery-unconfirmed outcome and discards the partial text.
    await mode("normal");await fresh();await toMetadata();
    await mode("stream");await b("Send metadata once").click();await so.waitFor();
    await b("Stop waiting").click();await h("Delivery unconfirmed").waitFor();
    assert.equal(await so.count(),0);
    assert.equal(await p.getByText("The selected columns are").count(),0);
    await resume();
    assert.equal(await h("Delivery unconfirmed").count(),1);assert.equal(await so.count(),0);

    // Text streamed for the first request is gone when the provider asks for a tool.
    await mode("normal");await fresh();
    await b("Review first request").click();await h("Review first request").waitFor();
    await mode("stream");await b("Send first request once").click();await so.waitFor();
    await resume();await h("Allow this metadata read?").waitFor();
    assert.equal(await so.count(),0);
    assert.match(await report.innerText(),/Tokens\s+412 input · 1,087 output · 1 request$/m);
    await mode("normal");await b("Decline tool").click();await h("Metadata read declined").waitFor();

    // A refused request shows the HTTP status and the wait the provider asked for, and no provider text.
    await fresh();await b("Review first request").click();await h("Review first request").waitFor();
    await mode("rate-limited");await b("Send first request once").click();await h("Provider request failed").waitFor();
    assert.equal((await report.innerText()).replace(/\s+/g," "),"Provider failure HTTP 429 · retry after 7 s · rate_limited");
    await p.getByText("The provider is limiting requests. Try again later.").waitFor();
  } finally {await p.close();}
  console.log("AI reply stream passed for ordered text in flight, ignored foreign and out-of-order fragments, four sizes, usage and rate limits, stop mid-stream, a tool request after streamed text and a refused request's status.");
}
