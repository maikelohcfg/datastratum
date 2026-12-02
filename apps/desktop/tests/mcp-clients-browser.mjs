import assert from "node:assert/strict";

// A mounted workbench drives the actual renderer commands. The fixture supplies
// the native manager's snapshots; product code never fabricates a bridge call.
function bridge() {
  const target = { connectionId:"pg", connectionRevision:3, sessionId:"pg-session", schema:"public", database:"postgres", connectionName:"Development",
    environment:"Development", environmentLaunched:false, host:"pg.invalid", port:5432, engine:"PostgreSQL 16", transaction:"Idle" };
  const columns = ["id","customer_id","placed_at","total"].map((name,i) => ({name,nativeType:i === 2 ? "timestamp with time zone" : "bigint",nullable:i === 3}));
  const view = {pending:[],clients:[],activity:[],message:"",configuration:JSON.stringify({mcpServers:{datastratum:{
    command:"/installed/DataStratum/bin/datastratum-mcp",args:["serve","--transport","stdio"]}}},null,2)};
  const f = window.mcpFixture = { view, target, calls:[], scopes:[], unavailable:false, loseReply:false, connected:true,
    add(id,label,independent=false) {view.pending.push({id,label,keyFingerprint:"b".repeat(58)+id.padEnd(6,"0"),clientKeyFingerprint:independent?"a".repeat(64):null,
      attemptsLeft:3,remainingSeconds:90});}
  };
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = {async invoke(cmd,a={}) {
    if (cmd === "workbench_context") return f.connected ? {state:"connected",target} : {state:"disconnected"};
    if (["profiles_list","shell_ready","export_list"].includes(cmd)) return [];
    if (cmd === "schema_objects") return {context:target,schema:"public",objects:["orders","archived"].map(name=>({kind:"BASE TABLE",name})),nextAfter:null};
    if (!cmd.startsWith("mcp_clients_")) throw new Error(cmd);
    const op = cmd.slice("mcp_clients_".length);
    if (op === "state") {if (f.unavailable) throw Error("Disconnected"); return structuredClone(view);}
    // Keep one-time input out of test calls and snapshot activity.
    f.calls.push({op,...Object.fromEntries(Object.entries(a).filter(([k])=>k!=="code"))});
    if (op === "confirm" || op === "decline") {
      const p = view.pending.find(p=>p.id===a.requestId);
      if (!p && op === "decline") {
        const c=view.clients.find(c=>c.id===a.requestId && c.status==="paired");
        if (!c) throw Error("Request ended");
        c.status="disconnected";c.connected=false;return structuredClone(view);
      }
      if (!p) throw Error("Request ended");
      if (op === "confirm" && a.code !== "024680") {--p.attemptsLeft; throw Error("Code mismatch");}
      view.pending = view.pending.filter(item=>item!==p);
      if (op === "confirm") view.clients.push({id:p.id,label:p.label,keyFingerprint:p.keyFingerprint,clientKeyFingerprint:p.clientKeyFingerprint,connected:true,status:"paired",grant:null});
    } else {
      const c = view.clients.find(c=>c.id===a.clientId);
      if (!c) throw Error("Unknown registration");
      if (op === "scope") {
        if(a.sessionId !== target.sessionId || a.schema !== "public") throw Error("Wrong target");
        const scope = {id:"scope-"+(f.scopes.length+1),connectionName:target.connectionName,connectionRevision:"3",
          role:"meta_reader",database:"postgres",schema:a.schema,table:a.table,columns};
        f.scopes.push(scope);return structuredClone(scope);
      }
      if (op === "grant") {
        const s=f.scopes.find(s=>s.id===a.scopeId);
        if (!s || !a.consent || ![15,60].includes(a.minutes) || !a.columns.length || a.columns.length>3 || (a.reconnect&&!c.clientKeyFingerprint)) throw Error("Bad grant");
        c.grant={...s,columns:a.columns,expiresAt:new Date(Date.now()+a.minutes*60000).toISOString(),reconnect:a.reconnect};
        c.status="active";view.activity.push("grant issued");
        if (f.loseReply) throw Error("Reply lost");
      }
      if (op === "revoke") { c.status="revoked"; c.connected=false; view.activity.push("registration revoked"); }
    }
    return structuredClone(view);
  }};
}

