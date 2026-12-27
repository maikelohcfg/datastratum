import assert from "node:assert/strict";

// A mounted workbench drives the actual renderer commands. The fixture supplies
// the native manager's snapshots; product code never fabricates a bridge call.
function bridge() {
  const target = { connectionId:"pg", connectionRevision:3, sessionId:"pg-session", schema:"public", database:"postgres", connectionName:"Development",
    environment:"Development", environmentLaunched:false, host:"pg.invalid", port:5432, engine:"PostgreSQL 16", transaction:"Idle" };
  const columns = ["id","customer_id","placed_at","total"].map((name,i) => ({name,nativeType:i === 2 ? "timestamp with time zone" : "bigint",nullable:i === 3}));
  const view = {pending:[],clients:[],activity:[],message:"",configuration:JSON.stringify({mcpServers:{datastratum:{
    command:"/installed/DataStratum/bin/datastratum-mcp",args:["serve","--transport","stdio"]}}},null,2)};
  const f = window.mcpFixture = { view, target, calls:[], order:[], heldReads:[], scopes:[], unavailable:false, loseReply:false, connected:true, contextRequests:4, verificationAmbiguous:false, setupCalls:[], canApply:true, invalidPreview:false,
    add(id,label,independent=false) {view.pending.push({id,label,keyFingerprint:"b".repeat(58)+id.padEnd(6,"0"),clientKeyFingerprint:independent?"a".repeat(64):null,
      attemptsLeft:0,remainingSeconds:300,phase:"waiting",codeRemainingSeconds:null,group:label,sequence:view.pending.length,dismissed:false});}
  };
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = {async invoke(cmd,a={}) {
    if (cmd === "workbench_context") return f.connected ? {state:"connected",target} : {state:"disconnected"};
    if (["profiles_list","shell_ready","export_list"].includes(cmd)) return [];
    if (cmd === "schema_objects") return {context:target,schema:"public",objects:["orders","archived"].map(name=>({kind:"BASE TABLE",name})),nextAfter:null};
    if (cmd === "mcp_inbox") {
      f.lastContextSent=f.contextRequests;
      return { paired:view.clients.filter(c=>c.connected).length,pending:view.pending.length,pairing:structuredClone(view.pending),pairingEnded:structuredClone(f.ended ?? []),
        clients:view.clients.map(c=>({clientId:c.id,paused:c.id==="agentA" && !!f.paused,queryCount:c.id==="agentA"?3:0,
          access:c.id==="agentA" && c.connected ? f.access ?? [] : [],contextRequests:c.id==="agentA"?f.contextRequests:0,
          verificationKey:f.verificationAmbiguous?null:c.keyFingerprint,catalog:null,sql:c.id==="agentA" && c.connected ? f.sql ?? [] : [],pendingSql:0,requests:[]})) };
    }
    if (cmd === "mcp_client_pause") {
      if (a.clientId !== "agentA" || typeof a.paused !== "boolean") throw Error("Wrong pause authority");
      f.calls.push({op:"pause",...a});
      f.paused=a.paused;
      return;
    }
    if (cmd === "mcp_preferences_list") return [];
    if (cmd === "mcp_assistants_state") return { endpoint: { status: "off", port: null, url: null, message: null, warning: null }, logins: [], trusts: [], ended: [], storeError: null };
    if (cmd === "mcp_setup_preview") {
      f.setupCalls.push({cmd,...a});
      const id = "review-"+f.setupCalls.length;
      f.setupReview = {
        id,assistant:f.invalidPreview?"other":a.assistant,remove:a.remove,
        path:f.canApply?f.previewPath ?? "/isolated/assistant/config":"/fixture/private-setup-path/config.json",
        configuration:f.canApply?"datastratum = fixture":"unrelated_fixture_token = sample_secret",
        canApply:f.canApply,
        notice:f.canApply?"Only the DataStratum entry will change.":"A different entry already uses the name datastratum. Review it in your assistant’s settings.",
      };
      return f.setupReview;
    }
    if (cmd === "mcp_setup_apply") {
      f.setupCalls.push({cmd,...a});
      if (a.reviewId!==f.setupReview?.id || a.consent!==true || !f.setupReview?.canApply || f.setupReview?.assistant==="other") throw Error("Wrong setup authority");
      const remove=f.setupReview.remove;
      f.setupReview=null;
      if (f.setupApplyError) throw f.setupApplyError;
      if (f.setupApplyResult) return f.setupApplyResult;
      return remove?"The local DataStratum entry was removed. Existing client access can be revoked separately."
        :"The local DataStratum entry was installed. Restart your assistant to load it.";
    }
    if (!cmd.startsWith("mcp_clients_")) throw new Error(cmd);
    const op = cmd.slice("mcp_clients_".length);
    if (op === "state" || op === "revoke") f.order.push(op);
    if (op === "state") {
      if (f.unavailable) throw Error("Disconnected");
      // failOwn fails only the revoke's own read; the next read, the panel's own, is held.
      const own = f.afterRevoke; f.afterRevoke = false;
      if (own && f.failOwn) { f.failOwn = false; f.holdNext = true; throw Error("Disconnected"); }
      if (f.holdNext) {
        f.holdNext = false;
        const snapshot = structuredClone(view);
        await new Promise(resolve => f.heldReads.push(resolve));
        return snapshot;
      }
      return structuredClone(view);
    }
    // Keep one-time input out of test calls and snapshot activity.
    f.calls.push({op,...Object.fromEntries(Object.entries(a).filter(([k])=>k!=="code"))});
    if (op === "review" || op === "reject" || op === "dismiss") {
      const p = view.pending.find(p=>p.id===a.requestId);
      if (!p) throw Error("Request ended");
      if (op === "review") Object.assign(p,{phase:"codeShown",attemptsLeft:3,codeRemainingSeconds:90});
      if (op === "dismiss") p.dismissed=true;
      if (op === "reject") view.pending=view.pending.filter(item=>item!==p);
      return structuredClone(view);
    }
    if (op === "confirm" || op === "decline") {
      const p = view.pending.find(p=>p.id===a.requestId);
      if (!p && op === "decline") {
        const c=view.clients.find(c=>c.id===a.requestId && c.status==="paired");
        if (!c) throw Error("Request ended");
        c.status="disconnected";c.connected=false;return structuredClone(view);
      }
      if (!p) throw Error("Request ended");
      if (op === "confirm" && a.code !== "024680") {--p.attemptsLeft; throw "The code did not match. "+p.attemptsLeft+" attempts remain.";}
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
      // The revoke answers nothing; the page reads the state after it.
      if (op === "revoke") {
        c.status="revoked"; c.connected=false; view.activity.push("registration revoked"); f.afterRevoke=true;
        // The panel polls once per second. Only disconnect after the simulated
        // revoke completes so a poll cannot remove the confirmation mid-click.
        if (f.disconnectAfterRevoke) { f.disconnectAfterRevoke=false; f.unavailable=true; }
        return null;
      }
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
    const roster=p.getByRole("region", { name: "Assistants", exact: true });
    const entry=b("AI integrations");
    const all=()=>b("← All assistants").click();
    const home=async()=>{if(await b("← All assistants").count())await all();};
    const dialog=p.getByRole("dialog",{name:/^Review request from/});
    const code=dialog.getByLabel("Six-digit code");
    const inbox=p.getByRole("region",{name:"Approvals inbox"});
    const chooseSetup=async()=>{await b("Connect assistant").click();await h("Choose assistant").waitFor();};
    const setupCalls=()=>p.evaluate(()=>window.mcpFixture.setupCalls);
    await entry.focus(); await p.keyboard.press("Enter"); await h("AI integrations").waitFor();
    const assistantStatus = p.locator('footer[aria-label="Assistant status"]');
    await assistantStatus.getByText("0 paired assistants", {exact:true}).waitFor();
    await assistantStatus.getByText("No requests pending", {exact:true}).waitFor();
    await chooseSetup();
    assert.equal(await b("Codex").getAttribute("aria-pressed"),"true");
    await b("Copy command").click();
    await p.getByRole("status").filter({hasText:/Copied\.|Use your system copy shortcut/}).waitFor();
    await p.getByText("Advanced · Local STDIO configuration",{exact:true}).click();
    assert.match(await p.locator(".ai-copy pre").filter({hasText:/mcpServers/}).innerText(),/\/installed\/DataStratum\/bin\/datastratum-mcp/);
    assert.deepEqual(await setupCalls(),[]);
    const install=p.getByRole("region",{name:"Local installation",exact:true});
    const action=name=>install.getByRole("button",{name,exact:true});
    await p.evaluate(()=>{window.mcpFixture.canApply=false;});
    await action("Preview install").click();
    await install.getByRole("status").getByText("A different entry already uses the name datastratum. Review it in your assistant’s settings.").waitFor();
    await action("Go to manual setup").waitFor();
    assert.equal(await action("Install configuration").count(),0);
    assert.equal(await install.locator("pre").count(),0);
    assert.equal(await p.getByText(/private-setup-path|unrelated_fixture_token|sample_secret/).count(),0);
    assert.equal((await setupCalls()).length,1);
    await p.evaluate(()=>{window.mcpFixture.invalidPreview=true;});
    await action("Preview install").click();
    await install.getByRole("status").getByText("DataStratum could not preview the assistant’s settings.").waitFor();
    assert.equal(await action("Install configuration").count(),0);
    await p.evaluate(()=>{window.mcpFixture.canApply=true;window.mcpFixture.invalidPreview=false;});
    await action("Preview install").click();
    await action("Install configuration").waitFor();
    await b("Cursor").click();
    assert.equal(await action("Install configuration").count(),0,"switching assistants invalidates the visible install preview");
    // The preview says that applying reformats the file beyond the entry.
    await p.evaluate(()=>{window.mcpFixture.previewPath="/isolated/assistant/mcp.json";});
    await action("Preview install").click();
    await install.getByText("Applying rewrites this file: its top level and server list are re-indented and use LF line endings. Other entries keep their content.").waitFor();
    await p.evaluate(()=>{window.mcpFixture.previewPath="/isolated/assistant/config.toml";});
    await action("Preview removal").click();
    await install.getByText("A comment written directly above the datastratum section may be removed with it.").waitFor();
    await install.getByText("It is saved with permissions for your user only; other permissions, access lists and extended attributes on it are not kept.").waitFor();
    await action("Cancel").click();
    await p.evaluate(()=>{delete window.mcpFixture.previewPath;});
    await action("Preview install").click();
    await action("Install configuration").click();
    await install.getByRole("status").getByText("The local DataStratum entry was installed. Restart your assistant to load it.").waitFor();
    await action("Preview removal").click();
    await action("Cancel").click();
    assert.equal((await setupCalls()).filter(c=>c.cmd==="mcp_setup_apply").length,1);
    await action("Preview removal").click();
    await action("Remove configuration").click();
    await install.getByRole("status").getByText("The local DataStratum entry was removed. Existing client access can be revoked separately.").waitFor();
    assert.deepEqual((await setupCalls()).filter(c=>c.cmd==="mcp_setup_apply"),[
      {cmd:"mcp_setup_apply",reviewId:"review-6",consent:true},
      {cmd:"mcp_setup_apply",reviewId:"review-9",consent:true},
    ]);
    const recoveryNotice=entry=>`A concurrent configuration change could not be reconciled. Compare the configuration and the recovery entry ${entry} in the same directory before retrying. Keep the recovery entry until the intended settings are restored.`;
    const safeRecovery=recoveryNotice(".datastratum-aabbccdd-1234-4000-8000-aabbccddeeff.tmp");
    await p.evaluate(message=>{window.mcpFixture.setupApplyError=message;},safeRecovery);
    await action("Preview install").click();
    await install.getByText("Save your edits and close other editors for this file before applying.").waitFor();
    await action("Install configuration").click();
    await install.getByRole("status").getByText(safeRecovery,{exact:true}).waitFor();
    await install.getByRole("status").getByText("/isolated/assistant/config",{exact:true}).waitFor();
    const leaked="/fixture/private-setup-path/config.json";
    await p.evaluate(message=>{window.mcpFixture.setupApplyError=message;},recoveryNotice(leaked));
    await action("Preview install").click();
    await action("Install configuration").click();
    const applyFallback="The change was not confirmed. Check the assistant’s settings before trying again.";
    await install.getByRole("status").getByText(applyFallback,{exact:true}).waitFor();
    assert.equal(await install.getByText(leaked,{exact:false}).count(),0);
    await p.evaluate(message=>{
      window.mcpFixture.setupApplyError=null;
      window.mcpFixture.setupApplyResult=message;
    },leaked);
    await action("Preview install").click();
    await action("Install configuration").click();
    await install.getByRole("status").getByText(applyFallback,{exact:true}).waitFor();
    assert.equal(await install.getByText(leaked,{exact:false}).count(),0);
    await b("Claude Code").click(); await b("Copy command").waitFor(); assert.equal(await install.count(),0);
    await b("Claude Desktop").click(); await b("Copy configuration").waitFor(); await install.waitFor();
    await b("VS Code").click();
    await p.getByLabel("Configuration format").selectOption("local");
    await b("Copy configuration").waitFor();
    await b("Other MCP client").click(); await b("Copy configuration").waitFor();
    await p.evaluate(()=>{window.mcpFixture.add("agentA","External <img>",true);window.mcpFixture.add("agentB","Client B");});
    // Pairing happens in the review; the reconnect choice belongs to the later grant.
    const requests=p.getByRole("list",{name:"Pairing requests"});
    await requests.getByRole("button",{name:/Client B/}).click();
    const remember=cb("Allow reconnect with the verified client key until grant expiry");
    assert.equal(await remember.count(),0);
    await code.fill("024680");
    await dialog.getByRole("button",{name:"Close",exact:true}).click(); await dialog.waitFor({state:"hidden"});
    await requests.getByRole("button",{name:/External <img>/}).click();
    assert.equal(await code.inputValue(),"");
    assert.equal(await p.locator(".mcp-scroll img, dialog img").count(),0);
    await code.fill("000000"); await dialog.getByRole("button",{name:"Confirm pairing"}).click();
    await dialog.getByText(/2 attempts remain/).waitFor();
    await code.fill("024680");await p.keyboard.press("Enter"); await dialog.waitFor({state:"hidden"});
    await p.getByRole("region",{name:"Assistant requests"}).getByText("External <img> is paired. It has no database access until you grant it in AI integrations.").waitFor();
    assert.deepEqual(await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="review").map(c=>c.requestId)),["agentB","agentA"]);
    await all(); await roster.getByRole("button",{name:/External <img>/}).click(); await h("Paired").waitFor();
    await assistantStatus.getByText("1 paired assistant", {exact:true}).waitFor();
    await assistantStatus.getByText("1 awaiting review", {exact:true}).waitFor();
    await b("Review metadata grant").click(); await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"}); await remember.check();
    const allow=cb("Allow this client to receive the selected metadata.");
    await cb("id").check(); await allow.check(); await cb("customer_id").check(); assert(!(await allow.isChecked()));
    await cb("placed_at").check(); assert(await cb("total").isDisabled());
    await cb("customer_id").uncheck(); await allow.check();
    await p.getByLabel("Grant expires after").selectOption("60"); assert(!(await allow.isChecked()));
    assert(await remember.isChecked()); await allow.check(); await remember.uncheck(); assert(!(await allow.isChecked()));
    await remember.check(); await allow.check(); await p.getByLabel("PostgreSQL table").selectOption({label:"public.archived"});
    await cb("id").waitFor(); assert(!(await allow.isChecked()));assert(!(await cb("id").isChecked()));
    await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"}); await remember.check(); await cb("id").check(); await cb("placed_at").check(); await allow.check();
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
    await b("Pause assistant access").click();
    await b("Resume assistant access").waitFor();
    assert(await b("Choose database access").isDisabled());
    await p.getByText(/Access stays paused until you resume it.*3 SQL requests by this assistant/).waitFor();
    await b("Resume assistant access").click();
    await b("Pause assistant access").waitFor();
    assert(await b("Choose database access").isEnabled());
    if(process.env.DS_MCP_SET_EVIDENCE_DIR) {
      await p.screenshot({path:process.env.DS_MCP_SET_EVIDENCE_DIR+"/assistant-manage.png"});
    }
    assert.deepEqual(await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="pause")), [
      {op:"pause",clientId:"agentA",paused:true}, {op:"pause",clientId:"agentA",paused:false},
    ]);
    await b("Verify it works").click();
    await p.getByText(/Waiting for a new get_session_context request/).waitFor();
    await b("Copy test prompt").click();
    await p.getByRole("status").filter({hasText:/Copied\.|Use your system copy shortcut/}).waitFor();
    assert.equal(await p.getByText(/Verified\. This session requested/).count(),0);
    await p.evaluate(()=>{window.mcpFixture.contextRequests++;window.dispatchEvent(new Event("focus"));});
    await p.getByText(/Verified\. This session requested/).waitFor();
    await b("Done").click();
    await p.evaluate(()=>{window.mcpFixture.verificationAmbiguous=true;window.mcpFixture.contextRequests++;window.dispatchEvent(new Event("focus"));});
    await b("Verify it works").click();
    const ambiguous=p.getByRole("status").getByText("Keep one session for this assistant open to verify it.",{exact:true});
    await ambiguous.waitFor();
    assert.equal(await b("Copy test prompt").count(),0);
    await p.evaluate(()=>{window.mcpFixture.contextRequests++;window.dispatchEvent(new Event("focus"));});
    await p.waitForFunction(()=>window.mcpFixture.lastContextSent===window.mcpFixture.contextRequests);
    assert(await ambiguous.isVisible());
    assert.equal(await p.getByText(/Verified\. This session requested/).count(),0);
    await p.evaluate(()=>{window.mcpFixture.verificationAmbiguous=false;window.dispatchEvent(new Event("focus"));});
    await p.getByText(/Waiting for a new get_session_context request/).waitFor();
    assert.equal(await p.getByText(/Verified\. This session requested/).count(),0);
    await p.evaluate(()=>{window.mcpFixture.contextRequests++;window.dispatchEvent(new Event("focus"));});
    await p.getByText(/Verified\. This session requested/).waitFor();
    await b("Done").click();
    // Same-name databases must be distinguishable without including local profile names in prompts.
    await p.evaluate(()=>{
      const f=window.mcpFixture, expiresAt=new Date(Date.now()+900000).toISOString();
      f.access=["east","west"].map(name=>({
        clientId:"agentA",id:"connection-"+name,sqlGrantId:"sql-"+name,expiresAt,
        scope:{connectionName:"private-profile-"+name,database:"orders",engine:"postgresql",environment:"development",role:"reader"},
        options:{capabilities:["schema","sql"],objects:null,automaticRelease:false},
        operations:["list_objects","compare_schemas","execute_read_query"],
      }));
      f.sql=f.access.map(g=>({clientId:g.clientId,id:g.sqlGrantId,expiresAt,status:g.id==="connection-east"?"active":"suspended"}));
      window.dispatchEvent(new Event("focus"));
    });
    for (const name of ["east","west"]) {
      const grant=p.locator(".ai-grant").filter({hasText:"private-profile-"+name});
      await grant.getByText("Scope and operations",{exact:true}).click();
      assert.deepEqual(await grant.locator(".ai-handle").allTextContents(),
        name==="east"?["connection-east","sql-east"]:["connection-west"]);
    }
    await p.getByText("Compare schemas",{exact:true}).click();
    const prompt=await p.locator("details[open] .ai-copy pre").filter({hasText:"compare_schemas"}).innerText();
    assert.match(prompt,/choose two by handle/i);
    assert.match(prompt,/Never guess/);
    assert.doesNotMatch(prompt,/private-profile-|connection-east|sql-east/);
    await b("Revoke client access…").click(); assert.equal(await p.evaluate(()=>document.activeElement?.textContent),"Cancel");
    await p.keyboard.press("Escape"); assert.equal(await p.getByRole("dialog").count(),0);assert(await b("Revoke client access…").evaluate(e=>e===document.activeElement));
    // The revoke is carried out, its own read fails, and the panel's next read is held:
    // while that read is out, the list is cleared, so the client is never shown as active.
    await p.evaluate(()=>{window.mcpFixture.failOwn=true;});
    await b("Revoke client access…").click();await b("Revoke access").click();
    await p.waitForFunction(()=>window.mcpFixture.heldReads.length===1);
    await p.getByText("Checking local bridge…").waitFor();
    assert.equal(await b("Revoke client access…").count(),0);
    assert.equal(await p.locator(".ai-grant").count(),0);
    await p.evaluate(()=>window.mcpFixture.heldReads.shift()());
    await p.getByText("The revoke was carried out.",{exact:true}).waitFor();
    await h("Client access revoked").waitFor();
    assert.equal(await p.getByText("The action was not confirmed",{exact:false}).count(),0);
    // The client is active again for the next case.
    await p.evaluate(()=>{const c=window.mcpFixture.view.clients[0];c.status="active";c.connected=true;window.dispatchEvent(new Event("focus"));});
    await b("Revoke client access…").waitFor();
    // The revoke is carried out but the state read after it fails: the panel says the revoke
    // was carried out, never that it failed, and shows no client until a refresh.
    await p.evaluate(()=>{window.mcpFixture.disconnectAfterRevoke=true;});
    await b("Revoke client access…").click();await b("Revoke access").click();
    await p.getByText("The revoke was carried out, but the list could not be refreshed. Refresh to see the current state.").waitFor();
    await h("Client status unavailable").waitFor();
    assert.equal(await p.getByText("The action was not confirmed",{exact:false}).count(),0);
    assert.equal(await p.getByText("Revocation recorded.").count(),0);
    assert.equal(await b("Revoke client access…").count(),0);
    {const order=await p.evaluate(()=>window.mcpFixture.order);assert.equal(order[order.lastIndexOf("revoke")+1],"state");}
    await b("Refresh clients").waitFor();
    // The panel also reads the state every second, so the next read shows the revoked client.
    await p.evaluate(()=>{window.mcpFixture.unavailable=false;});await h("Client access revoked").waitFor();
    await p.getByText("Local activity · 3 events").click();await p.getByText("registration revoked",{exact:true}).nth(1).waitFor();
    assert(!(await p.locator(".mcp-audit").innerText()).includes("024680"));
    await all(); await inbox.getByRole("button",{name:"Review request"}).click(); await dialog.waitFor();
    await p.evaluate(()=>{const m=window.mcpFixture;m.ended=m.view.pending.map(r=>({requestId:r.id,outcome:"disconnected",clientId:null}));m.view.pending=[];});
    await dialog.waitFor({state:"hidden"});
    await p.getByRole("region",{name:"Assistant requests"}).getByText("Client B disconnected before pairing finished.").waitFor();
    for(const [status,title] of [["expired","Grant expired"],["stale","Connection or object changed"],["disconnected","Bridge disconnected"]]) {
      await p.evaluate(s=>{window.mcpFixture.view.clients[0].status=s;},status);
      await home(); await roster.getByRole("button",{name:/External <img>/}).click(); await h(title).waitFor();
    }
    await p.evaluate(()=>{window.mcpFixture.unavailable=true;});await h("Client status unavailable").waitFor();
    await p.evaluate(()=>{window.mcpFixture.unavailable=false;});await b("Refresh clients").click();await h("Bridge disconnected").waitFor();
    await p.setViewportSize({width:1440,height:900});
    await home(); await p.evaluate(()=>window.mcpFixture.add("agentC","Standard"));
    await inbox.getByRole("button",{name:"Review request"}).click();await code.fill("024680");
    await dialog.getByRole("button",{name:"Confirm pairing"}).click();await dialog.waitFor({state:"hidden"});
    await roster.getByRole("button",{name:/Standard/}).click();await b("Review metadata grant").click();await p.getByLabel("PostgreSQL table").selectOption({label:"public.orders"});
    await cb("id").check();assert.equal(await remember.count(),0);await b("Decline").click();await h("Bridge disconnected").waitFor();
    assert.equal(await p.evaluate(()=>window.mcpFixture.calls.filter(c=>c.op==="grant").length),1);
    await b("Close AI integrations").click();
    await p.evaluate(()=>{window.mcpFixture.connected=false;window.dispatchEvent(new Event("focus"));});
    await entry.click(); await h("AI integrations").waitFor();
    assert.equal(await p.getByRole("button",{name:"Request metadata"}).count(),0);
    console.log("AI integrations passed · setup previews and explicit apply, concurrent pairing, receipt-based verification, metadata consent, expiry, lost receipt, revoke and keyboard.");
  } finally {await p.close();}
}
