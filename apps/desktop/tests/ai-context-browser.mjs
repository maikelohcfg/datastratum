import assert from "node:assert/strict";

// Compiled WebView with an instrumented native bridge. Count sends separately
// from local catalog reads and give each reviewed request its own consent.
export function aiContextBridge() {
  window.isTauri = true;
  const target = { connectionId:"pg", connectionRevision:3, sessionId:"pg-session", schema:"public", database:"postgres", connectionName:"Development",
    environment:"Development", environmentLaunched:false, host:"pg.invalid", port:5432, engine:"PostgreSQL 16", transaction:"Idle" };
  const columns = ["id","customer_id","placed_at","total"].map((name,i) => ({name, nativeType:["bigint","bigint","timestamp with time zone","numeric"][i], nullable:false}));
  const recipients = [
    {id:"local", label:"Local Ollama", endpoint:"http://127.0.0.1:11434/api/chat", model:"fixture-tools", local:true, kind:"ollama", experimental:false},
    {id:"remote", label:"Team endpoint", endpoint:"https://team.invalid/api/chat", model:"team-tools", local:false, kind:"ollama", experimental:false},
    // A loopback OpenAI-compatible endpoint may forward requests, so the host does not count it as local.
    {id:"gateway", label:"Fixture gateway", endpoint:"http://127.0.0.1:4000/v1/chat/completions", model:"gateway-tools", local:false, kind:"openAiCompatible", experimental:false}
  ];
  const f = window.aiFixture = { calls:[], mode:"normal", offline:false, contexts:0, request:0, released:[], source:target, recipients };
  const turns = new Map(), contexts = new Map(), proposals = new Map(), editors = new Map();
  f.proposals = proposals;
  f.draft = 'SELECT "id", "placed_at"\nFROM public.orders\nWHERE "customer_id" = $1\nORDER BY "placed_at" DESC\nLIMIT 20;';
  const body = (id, value) => { const raw = JSON.stringify(value); return {id, body:raw, bytes:new TextEncoder().encode(raw).length}; };
  window.__TAURI_INTERNALS__ = {transformCallback: () => 0, async invoke(cmd, a = {}) {
    if (cmd === "workbench_context") return f.offline ? {state:"unavailable"} : {state:"connected", target};
    if (["profiles_list","shell_ready","export_list","table_close","table_release"].includes(cmd)) return [];
    if (cmd === "schema_objects") return {context:target,schema:"public",objects:[{name:"orders",kind:"BASE TABLE"},{name:"restricted",kind:"BASE TABLE"}],nextAfter:null};
    if (cmd === "table_open") {
      if (a.name === "restricted") throw "SQLSTATE 42501";
      return {connectionId:"pg",connectionRevision:3,tabId:"table",kind:"table",role:"reader",schema:"public",name:a.name,columns:columns.map((c,i) =>
        ({...c,number:i+1,comparable:true,hasDefault:false,generated:false,identity:false,insertable:false,updatable:false})),
        keyColumns:[1],foreignKeys:[],canInsert:false,canUpdate:false,canDelete:false,readOnlyReason:null};
    }
    if (cmd === "table_draft") return {version:1,changes:[]};
    if (cmd === "table_page") return {rows:[],hasMore:false,nextCursor:null};
    if (cmd.startsWith("index_proposal_") && a.sessionId === target.sessionId) {
      const action = cmd.slice("index_proposal_".length);
      f.calls.push(["index_" + action,a]);
      if (action === "list") return structuredClone([...proposals.values()].reverse().filter(r => r.schema === a.schema && r.table === a.table));
      const p = proposals.get(a.proposalId);
      if (!p) throw "Invalid proposal";
      if (action === "approve" || action === "decline") {
        if (p.phase !== "review" || !p.remainingSeconds || a.digest !== p.digest || p.environment !== "Staging") throw "Proposal changed";
        p.phase = action === "approve" ? (f.mode === "lost-commit" ? "unknown" : "running") : "declined";
        p.events.push(action + " received");
        p.remainingSeconds = 0;
        if (f.mode === "lost-commit") throw "Approval response lost";
      } else if (action === "verify") {
        p.phase = f.verifyPhase || (p.phase === "ack" ? "verified" : "observed");
      } else if (action === "status" && p.phase === "running") p.phase = "ack";
      p.message = "Native proposal is " + p.phase + ".";
      return structuredClone(p);
    }
    // A minimal SQL editor host, enough to open an assistant draft as unsent text.
    if (cmd.startsWith("editor_") && a.sessionId === target.sessionId) {
      f.calls.push([cmd,a]);
      if (cmd === "editor_open") {
        if (f.mode === "no-editor") throw "Editor unavailable";
        const snapshot = {editorId:"editor-" + (editors.size + 1),connectionId:"pg",connectionRevision:3,transaction:"idle",batch:null};
        editors.set(snapshot.editorId,snapshot);
        return structuredClone(snapshot);
      }
      if (cmd === "editor_attached") return editors.has(a.editorId);
      if (cmd === "editor_close") { editors.delete(a.editorId); return; }
      if (cmd === "editor_peek" && editors.has(a.editorId)) return structuredClone(editors.get(a.editorId));
      if (cmd === "editor_estimate_status") return null;
      if (["editor_preview","editor_describe_parameters"].includes(cmd)) return [];
    }
    if (!cmd.startsWith("ai_context_") || a.sessionId !== target.sessionId) throw Error("Unexpected command " + cmd);
    const action = cmd.slice("ai_context_".length);
    f.calls.push([action,a]);
    if (action === "open") {
      const id = "context-" + ++f.contexts;
      contexts.set(id,a);
      return {id,role:"ds_ai_meta",columns,recipients};
    }
    if (action === "release") { f.released.push(a.contextId); contexts.delete(a.contextId); return; }
    if (action === "review") {
      const context = contexts.get(a.contextId);
      if (!context || (a.localOnly && a.recipientId !== "local") || a.columns.length > 3) throw "Invalid fixture review";
      const id = "turn-" + ++f.request;
      if ((a.task === "index") !== !!a.indexQuery) throw "Invalid fixture task";
      const t = {id,contextId:a.contextId,recipient:recipients.find(r => r.id===a.recipientId),columns:a.columns,message:"",events:[],metadata:[],
        task:a.task,sqlDraft:null,indexQuery:a.indexQuery,proposalId:null,plan:[],phase:"firstReview",disclosure:body(id+"-1",{prompt:a.prompt,schema:context.schema,table:context.table,columns:a.columns,...(a.indexQuery && {query:a.indexQuery})})};
      turns.set(id,t);
      return structuredClone(t);
    }
    const t = turns.get(a.turnId);
    if (!t || !contexts.has(t.contextId)) throw "Turn expired";
    if (action === "status") { if (f.mode === "lost-all") throw "Status unavailable"; return structuredClone(t); }
    if (action === "stop") {
      t.phase = ({metadataReview:"kept",toolRequested:"declined",firstReview:"stopped",firstSending:"uncertain",metadataSending:"uncertain"})[t.phase] ?? t.phase;
      t.disclosure = null; t.columns = []; t.metadata = []; t.sqlDraft = null; t.message = "Turn closed.";
    } else if (action === "allow") {
      if(t.phase !== "toolRequested") throw "Invalid tool grant";
      t.metadata = columns.filter(c => t.columns.includes(c.name));
      if (t.indexQuery) t.plan = [{depth:0,node:"Limit",rows:"5",cost:"29.48"},{depth:1,node:"Sort",rows:"100",cost:"29.72"}];
      t.disclosure = body(t.id+"-2",{messages:[{prompt:"original"},{tool:t.indexQuery ? "estimate_index_query" : "describe_object",
        columns:t.metadata,...(t.indexQuery && {plan:t.plan,query:t.indexQuery})}]});
      t.phase = f.mode === "stale" ? "stale" : "metadataReview";
      t.events.push("Metadata read completed");
    } else if (action === "send") {
      if (a.consentId !== t.disclosure?.id || !["firstReview","metadataReview"].includes(t.phase)) throw "Invalid disclosure";
      const first = t.phase === "firstReview"; t.phase = first ? "firstSending" : "metadataSending"; t.disclosure = null;
      // Mode "rate-limited": the provider refuses the request with a status and a wait.
      if (f.mode === "rate-limited") {
        t.phase = "unavailable"; t.columns = []; t.message = "The provider is limiting requests. Try again later.";
        t.failure = {code:"rate_limited",status:429,retryAfterSeconds:7};
        t.events.push("unavailable");
        return structuredClone(t);
      }
      // Mode "stream": reply text arrives while the request is in flight. One fragment is out of
      // order and one belongs to another turn; neither may reach the panel.
      if (f.mode === "stream") {
        const emit = (turnId,offset,text) => a.reply.onmessage({turnId,request:first ? 1 : 2,offset,text});
        emit(t.id,0,"The selected ");emit(t.id,13,"columns are ");emit(t.id,99,"out of order");emit("another-turn",0,"another turn");
      }
      if (f.mode === "pause" || f.mode === "stream") {
        const prior = t.phase;
        await new Promise(r => {f.resume = r;});
        if (t.phase !== prior) return structuredClone(t);
      }
      // Mode "direct": the provider answers a draft turn without asking for the metadata read.
      t.phase = f.mode === "denied" ? "denied" : first && !(f.mode === "direct" && t.task === "draft") ? "toolRequested" : "completed";
      if (!first && t.phase === "completed" && t.indexQuery) {
        const id = t.id + "-proposal";
        t.proposalId = id;
        proposals.set(id,{id,turnId:t.id,digest:"sha256-" + t.id,connectionName:"Staging",connectionRevision:"3",
          environment:"Staging",database:"postgres",schema:"public",table:"orders",writer:"ds_index_writer",planner:"ds_plan_reader",
          indexName:"orders_customer_id_placed_at_idx",sql:'CREATE INDEX "orders_customer_id_placed_at_idx"\nON "public"."orders" USING btree ("customer_id", "placed_at" DESC);',
          query:'SELECT "id" FROM "public"."orders" WHERE "customer_id" = $1 ORDER BY "placed_at" DESC LIMIT 5',
          parameterType:"bigint",parameterValue:t.indexQuery.value,plan:t.plan,events:["Proposed"],phase:"review",remainingSeconds:300,message:"Review the staging target."});
      }
      t.message = "A literal <img src=x> provider reply.";
      if (f.mode === "stream") {
        t.usage = {requests:first ? 1 : 2,inputTokens:412,outputTokens:1087};
        t.rateLimit = {requestsRemaining:59,tokensRemaining:149000,reset:"6m0s",retryAfterSeconds:null,usedPercent:null};
      }
      if (t.task === "draft" && t.phase === "completed") {
        const statement = f.mode === "write" ? "DELETE FROM public.orders;" : f.draft;
        t.message = "```sql\n" + statement + "\n```\n" + t.message;
        t.sqlDraft = f.mode === "write" ? null : statement;
      }
      // Draft turns report the native event codes, which the drafted-query panel reads.
      t.events.push(t.task !== "draft" ? "Reviewed content dispatched" : first ? "first_dispatched" : "metadata_dispatched");
      if (f.mode.startsWith("lost")) throw "Reply lost";
    }
    return structuredClone(t);
  }};
}