export async function verifyMcpClients(browser, origin, watch) {
  const p=await browser.newPage({viewport:{width:1440,height:900}});
  watch(p);
  try {
    await p.addInitScript(bridge); await p.goto(origin);
    const b=(name)=>p.getByRole("button",{name,exact:true});
    const h=name=>p.getByRole("heading",{name,exact:true});
    const cb=name=>p.getByRole("checkbox",{name,exact:true});
    const roster=p.getByRole("navigation",{name:"Client registrations"});
    const entry=b("External clients");
    await entry.focus(); await p.keyboard.press("Enter"); await h("Configure client").waitFor();
    await b("Copy configuration").click();
    assert.match(await p.locator(".mcp-card pre").innerText(),/\/installed\/DataStratum\/bin\/datastratum-mcp/);
    await p.getByText(/Configuration (copied|selected)/).waitFor();
    await p.evaluate(()=>{window.mcpFixture.add("agentA","External <img>",true);window.mcpFixture.add("agentB","Client B");});
    await roster.getByRole("button",{name:/Client B/}).click();
    const remember=cb("Allow reconnect with the verified client key until grant expiry");
    assert(await remember.isDisabled());
    await p.getByLabel("One-time code").fill("024680");
    await roster.getByRole("button",{name:/External <img>/}).click();
    assert.equal(await p.getByLabel("One-time code").inputValue(),"");
    assert.equal(await p.locator(".mcp-scroll img").count(),0);
    await p.getByLabel("One-time code").fill("000000"); await b("Confirm pairing").click();
    await p.getByText(/2 attempts remaining/).waitFor();
    await remember.check(); await p.getByLabel("One-time code").fill("024680");await p.keyboard.press("Enter"); await h("Paired").waitFor();
    await b("Review metadata grant").click(); await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"});
    const allow=cb("Allow this client to receive the selected metadata.");
    await cb("id").check(); await allow.check(); await cb("customer_id").check(); assert(!(await allow.isChecked()));
    await cb("placed_at").check(); assert(await cb("total").isDisabled());
    await cb("customer_id").uncheck(); await allow.check();
    await p.getByLabel("Grant expires after").selectOption("60"); assert(!(await allow.isChecked()));
    assert(await remember.isChecked()); await allow.check(); await remember.uncheck(); assert(!(await allow.isChecked()));
    await remember.check(); await allow.check(); await p.getByLabel("PostgreSQL table").selectOption({label:"public.archived"});
    await cb("id").waitFor(); assert(!(await allow.isChecked()));assert(!(await cb("id").isChecked()));
    await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"}); await cb("id").check(); await cb("placed_at").check(); await allow.check();
    await p.getByLabel("Grant expires after").selectOption("60"); await allow.check();
    for(const [width,height] of [[1440,900],[1240,780],[1024,720],[820,680],[760,500],[390,740],[360,640]]) {
      await p.setViewportSize({width,height});
      const fits=await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && e.clientWidth>0 && document.documentElement.scrollWidth<=window.innerWidth+1);
      assert(fits,"External grants overflow at "+width);
    }
    assert.equal(await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="grant").length),0);
    await p.evaluate(()=>{window.mcpFixture.loseReply=true;});
    await b("Grant metadata access").click(); await h("Active metadata grant").waitFor();
    const grants=await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="grant"));
    assert.deepEqual(grants,[{op:"grant",clientId:"agentA",scopeId:"scope-3",columns:["id","placed_at"],minutes:60,reconnect:true,consent:true}]);
    await p.getByRole("cell",{name:"id, placed_at",exact:true}).waitFor();
    await b("Revoke client access…").click(); assert.equal(await p.evaluate(()=>document.activeElement?.textContent),"Cancel");
    await p.keyboard.press("Escape"); assert.equal(await p.getByRole("dialog").count(),0);assert(await b("Revoke client access…").evaluate(e=>e===document.activeElement));
    await b("Revoke client access…").click();await b("Revoke access").click();await h("Client access revoked").waitFor();
    await p.getByText("Local activity · 2 events").click();await p.getByText("registration revoked",{exact:true}).waitFor();
    assert(!(await p.locator(".mcp-audit").innerText()).includes("024680"));
    await roster.getByRole("button",{name:/Client B/}).click();
    await p.evaluate(()=>{window.mcpFixture.view.pending=[];}); await h("Pairing request ended").waitFor();
    for(const [status,title] of [["expired","Grant expired"],["stale","Connection or object changed"],["disconnected","Bridge disconnected"]]) {
      await p.evaluate(s=>{window.mcpFixture.view.clients[0].status=s;},status);
      await roster.getByRole("button",{name:/External <img>/}).click(); await h(title).waitFor();
    }
    await p.evaluate(()=>{window.mcpFixture.unavailable=true;});await h("Client status unavailable").waitFor();
    await p.evaluate(()=>{window.mcpFixture.unavailable=false;});await b("Refresh clients").click();await h("Bridge disconnected").waitFor();
    await p.setViewportSize({width:1440,height:900});
    await p.evaluate(()=>window.mcpFixture.add("agentC","Standard"));
    await roster.getByRole("button",{name:/Standard/}).click();await p.getByLabel("One-time code").fill("024680");
    await b("Confirm pairing").click();await b("Review metadata grant").click();await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"});
    await cb("id").check();assert.equal(await remember.count(),0);await b("Decline").click();await h("Bridge disconnected").waitFor();
    assert.equal(await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="grant").length),1);
    await b("Close external clients").click();
    await p.evaluate(()=>{window.mcpFixture.connected=false;window.dispatchEvent(new Event("focus"));});
    await entry.click(); await h("Configure client").waitFor();
    assert.equal(await p.getByRole("button",{name:"Request metadata"}).count(),0);
    console.log("External clients: configuration, concurrent pairing, scoped disclosure, expiry, lost receipt, revoke, keyboard and 7 viewport sizes.");
  } finally {await p.close();}
}
