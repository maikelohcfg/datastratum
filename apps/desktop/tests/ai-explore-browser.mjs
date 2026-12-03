import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";

// Adds a multi-step turn to the assistant's instrumented bridge. The provider's replies are
// scripted: a tool request per reply, then an answer, then the replies to one follow-up question.
export function aiExploreBridge() {
  const base = window.__TAURI_INTERNALS__.invoke, f = window.aiFixture;
  const turns = new Map(), size = s => new TextEncoder().encode(s).length;
  const body = (id, value) => { const raw = JSON.stringify(value); return {id, body:raw, bytes:size(raw)}; };
  f.tables = ["customers","order_notes","orders","t04","t05","t06","t07","t08","t09","t10"];
  f.results = {
    listTables: '{"not_shown":0,"schema":"public","tables":["public.customers","public.<img src=x>","public.orders"]}',
    listForeignKeys: '{"not_shown":2,"referenced_by":[],"references":[{"columns":["customer_id"],"constraint":"orders_customer_id_fkey","referenced_columns":["id"],"table":"public.customers"}],"table":"public.orders"}',
    describeTable: '{"columns":[{"name":"id","nullable":false,"type":"bigint"}],"not_shown":0,"table":"public.customers"}',
  };
  // The sentences the native side writes for the operator, mirrored for the bridge.
  const count = n => n + " table" + (n === 1 ? "" : "s");
  const every = n => n === 0
    ? "every table of schema public that the metadata role can describe (at most 256 names). You approved every table in the list you chose from; a table added since then would also be named."
    : "every table of schema public that the metadata role can describe, including " + count(n) + " you did not approve (at most 256 names). That count is from the list you chose from; a table added since then would also be named.";
  const detail = (t, r) => r.tool === "listTables" ? "List " + every(t.unapproved)
    : r.tool === "describeTable" ? "Read the column names, types and nullability of " + r.target + "."
    : "List the validated foreign keys between " + r.target + " and the other tables you approved. Keys to other tables are counted, not named.";
  const script = () => [{tool:"listTables",target:"public"},{tool:"listForeignKeys",target:"public.orders"},{tool:"describeTable",target:"public.customers"},
    {answer:"public.orders references public.customers through customer_id. <img src=x>"},{tool:"describeTable",target:"public.orders"},{answer:"The key column is customer_id, a bigint."}];
  window.__TAURI_INTERNALS__.invoke = async (cmd, a = {}) => {
    if (cmd === "ai_context_open") return {...await base(cmd, a), table:a.table};
    // The table list is read only when the operator picks the multi-step task.
    if (cmd === "ai_context_tables") {
      f.calls.push(["tables",a]);
      if (f.noTables) throw "This schema's tables could not be listed, so a multi-step turn is unavailable.";
      return {tables:[...f.tables],more:0,notice:"During the turn the provider may ask for the names of every table of schema public that the metadata role can describe: " + count(f.tables.length) +
        ", including any you do not select here. It receives them only if you allow that request and then send its result."};
    }
    if (cmd === "ai_context_review" && a.task === "explore") {
      f.calls.push(["review",a]);
      if (a.columns.length || a.indexQuery || !a.tables?.length || a.tables.length > 8 || a.tables.some(t => !f.tables.includes(t))) throw "Invalid fixture scope";
      const id = "explore-" + (turns.size + 1), tables = a.tables.map(t => "public." + t);
      const t = {id,contextId:a.contextId,recipient:f.recipients.find(r => r.id === a.recipientId),columns:[],metadata:[],message:"Review the exact first request before sending it.",
        events:["first_reviewed"],task:"explore",sqlDraft:null,indexQuery:null,proposalId:null,plan:[],usage:null,rateLimit:null,failure:null,phase:"firstReview",
        unapproved:f.tables.length - tables.length,
        explore:{schema:"public",tables,request:null,result:null,answer:null,reads:[],requests:1,disclosedBytes:0,followed:false,
          listNotice:"The provider may ask to list " + every(f.tables.length - tables.length) + " That request needs your decision when it arrives."},
        disclosure:body(id + "-1",{prompt:a.prompt,approved_scope:{schema:"public",tables}}),script:script()};
      turns.set(id,t);
      const {script:_,unapproved:__,...view} = t; return structuredClone(view);
    }
    const t = turns.get(a.turnId);
    if (!t || !cmd.startsWith("ai_context_")) return base(cmd, a);
    const action = cmd.slice("ai_context_".length), e = t.explore;
    f.calls.push([action,a]);
    const close = (phase, message) => { t.phase = phase; t.message = message; t.disclosure = null; t.explore = null; t.events.push(phase); };
    if (action === "send") {
      if (a.consentId !== t.disclosure?.id || !["firstReview","metadataReview","followupReview"].includes(t.phase)) throw "Invalid disclosure";
      t.disclosure = null; e.result = null; t.events.push(t.phase.replace("Review","") + "_dispatched");
      const reply = f.mode === "denied" ? null : t.script.shift();
      if (!reply) close("denied","The provider requested a tool or scope outside this grant.");
      else if (reply.tool) { t.phase = "toolRequested"; e.request = {...reply,detail:detail(t,reply)}; t.message = "The provider asked for one read."; t.events.push("tool_requested"); }
      else if (!e.followed) { t.phase = "answered"; t.message = reply.answer; t.events.push("answered"); }
      else { t.phase = "completed"; t.message = reply.answer; t.events.push("completed"); }
    } else if (action === "allow") {
      if (t.phase !== "toolRequested") throw "Invalid tool grant";
      const result = f.results[e.request.tool];
      const listing = e.request.tool === "listTables";
      e.reads.push({tool:e.request.tool,target:e.request.target,bytes:size(result)}); e.request = null; e.result = result; e.requests++; e.disclosedBytes += size(result);
      t.phase = "metadataReview"; t.message = listing ? "This result names " + count(JSON.parse(result).tables.filter(n => !e.tables.includes(n)).length) +
        " you did not approve. Review the exact request that carries it before sending it, or keep it on this device." : "Review the exact request that carries this result before sending it.";
      t.disclosure = body(t.id + "-" + e.requests,{messages:["earlier",{tool_result:result}]}); t.events.push("tool_authorized","metadata_reviewed");
    } else if (action === "followup") {
      if (t.phase !== "answered" || !a.prompt.trim()) throw "A follow-up question is unavailable for this turn.";
      e.followed = true; e.answer = t.message; e.requests++; t.phase = "followupReview"; t.message = "Review the exact follow-up request before sending it.";
      t.disclosure = body(t.id + "-" + e.requests,{messages:["earlier",{answer:e.answer},{prompt:a.prompt}]}); t.events.push("followup_reviewed");
    } else if (action === "stop") {
      if (t.phase === "answered" || t.phase === "followupReview") { t.message = e.answer ?? t.message; e.answer = null; t.phase = "completed"; t.disclosure = null; t.events.push("completed"); }
      else if (t.phase === "toolRequested") close("declined","The metadata read was declined. Earlier requests of this turn were already sent.");
      else if (t.phase === "metadataReview") close("kept","The latest metadata result stayed on this device. Earlier requests of this turn were already sent.");
      else close("withheld","Stopped before dispatching the first request.");
    } else if (action !== "status") throw Error("Unexpected command " + cmd);
    const {script:_,unapproved:__,...view} = t; return structuredClone(view);
  };
}