export async function verifyAiContext(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p); await p.addInitScript(aiContextBridge);
  const b = n => p.getByRole("button",{name:n,exact:true});
  const h = n => p.getByRole("heading",{name:n,exact:true});
  const toggle = n => p.getByRole("checkbox",{name:n,exact:true});
  const mode = v => p.evaluate(v => window.aiFixture.mode=v,v);
  const count = a => p.evaluate(a => window.aiFixture.calls.filter(c=>c[0]===a).length,a);
  const review = () => b("Review first request").click();
  const first = () => b("Send first request once").click();
  const grant = () => b("Allow one metadata read").click();
  const setup = async () => {await b("New turn…").click(); await h("Prepare an assistant turn").waitFor();};
  try {
    await p.goto(origin);await b("orders").click();await b("Configure one turn").click();await h("Prepare an assistant turn").waitFor();
    assert(await toggle("Local endpoints only").isChecked());assert(await p.getByRole("option",{name:/Team endpoint/}).isDisabled());
    assert(await p.getByRole("option",{name:/Fixture gateway/}).isDisabled());
    await toggle("Local endpoints only").uncheck({force:true}).catch(() => {});
    const modal = p.getByRole("dialog"); await modal.waitFor();
    assert(await b("Keep local only").evaluate(n=>n===document.activeElement));await p.keyboard.press("Escape");assert(await toggle("Local endpoints only").isChecked());
    await toggle("Local endpoints only").click();await b("Enable remote selection").click();
    await p.getByLabel("Provider and model").selectOption("gateway");
    assert.match(await p.getByRole("option",{name:/Fixture gateway/}).innerText(), /· local endpoint, may forward$/);
    const gatewayBadge = p.locator(".ai-facts").getByText("Local endpoint",{exact:true});
    await gatewayBadge.waitFor(); assert.equal(await gatewayBadge.getAttribute("title"), "Local endpoint. DataStratum cannot see where it forwards requests.");
    await p.getByLabel("Provider and model").selectOption("remote");await toggle("customer_id").uncheck();await toggle("total").check();
    await p.getByLabel("Prompt",{exact:true}).fill("Explain café and <tag>.");await review();await h("Review first request").waitFor();
    assert.equal(await count("send"),0);await p.getByText(/Inspect complete disclosure/).click();
    const raw = await p.locator(".ai-payload pre").innerText();
    assert.equal(JSON.parse(raw).prompt,"Explain café and <tag>.");
    assert.match(await p.locator(".ai-payload summary").innerText(),new RegExp(String(Buffer.byteLength(raw))));
    await b("Edit context").click();await h("Prepare an assistant turn").waitFor();assert.equal(await p.getByLabel("Provider and model").inputValue(),"remote");
    await review();await first();await h("Allow this metadata read?").waitFor();assert.equal(await count("allow"),0);
    await grant();await h("Review metadata disclosure").waitFor();assert.equal(await count("send"),1);
    await p.getByText(/Inspect complete disclosure/).click();
    for (const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      const fit = await p.locator(".ai-scroll").evaluate(s => s.scrollWidth <= s.clientWidth+1 && s.querySelector("pre").scrollWidth <= s.querySelector("pre").clientWidth+1);
      assert(fit, "AI disclosure overflow at " + width);
    }
    await b("Keep result local").click();await h("Metadata kept on this device").waitFor();assert.equal(await count("send"),1);
    await setup();assert(await toggle("Local endpoints only").isChecked());
    await review();await mode("lost");await first();await h("Allow this metadata read?").waitFor();assert.equal(await count("send"),2);assert.equal(await count("status"),1);
    await mode("lost-all");await grant();await b("Send metadata once").click();await h("Turn status unconfirmed").waitFor();
    assert.equal(await b("Send metadata once").count(),0);await mode("normal");await b("Check turn status").click();await h("Provider reply").waitFor();
    assert.equal(await p.locator(".ai-panel img").count(),0);assert.equal(await count("send"),3);
    await setup();await review();await mode("pause");await first();await h("Waiting for the provider").waitFor();
    await b("Stop waiting").click();await h("Delivery unconfirmed").waitFor();await p.evaluate(() => window.aiFixture.resume());
    await h("Delivery unconfirmed").waitFor();
    await setup();await review();await mode("denied");await first();await h("Tool request denied").waitFor();assert.equal(await b("Allow one metadata read").count(),0);
    await p.setViewportSize({width:1440,height:900});await b("Close AI context for orders").click();await b("restricted").click();
    await p.getByText(/42501/).waitFor();await b("Configure one turn").click();await h("Prepare an assistant turn").waitFor();
    await review();await p.evaluate(() => {window.aiFixture.offline=true;window.dispatchEvent(new Event("focus"));});
    await p.getByText("The connection changed. This turn’s context has expired.").waitFor();assert.equal(await b("Send first request once").count(),0);
  } finally {await p.close();}
  console.log("AI disclosure renderer passed for local and remote choices, exact UTF-8, separate grants, seven sizes, cancellation, lost replies and context expiry.");
}
