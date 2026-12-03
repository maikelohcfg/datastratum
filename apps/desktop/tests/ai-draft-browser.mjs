import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";

// Compiled WebView with the assistant's instrumented bridge. A draft turn makes the same two
// reviewed sends as an explain turn; its statement reaches an SQL editor only when the operator
// opens it, and nothing in the flow starts a statement.
export async function verifyAiDraft(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p); await p.addInitScript(aiContextBridge);
  const b = n => p.getByRole("button",{name:n,exact:true});
  const h = n => p.getByRole("heading",{name:n,exact:true});
  const mode = v => p.evaluate(v => window.aiFixture.mode=v,v);
  const calls = a => p.evaluate(a => window.aiFixture.calls.filter(c=>c[0]===a).map(c=>c[1]),a);
  const draft = await (async () => {
    await p.goto(origin);
    return p.evaluate(() => window.aiFixture.draft);
  })();
  const prepare = async () => {
    await p.getByLabel("Assistant task").selectOption("draft");
    assert.match(await p.getByLabel("Prompt",{exact:true}).inputValue(),/^Write a query that lists the selected columns of public\.orders/);
    await p.getByText("The assistant runs nothing.").waitFor();
    await b("Review first request").click();await h("Review first request").waitFor();
  };
  const exchange = async () => {
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();
    await b("Allow one metadata read").click();await h("Review metadata disclosure").waitFor();
    await b("Send metadata once").click();
  };
  try {
    await b("orders").click();await b("Configure one turn").click();await h("Prepare an assistant turn").waitFor();
    assert.deepEqual(await p.getByLabel("Assistant task").locator("option").allInnerTexts(),
      ["Explain column metadata","Draft a query","Investigate a query for an index","Explore related tables · table list unavailable"]);
    await prepare();
    const reviewed = (await calls("review")).at(-1);
    assert.equal(reviewed.task,"draft");assert.equal(reviewed.indexQuery,null);assert.equal(reviewed.localOnly,true);
    assert.equal((await calls("send")).length,0);
    await exchange();await h("Drafted query").waitFor();
    await p.getByText("The provider replied with one SELECT statement. The turn is closed.",{exact:true}).waitFor();
    // The statement is shown as text, exactly as the native side returned it, and nothing has opened or run.
    assert.equal(await p.getByLabel("Drafted SQL").innerText(),draft);
    assert.equal(await p.locator(".ai-panel img").count(),0);
    assert.equal((await calls("send")).length,2);assert.equal((await calls("allow")).length,1);
    assert.equal((await calls("editor_open")).length,0);
    await p.getByText(/DataStratum has not run or checked this statement/).waitFor();
    await p.getByText("Complete provider reply").click();
    assert.match(await p.locator(".ai-payload .ai-plain").innerText(),/^```sql\n[\s\S]+<img src=x>/);
    for (const [width,height] of [[1440,900],[1024,720],[820,680],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      const fit = await p.locator(".ai-scroll").evaluate(s => s.scrollWidth <= s.clientWidth+1 && s.querySelector(".ai-sql").scrollWidth <= s.querySelector(".ai-sql").clientWidth+1);
      assert(fit,"Drafted query overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});

    // A failed editor open leaves the draft in place and says so.
    await mode("no-editor");await b("Open in SQL editor").click();
    await p.getByText("An SQL editor could not be opened on this connection. Check the connection and try again.").waitFor();
    assert.equal(await p.getByRole("tab",{name:/^query-\d+\.sql$/}).count(),0);

    // Opening hands the exact text to one ordinary editor on the same session and focuses it.
    await mode("normal");await b("Open in SQL editor").click();
    const tab = p.getByRole("tab",{name:"query-1.sql",exact:true});
    await tab.waitFor();assert.equal(await tab.getAttribute("aria-selected"),"true");
    const editor = p.getByRole("textbox",{name:"SQL editor query-1.sql",exact:true});
    await editor.waitFor();
    assert.equal((await editor.inputValue()).replace(/\r\n/g,"\n"),draft);
    const opened = await calls("editor_open");
    assert.equal(opened.length,2);assert(opened.every(a => a.sessionId === "pg-session"));
    for (const started of ["editor_start","editor_estimate"]) assert.equal((await calls(started)).length,0,started + " ran");
    assert.equal((await calls("send")).length,2);

    // The assistant tab keeps the closed turn and reports the handoff.
    await p.getByRole("tab",{name:/AI context/}).click();await h("Drafted query").waitFor();
    await p.getByText("Opened as unsent text in a new SQL editor.").waitFor();

    // A reply that is not one SELECT stays text: no statement and no editor action.
    await b("New turn…").click();await h("Prepare an assistant turn").waitFor();
    assert.equal(await p.getByLabel("Assistant task").inputValue(),"explain");
    await prepare();await mode("write");await exchange();await h("Provider reply").waitFor();
    await p.getByText("This reply is not exactly one SELECT statement, so it cannot be opened in an SQL editor. Nothing was run.").waitFor();
    assert.match(await p.locator(".ai-part > .ai-plain").innerText(),/DELETE FROM public\.orders;/);
    assert.equal(await b("Open in SQL editor").count(),0);assert.equal(await p.getByLabel("Drafted SQL").count(),0);
    assert.equal((await calls("editor_open")).length,2);

    // A provider that answers without asking for the metadata read: one send, and the panel says so.
    await mode("direct");await b("Prepare new turn").click();await h("Prepare an assistant turn").waitFor();
    await prepare();const sent = (await calls("send")).length, allowed = (await calls("allow")).length;
    await b("Send first request once").click();await h("Drafted query").waitFor();
    await p.getByText("The provider replied with one SELECT statement without asking for the column definitions. It had only the selected names. The turn is closed.",{exact:true}).waitFor();
    assert.equal((await calls("send")).length,sent+1);assert.equal((await calls("allow")).length,allowed);
    assert.equal(await p.getByLabel("Drafted SQL").innerText(),draft);

    // An explain turn is unchanged: its reply never offers an editor.
    await mode("normal");await b("Prepare new turn").click();await h("Prepare an assistant turn").waitFor();
    await b("Review first request").click();await h("Review first request").waitFor();
    assert.equal((await calls("review")).at(-1).task,"explain");
    await exchange();await h("Provider reply").waitFor();
    assert.equal(await b("Open in SQL editor").count(),0);
    assert.equal(await p.getByText(/cannot be opened in an SQL editor/).count(),0);
  } finally {await p.close();}
  console.log("AI draft renderer passed for the reviewed two-request turn, exact statement text, five sizes, editor handoff and failure, a refused write reply, a reply without the metadata read and the unchanged explain turn.");
}