// Compiled WebView with the instrumented bridge. A multi-step turn asks for a decision at every
// read and shows every request before it is sent.
export async function verifyAiExplore(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p); await p.addInitScript(aiContextBridge); await p.addInitScript(aiExploreBridge);
  const b = n => p.getByRole("button",{name:n,exact:true});
  const h = n => p.getByRole("heading",{name:n,exact:true});
  const calls = name => p.evaluate(name => window.aiFixture.calls.filter(c => c[0] === name).map(c => c[1]),name);
  const task = p.getByLabel("Assistant task",{exact:true});
  const fits = async what => {
    for (const [width,height] of [[1440,900],[1024,700],[820,680],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      // The workbench sizes its panes after a resize, so the panel is measured once that has settled.
      await p.waitForFunction(() => { const s = document.querySelector(".ai-scroll"); return s.scrollWidth <= s.clientWidth+1; },null,{timeout:3000})
        .catch(() => assert.fail(what + " overflow at " + width));
    }
    await p.setViewportSize({width:1440,height:900});
  };
  const budget = () => p.locator(".ai-budget p").innerText().then(t => t.replace(/\s+/g," "));
  const notice = p.getByLabel("Table list notice",{exact:true}), covers = p.getByLabel("What this read covers",{exact:true});
  const begin = async (tables = []) => {
    await task.selectOption("explore");await notice.waitFor();
    for (const name of tables) await p.getByRole("checkbox",{name,exact:true}).check();
    await b("Review first request").click();await h("Review first request").waitFor();
  };
  const fresh = async () => {await b("Prepare new turn").click();await h("Prepare an assistant turn").waitFor();};
  const read = async () => {await b("Allow one metadata read").click();await h("Review metadata disclosure").waitFor();};
  try {
    await p.goto(origin);await b("orders").click();await b("Configure one turn").click();await h("Prepare an assistant turn").waitFor();

    // Opening the assistant lists no tables. Picking the multi-step task does, and says before the
    // first request that the provider may ask for the whole list.
    assert.equal((await calls("tables")).length,0);
    assert.equal(await p.locator(".ai-tables").count(),0);
    await task.selectOption("explore");
    assert.equal(await notice.innerText(),"During the turn the provider may ask for the names of every table of schema public that the metadata role can describe: 10 tables, including any you do not select here. It receives them only if you allow that request and then send its result.");
    assert.equal((await calls("tables")).length,1);

    // The scope is chosen before anything is rendered: the opened table, and up to eight in all.
    assert.equal(await p.getByLabel("Prompt",{exact:true}).inputValue(),"How is public.orders related to the other approved tables?");
    const boxes = p.locator(".ai-tables input");
    assert.equal(await boxes.count(),10);
    assert.deepEqual(await p.locator(".ai-tables input:checked").evaluateAll(n => n.map(i => i.parentElement.textContent)),["orders"]);
    await p.getByText("at most 4 reads and 6 requests in the turn, 4 KiB per result and 12,288 bytes of results in all",{exact:false}).waitFor();
    for (const name of ["customers","order_notes","t04","t05","t06","t07","t08"]) await p.getByRole("checkbox",{name,exact:true}).check();
    assert(await p.getByRole("checkbox",{name:"t09",exact:true}).isDisabled(),"A ninth table could be approved");
    for (const name of ["order_notes","t04","t05","t06","t07","t08"]) await p.getByRole("checkbox",{name,exact:true}).uncheck();
    assert.deepEqual(await p.locator(".ai-catalog li").allInnerTexts(),["public.customers","public.orders"]);
    await fits("Scope form");
    await b("Review first request").click();await h("Review first request").waitFor();
    const [review] = await calls("review");
    assert.deepEqual([review.task,review.tables,review.columns,review.localOnly,review.indexQuery],["explore",["customers","orders"],[],true,null]);
    await p.getByText("list_tables, describe_table, list_foreign_keys").waitFor();
    await p.getByText("public.customers, public.orders").waitFor();
    await p.getByText("The provider may ask to list every table of schema public that the metadata role can describe, including 8 tables you did not approve (at most 256 names).",{exact:false}).waitFor();
    assert.equal(await budget(),"Turn budget · request 1 of 6 · 0 of 4 reads · 0 of 12,288 result bytes");

    // Nothing is read until the operator allows the one read the provider asked for.
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();
    assert.equal(await p.locator(".ai-part > .ai-tag").innerText(),"list_tables");
    // The decision states that the list holds tables the operator did not approve, and how many.
    assert.equal(await covers.innerText(),"List every table of schema public that the metadata role can describe, including 8 tables you did not approve (at most 256 names). That count is from the list you chose from; a table added since then would also be named.");
    await p.getByText("Read 1 of 4 · 4 KiB result at most · 8 seconds · 0 data rows").waitFor();
    assert.equal((await calls("allow")).length,0);
    await read();
    const result = p.getByLabel("Tool result",{exact:true});
    assert.equal(await p.getByLabel("Result notice",{exact:true}).innerText(),"This result names 1 table you did not approve. Review the exact request that carries it before sending it, or keep it on this device.");
    assert.equal(await result.innerText(),await p.evaluate(() => window.aiFixture.results.listTables));
    assert.equal(await p.locator(".ai-panel img").count(),0);
    assert.match(await budget(),/^Turn budget · request 2 of 6 · 1 of 4 reads · \d+ of 12,288 result bytes$/);
    assert.match(await p.getByLabel("Reads in this turn",{exact:true}).innerText(),/^list_tables · public · \d+ bytes$/);
    assert(await p.locator(".ai-payload pre").first().isHidden());
    await fits("Result review");

    // Each following read is asked for and reviewed the same way.
    for (const [tag,target] of [["list_foreign_keys","public.orders"],["describe_table","public.customers"]]) {
      await b("Send metadata once").click();await h("Allow this metadata read?").waitFor();
      assert.equal(await p.locator(".ai-part > .ai-tag").innerText(),tag);
      assert.equal(await covers.innerText(),tag === "describe_table" ? "Read the column names, types and nullability of " + target + "."
        : "List the validated foreign keys between " + target + " and the other tables you approved. Keys to other tables are counted, not named.");
      await read();
    }
    await b("Send metadata once").click();await h("Provider reply").waitFor();

    // The answer is text, and the turn stays open for one follow-up question.
    assert.equal(await p.getByLabel("Provider reply",{exact:true}).innerText(),"public.orders references public.customers through customer_id. <img src=x>");
    assert.equal(await p.locator(".ai-panel img").count(),0);
    assert(await b("Review follow-up request").isDisabled());
    await p.getByLabel("Follow-up question",{exact:true}).fill("Which type is the key?");
    assert.equal((await calls("followup")).length,0);
    await fits("Answer");
    await b("Review follow-up request").click();await h("Review follow-up request").waitFor();
    assert.deepEqual((await calls("followup")).map(c => c.prompt),["Which type is the key?"]);
    await p.getByText("The provider can ask for further reads within the budget.",{exact:false}).waitFor();
    assert.equal(await budget().then(t => t.slice(0,45)),"Turn budget · request 5 of 6 · 3 of 4 reads ·");
    await b("Send follow-up once").click();await h("Allow this metadata read?").waitFor();
    await p.getByText("Read 4 of 4 · 4 KiB result at most · 8 seconds · 0 data rows").waitFor();
    await read();
    assert.match(await budget(),/^Turn budget · request 6 of 6 · 4 of 4 reads · /);
    await b("Send metadata once").click();await p.getByText("The turn is closed.").waitFor();
    assert.deepEqual(await p.locator(".ai-part > .ai-plain").allInnerTexts(),
      ["public.orders references public.customers through customer_id. <img src=x>","The key column is customer_id, a bigint."]);
    assert.equal(await p.getByLabel("Reads in this turn",{exact:true}).locator("li").count(),4);
    assert.equal(await p.getByLabel("Follow-up question",{exact:true}).count(),0);
    assert.deepEqual([(await calls("send")).length,(await calls("allow")).length,(await calls("followup")).length],[6,4,1]);
    await p.locator(".ai-log summary").click();
    await p.getByText("Provider answered · one follow-up available").waitFor();
    await fits("Closed turn");

    // Declining a read, or keeping its result, ends the turn.
    await fresh();await begin();
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();
    await b("Decline and end turn").click();await h("Metadata read declined").waitFor();
    await p.getByText("Earlier requests of this turn were already sent.",{exact:false}).waitFor();
    await fresh();await begin();
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();await read();
    await b("Keep result local").click();await h("Metadata kept on this device").waitFor();
    assert.equal(await result.count(),0);

    // A request outside the approved scope ends the turn as denied.
    await fresh();await begin();
    await p.evaluate(() => {window.aiFixture.mode = "denied";});
    await b("Send first request once").click();await h("Tool request denied").waitFor();
    await p.evaluate(() => {window.aiFixture.mode = "normal";});

    // An answered turn can be closed without a follow-up, and a prepared follow-up can be discarded.
    for (const discard of [false,true]) {
      await fresh();await begin(["customers"]);
      await b("Send first request once").click();
      for (let i = 0; i < 3; i++) {await h("Allow this metadata read?").waitFor();await read();await b("Send metadata once").click();}
      await p.getByLabel("Follow-up question",{exact:true}).waitFor();
      if (discard) {
        await p.getByLabel("Follow-up question",{exact:true}).fill("Never sent");
        await b("Review follow-up request").click();await h("Review follow-up request").waitFor();
        await b("Discard question and close turn").click();
      } else await b("Close turn").click();
      await p.getByText("The turn is closed.").waitFor();
      assert.deepEqual(await p.locator(".ai-part > .ai-plain").allInnerTexts(),["public.orders references public.customers through customer_id. <img src=x>"]);
    }
    assert.equal((await calls("send")).length,6 + 1 + 1 + 1 + 4 + 4);

    // With every listed table approved, the decision says the list adds no other name.
    await p.evaluate(() => {window.aiFixture.tables = ["customers","orders"];});
    await fresh();await task.selectOption("explore");
    assert.match(await notice.innerText(),/can describe: 2 tables, including any you do not select here\./);
    await p.getByRole("checkbox",{name:"customers",exact:true}).check();
    await b("Review first request").click();await h("Review first request").waitFor();
    await p.getByText("The provider may ask to list every table of schema public that the metadata role can describe (at most 256 names). You approved every table in the list you chose from;",{exact:false}).waitFor();
    await b("Send first request once").click();await h("Allow this metadata read?").waitFor();
    assert.equal(await covers.innerText(),"List every table of schema public that the metadata role can describe (at most 256 names). You approved every table in the list you chose from; a table added since then would also be named.");
    await fits("Table list decision");
    await b("Decline and end turn").click();await h("Metadata read declined").waitFor();

    // Without a table list no scope can be chosen.
    await p.evaluate(() => {window.aiFixture.noTables = true;});
    await fresh();
    const listings = (await calls("tables")).length;
    await task.selectOption("explore");
    await p.getByText("This schema's tables could not be listed, so a multi-step turn is unavailable.",{exact:true}).first().waitFor();
    assert.equal((await calls("tables")).length,listings + 1);
    assert.equal(await p.locator(".ai-tables").count(),0);
    assert(await b("Review first request").isDisabled());
    await b("List tables again").waitFor();
  } finally {await p.close();}
  console.log("AI multi-step turn passed for the approved scope and its eight-table bound, a decision before every read, an exact result review, the turn budget, one follow-up question, text-only replies, five sizes, declined, kept and denied outcomes, closing an answered turn, a table list read only for this task, the stated count of unapproved tables including none, and an unavailable table list.");
}
