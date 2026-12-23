import assert from "node:assert/strict";

// The mounted workbench drives the real SQL grant renderer. The fixture stands in for
// the native registry snapshots; native authorization is proven by the Rust tests.
function sqlBridge() {
  const client = {id:"sql-client",label:"Codex CLI",keyFingerprint:"c".repeat(64),clientKeyFingerprint:null,status:"paired",connected:true,grant:null};
  const clients = {pending:[],clients:[client],activity:[],message:"",configuration:null};
  const connection = (id,name,environment,engine="postgresql",supported=true) =>
    ({id,revision:3,name,engine,environment,database:"orders",productionEnabled:false,supported});
  const state = {connections:[connection("reader","Staging reader","staging"),connection("owner","Staging owner","staging"),
    connection("writer","Staging writer","staging","mysql"),connection("prod","Production reader","production"),
    connection("mongo","Event store","staging","mongodb",false),connection("shared","Shared login","staging")],grants:[],results:[],activity:[]};
  const identity = (login,extra={}) => ({engine:"postgresql",serverVersion:"16.16",database:"orders",login,role:login,superuser:false,
    canWrite:false,writePrivileges:[],assumableRoles:[],signalsSessions:false,readsOtherSessions:false,...extra});
  const identities = {
    reader:identity("ds_reader"),
    owner:identity("postgres",{superuser:true,canWrite:true,writePrivileges:["SUPERUSER"]}),
    writer:{...identity("app_writer",{canWrite:true,writePrivileges:["can modify orders.orders"]}),engine:"mysql",serverVersion:"8.4.13"},
    prod:identity("ds_reader"),
    shared:identity("app_shared",{signalsSessions:true}),
  };
  const digest = n => "sha256:" + String(n).padStart(64,"0");
  const durations = [15, 60, 480, "session"];
  const expiry = minutes => typeof minutes === "number" ? new Date(Date.now() + minutes * 60_000).toISOString() : null;
  const f = window.sqlFixture = {calls:[],order:[],state,n:0,reviews:{}, holdState:false, heldReads:[], heldStateReadsCompleted:0, afterRevoke:false, failReads:false, failReadsAfterRevoke:false,
    result(status,extra={}) {
      const g = state.grants.find(g=>g.status==="active" || g.status==="suspended");
      const id = "result-" + ++f.n;
      state.results.unshift({id,grantId:g.id,clientLabel:client.label,connectionName:g.connectionName,operation:"execute",
        sql:"SELECT id, label FROM orders\nWHERE id > 1",statementDigest:digest(f.n),status,payloadJson:"",rowCount:0,truncated:null,result:null,planJson:null,error:null,...extra});
      return id;
    }};
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = {async invoke(cmd,a={}) {
    if (["profiles_list","shell_ready","export_list"].includes(cmd)) return [];
    if (cmd === "workbench_context") return {state:"disconnected"};
    if (cmd === "mcp_clients_state") return structuredClone(clients);
    if (cmd === "mcp_inbox") return { paired: 1, pending: 0, clients: [{ clientId: client.id, clientLabel: client.label,
      paused: false, queryCount: 0, sessionAllowances: [], contextRequests: 0, verificationKey: client.keyFingerprint,
      catalog: null, access: [], sets: [], sql: state.grants, pendingSql: 0, requests: [] }] };
    if (!cmd.startsWith("mcp_sql_")) throw new Error(cmd);
    if (cmd !== "mcp_sql_state") f.calls.push({cmd,...a});
    if (cmd === "mcp_sql_state" || cmd === "mcp_sql_revoke") f.order.push(cmd);
    const reviewed = id => state.connections.find(c=>c.id===id);
    switch (cmd) {
      case "mcp_sql_state": {
        if (f.failReads) throw "The connection was lost.";
        // Only polling reads are held; the read the revoke itself makes after it is not.
        const own = f.afterRevoke; f.afterRevoke = false;
        // failOwn fails only the revoke's own read; the next read, the panel's own, is held.
        if (own && f.failOwn) { f.failOwn = false; f.holdNext = true; throw "The connection was lost."; }
        if (f.holdNext) {
          f.holdNext = false;
          const snapshot = structuredClone(state);
          await new Promise(resolve => f.heldReads.push({ startedAt:performance.now(), resume:resolve }));
          return snapshot;
        }
        if (!f.holdState || own) break;
        const snapshot = structuredClone(state);
        await new Promise(resolve => f.heldReads.push({ startedAt:performance.now(), resume:resolve }));
        f.heldStateReadsCompleted++;
        return snapshot;
      }
      case "mcp_sql_inspect": {
        const c = reviewed(a.connectionId), who = identities[a.connectionId];
        if (a.clientId !== client.id || !c || !who) throw "Unknown connection";
        const warnings = [];
        if (who.superuser) warnings.push(`${who.login} is a superuser or can become one. Restricted SQL permits SELECT on ordinary application tables in this database. Those tables may contain sensitive data.`);
        if (who.canWrite) warnings.push(`${who.role} has write privileges (${who.writePrivileges.join(", ")}). This grant permits only restricted reads in a read-only transaction.`);
        if (who.signalsSessions) warnings.push(`This login has permission to signal other sessions of ${who.login}. DataStratum refuses direct calls to session-control functions. Consider a dedicated low-privilege login.`);
        if (c.environment === "production") warnings.push(c.productionEnabled ? "Production connection. SQL grants are enabled for this revision." : "Production connection. Enable SQL grants for this connection before granting.");
        const id = "review-" + ++f.n; f.reviews[id] = c.id;
        return {id,clientId:client.id,connectionId:c.id,connectionRevision:c.revision,connectionName:c.name,environment:c.environment,
          identity:who,warnings,grantable:c.environment !== "production" || c.productionEnabled};
      }
      case "mcp_sql_grant": {
        if (!a.consent || !durations.includes(a.minutes)) throw "Confirm that this client may submit its own read-only SQL to this connection.";
        const inspected = f.reviews[a.reviewId], c = reviewed(inspected), who = identities[inspected];
        if (a.clientId !== client.id || !c) throw "The reviewed connection changed.";
        if ((who.canWrite || who.superuser || who.readsOtherSessions) && !a.acknowledgeWrite) throw "Acknowledge the privileged login.";
        state.grants.push({id:"grant-" + ++f.n,clientId:client.id,clientLabel:client.label,connectionId:c.id,connectionRevision:c.revision,
          connectionName:c.name,engine:who.engine,environment:c.environment,database:c.database,login:who.login,role:who.role,caps:a.caps,
          automaticRelease:a.automaticRelease,expiresAt:expiry(a.minutes),duration:a.minutes,status:"active",warnings:[],
          failures:0,failureBudget:8});
        state.activity.push("SQL query grant issued");
        break;
      }
      case "mcp_sql_duration": {
        const g = state.grants.find(g => g.id === a.grantId && g.clientId === a.clientId && g.status === "active");
        if (!g || !durations.includes(a.minutes)) throw "The SQL grant or duration is no longer valid.";
        g.duration = a.minutes;
        g.expiresAt = expiry(a.minutes);
        break;
      }
      case "mcp_sql_release": {
        const r = state.results.find(r=>r.id===a.resultId && r.status==="pendingReview");
        if (!r) throw "The SQL grant, its connection or the reviewed login changed. Inspect the connection again.";
        if (r.error) {r.status = "failed"; state.activity.push("SQL failure codes released by the operator"); break;}
        r.status = "delivered"; r.payloadJson = ""; r.result = null; state.activity.push("SQL result released by the operator");
        break;
      }
      case "mcp_sql_resume": {
        const g = state.grants.find(g=>g.id===a.grantId && g.status==="suspended");
        if (!g) throw "The SQL grant, its connection or the reviewed login changed. Inspect the connection again.";
        g.status = "active"; g.failures = 0; state.activity.push("SQL query grant resumed by the operator");
        break;
      }
      case "mcp_sql_decline": {
        const r = state.results.find(r=>r.id===a.resultId && r.status==="pendingReview");
        if (!r) throw "Result ended";
        r.status = "declined"; r.payloadJson = ""; r.result = null;
        break;
      }
      case "mcp_sql_revoke": {
        const g = state.grants.find(g=>g.id===a.grantId && (g.status==="active" || g.status==="suspended"));
        if (!g) throw "Grant ended";
        g.status = "revoked";
        for (const r of state.results) if (r.grantId === g.id && r.status === "pendingReview") {r.status = "withdrawn"; r.payloadJson = ""; r.result = null;}
        // The revoke answers nothing; the page reads the state after it. An armed
        // failReadsAfterRevoke makes every read from here on fail, so no periodic read can
        // fail before the revoke and take the grant's Revoke button away.
        f.afterRevoke = true;
        if (f.failReadsAfterRevoke) { f.failReadsAfterRevoke = false; f.failReads = true; }
        return null;
      }
      case "mcp_sql_production": {
        const c = reviewed(a.connectionId);
        if (!c || c.revision !== a.revision || c.environment !== "production") throw "This connection changed. Reload the connection list.";
        c.productionEnabled = a.enabled;
        break;
      }
      default: throw new Error(cmd);
    }
    return structuredClone(state);
  }};
}

export async function verifyMcpSql(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p);
  const b = name => p.getByRole("button",{name,exact:true}), h = name => p.getByRole("heading",{name,exact:true});
  const calls = cmd => p.evaluate(cmd => window.sqlFixture.calls.filter(c=>c.cmd===cmd), cmd);
  const warnings = p.getByRole("list",{name:"Role warnings"});
  try {
    await p.addInitScript(sqlBridge); await p.goto(origin);
    await b("AI integrations").click();
    await p.getByRole("region", { name: "Assistants", exact: true }).getByRole("button",{name:/Codex CLI/}).click();
    await b("Review SQL query grants").click(); await h("SQL query grants").waitFor();
    const table = p.getByRole("region",{name:"Saved connections"});
    await table.getByText("Structured reads only").waitFor();
    assert.equal(await b("Inspect role on Event store").count(), 0);

    // Elevated roles require the explicit role-named action and show their read reach.
    await b("Inspect role on Staging owner").click(); await h("Grant SQL access on Staging owner").waitFor();
    await warnings.getByText(/postgres is a superuser/).waitFor();
    await p.getByText("Administrator login · Restricted SQL", { exact: true }).waitFor();
    const administratorBoundary = p.getByText(/SELECT on ordinary application tables in the reviewed database/);
    await administratorBoundary.waitFor();
    assert.match(await administratorBoundary.innerText(), /Views, system objects and arbitrary functions are excluded/);
    // PostgreSQL only: what the table owners can do with this login.
    await p.getByText("The owner of a table or its schema can run code with this login's rights while a query is planned. For administrator logins and logins with server file rights, DataStratum reads only tables that no ordinary user controls; a login with fewer rights is safer.", { exact: true }).waitFor();
    assert(await b("Grant access as postgres").isEnabled());
    assert.equal(await p.getByRole("region", { name: "Grant SQL access on Staging owner" }).getByRole("checkbox").count(), 0);
    if (process.env.DS_MCP_SET_EVIDENCE_DIR) {
      await p.screenshot({ path: process.env.DS_MCP_SET_EVIDENCE_DIR + "/standalone-administrator-sql-review.png" });
      await b("Grant access as postgres").scrollIntoViewIfNeeded();
      await p.screenshot({ path: process.env.DS_MCP_SET_EVIDENCE_DIR + "/standalone-administrator-sql-consent.png" });
    }
    await b("Cancel").click();
    assert.equal((await calls("mcp_sql_grant")).length, 0);

    // The reviewed login and database privileges are visible before confirmation.
    await b("Inspect role on Staging writer").click(); await h("Grant SQL access on Staging writer").waitFor();
    await warnings.getByText(/app_writer has write privileges/).waitFor();
    await p.getByText("Role details", { exact: true }).click();
    await p.getByText("Write privileges · 1").click();
    await p.locator("details code").getByText("can modify orders.orders").waitFor();
    assert(await b("Grant access as app_writer").isEnabled());
    await b("Cancel").click();

    // A login that can signal its own other sessions is grantable, with a warning.
    await b("Inspect role on Shared login").click(); await h("Grant SQL access on Shared login").waitFor();
    await warnings.getByText(/permission to signal other sessions of app_shared/).waitFor();
    await warnings.getByText(/refuses direct calls to session-control functions/).waitFor();
    await b("Cancel").click();

    // Production stays excluded until the operator enables this connection revision.
    await b("Inspect role on Production reader").click(); await h("Grant SQL access on Production reader").waitFor();
    assert.equal(await b("Grant access as ds_reader").count(), 0);
    await p.getByText("SQL is unavailable on this connection. Go back, enable Allow SQL grants on this production profile, then inspect its role again.", { exact: true }).waitFor();
    await b("Back").click();
    // The operator is told where they enable it that the choice is not persisted.
    const allow = p.getByRole("checkbox",{name:"Allow SQL grants on Production reader"});
    assert.equal(await allow.getAttribute("aria-describedby").then(id => p.locator("#" + id).textContent()),
      "Not saved. Lasts until DataStratum restarts or the connection changes.");
    await allow.check();
    assert.deepEqual((await calls("mcp_sql_production")).map(c=>[c.connectionId,c.revision,c.enabled]), [["prod",3,true]]);
    await p.getByRole("checkbox",{name:"Allow SQL grants on Production reader"}).uncheck();
    assert.equal((await calls("mcp_sql_production")).at(-1).enabled, false);

    // Bounds and release are independent and remain visible before the final action.
    await b("Inspect role on Staging reader").click(); await h("Grant SQL access on Staging reader").waitFor();
    assert.equal(await warnings.count(), 0);
    await p.getByText("ds_reader",{exact:true}).first().waitFor();
    await p.getByText(/Read-only SQL can read objects in the selected PostgreSQL database that this login can access, including other schemas/).waitFor();
    assert.equal(await administratorBoundary.count(), 0);
    for (const [width,height] of [[1440,900],[1024,720],[760,500],[390,740]]) {
      await p.setViewportSize({width,height});
      assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1), "Overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});
    const duration = p.getByRole("combobox", { name: "Access duration", exact: true });
    assert.equal(await duration.locator('option[value="persistent"]').count(), 0);
    await p.getByLabel("Rows").fill("50");
    await p.getByLabel("Time limit (seconds)").fill("31"); assert(await b("Grant access as ds_reader").isDisabled());
    await p.getByLabel("Time limit (seconds)").fill("10");
    await p.getByRole("radio",{name:"Release results automatically within the limits"}).check();
    await p.getByText("Rows reach the client without a desktop review.",{exact:false}).waitFor();
    await p.getByRole("radio",{name:"Review each result before release"}).check();
    await b("Grant access as ds_reader").click();
    const grant = (await calls("mcp_sql_grant"))[0];
    assert.deepEqual([grant.minutes,grant.caps,grant.automaticRelease,grant.consent,grant.acknowledgeWrite],
      [15,{maxRows:50,maxBytes:65536,timeoutSeconds:10},false,true,false]);
    const grants = p.getByRole("region",{name:"SQL grants"});
    await grants.getByText("50 rows · 64 KiB · 10 s").waitFor();
    await grants.getByText("Review each result").waitFor();
    const reader = await p.evaluate(() => window.sqlFixture.state.grants[0]);
    await b("Change duration…").click();
    await duration.selectOption("session");
    await b("Save duration").click();
    await grants.getByText("No time limit for this session", { exact: true }).waitFor();
    assert.deepEqual((await calls("mcp_sql_duration")).map(({ cmd, ...args }) => args), [
      { clientId: reader.clientId, grantId: reader.id, minutes: "session" },
    ]);
    assert.deepEqual(await p.evaluate(() => window.sqlFixture.state.grants[0]), { ...reader, duration: "session", expiresAt: null });

    // A pending result shows the submitted SQL, the preview and the exact response before release.
    const payload = JSON.stringify({result:"r",status:"released",rows:[[{kind:"int64",value:"9007199254740993"},{kind:"text",value:"one"}]]});
    await p.evaluate(payload => {
      const f = window.sqlFixture;
      f.result("pendingReview",{payloadJson:payload,rowCount:1,result:{columns:[{name:"id",nativeType:"int8"},{name:"label",nativeType:"text"}],
        rows:[[{kind:"int64",value:"9007199254740993"},{kind:"text",value:"one"}]],rowCount:1,truncated:"rows",encodedBytes:40,elapsedMs:3}});
      f.result("pendingReview",{payloadJson:"{}"});
      f.result("failed",{error:{kind:"refused",sqlstate:"25006",nativeCode:null,message:"cannot execute INSERT in a read-only transaction"},payloadJson:"{\"status\":\"failed\"}"});
    }, payload);
    const pending = p.getByRole("region",{name:"Results awaiting review"});
    await h("Awaiting your review · 2").waitFor();
    await pending.getByRole("region",{name:"Result preview"}).getByText("9007199254740993").waitFor();
    await pending.getByText("truncated at the row limit",{exact:false}).waitFor();
    await pending.getByText("Exact client response · " + Buffer.byteLength(payload) + " UTF-8 bytes").first().waitFor();
    const recent = p.getByRole("region",{name:"Recent results"});
    await recent.getByText("SQLSTATE",{exact:false}).waitFor();
    await recent.getByText("The client receives the error kind and native codes only.").waitFor();
    assert.equal(await recent.getByRole("button",{name:"Release to client"}).count(), 0);
    await pending.getByRole("article").filter({hasText:"9007199254740993"}).getByRole("button",{name:"Release to client"}).click();
    await h("Awaiting your review · 1").waitFor();
    await recent.getByText("Delivered",{exact:false}).waitFor();
    await pending.getByRole("button",{name:"Decline"}).click();
    await recent.getByText("Declined",{exact:false}).waitFor();
    assert.equal(await p.getByRole("region",{name:"Results awaiting review"}).count(), 0);
    assert.deepEqual((await calls("mcp_sql_release")).map(c=>c.resultId), ["result-" + (await p.evaluate(()=>window.sqlFixture.n - 2))]);

    // A failure under review is held: the operator sees the codes and decides whether they leave.
    // The failure budget suspends the grant until the operator resumes it.
    await grants.getByText("0 of 8 failures before suspension").waitFor();
    const held = await p.evaluate(() => {
      const f = window.sqlFixture, g = f.state.grants[0];
      g.status = "suspended"; g.failures = 8;
      return f.result("pendingReview",{error:{kind:"refused",sqlstate:"22012",nativeCode:null,message:"division by zero"},
        payloadJson:"{\"status\":\"failed\",\"error\":{\"code\":\"native_refusal\",\"sqlstate\":\"22012\"}}"});
    });
    await h("Awaiting your review · 1").waitFor();
    await grants.getByText("Suspended after repeated failures").waitFor();
    await grants.getByText("8 of 8 failures before suspension").waitFor();
    await grants.getByText("The client cannot run SQL until you resume this grant.",{exact:false}).waitFor();
    await pending.getByText("The client sees only that the statement failed.",{exact:false}).waitFor();
    await pending.getByText("division by zero",{exact:false}).waitFor();
    assert.equal(await pending.getByRole("button",{name:"Release to client"}).count(), 0);
    await pending.getByRole("button",{name:"Release codes to client"}).click();
    assert.equal(await p.getByRole("region",{name:"Results awaiting review"}).count(), 0);
    assert.equal((await calls("mcp_sql_release")).at(-1).resultId, held);
    await b("Resume SQL grant on Staging reader").click();
    await grants.getByText("0 of 8 failures before suspension").waitFor();
    assert.equal(await grants.getByText("Suspended after repeated failures").count(), 0);
    assert.deepEqual((await calls("mcp_sql_resume")).map(c=>c.grantId), [await p.evaluate(()=>window.sqlFixture.state.grants[0].id)]);
    assert.equal(await b("Resume SQL grant on Staging reader").count(), 0);

    // The native state arrives newest-first. Retain only the eight newest receipts.
    await p.evaluate(() => {
      for (let i = 1; i <= 10; i++) window.sqlFixture.result("delivered", { sql:`SELECT 'fixture_receipt_${i}';` });
    });
    await recent.getByText("SELECT 'fixture_receipt_10';", {exact:true}).waitFor();
    assert.deepEqual(await recent.getByRole("article").locator("pre").allTextContents(),
      Array.from({length:8}, (_, i) => `SELECT 'fixture_receipt_${10-i}';`));

    // Revocation is confirmed in a dialog, then withdraws pending results.
    await p.evaluate(() => {
      const fixture = window.sqlFixture;
      fixture.holdState = true;
      fixture.result("pendingReview", { payloadJson:"{}", sql:"SELECT 'slow_fixture';" });
    });
    await p.waitForFunction(() => {
      const [first] = window.sqlFixture.heldReads;
      return first && performance.now() - first.startedAt >= 2100;
    });
    assert.equal(await p.evaluate(() => window.sqlFixture.heldReads.length),1,"Slow reads must not overlap when refreshing pending results");
    await p.evaluate(() => {
      const fixture = window.sqlFixture;
      fixture.holdState = false;
      fixture.heldReads.shift().resume();
    });
    await h("Awaiting your review · 1").waitFor();
    await pending.getByText("SELECT 'slow_fixture';", {exact:true}).waitFor();
    // A slow read captures the still-pending result, then crosses two polling intervals.
    await p.evaluate(() => { window.sqlFixture.holdState=true; window.sqlFixture.heldStateReadsCompleted=0; });
    await p.waitForFunction(() => {
      const [first] = window.sqlFixture.heldReads;
      return first && performance.now() - first.startedAt >= 2100;
    });
    assert.equal(await p.evaluate(() => window.sqlFixture.heldReads.length),1,"Slow SQL state reads must not overlap");
    await b("Revoke SQL grant on Staging reader").click();
    const dialog = p.getByRole("dialog",{name:"Revoke SQL grant?"});
    assert.equal(await p.evaluate(()=>document.activeElement.textContent), "Cancel");
    await dialog.getByRole("button",{name:"Revoke SQL access"}).click();
    await p.getByText("SQL grant revoked.").waitFor();
    await grants.getByText("Revoked").waitFor();
    await recent.getByText("Withdrawn").waitFor();
    // Finishing the held read must not restore the prerevocation release controls.
    await p.evaluate(() => {
      const f = window.sqlFixture;
      f.holdState=false;
      f.heldReads[0].resume();
    });
    await p.waitForFunction(() => window.sqlFixture.heldStateReadsCompleted === 1);
    assert.equal(await pending.count(),0);
    assert.equal(await b("Release to client").count(),0);
    assert(await recent.getByText("Withdrawn").isVisible());
    assert.equal((await calls("mcp_sql_revoke")).length, 1);
    // The revoke answered nothing, and the page read the state after it.
    const order = await p.evaluate(() => window.sqlFixture.order);
    assert.equal(order[order.indexOf("mcp_sql_revoke") + 1], "mcp_sql_state");
    await p.getByText("SQL activity · 4 events").click();
    await p.getByText("SQL text and values are not recorded.",{exact:false}).waitFor();
    await b("Inspect role on Staging owner").click();
    await duration.selectOption("480");
    await b("Grant access as postgres").click();
    const elevated = (await calls("mcp_sql_grant")).at(-1);
    assert.equal(elevated.minutes, 480);
    assert.equal(elevated.acknowledgeWrite, true);
    await grants.getByText("postgres", { exact: true }).waitFor();
    // The revoke is carried out but the state read after it fails: the panel says the
    // revoke was carried out, never that it failed, and shows no grant until a refresh.
    // Reads start failing only once the fixture has handled the revoke: failing them before
    // the click would let the panel's one-second read hide the Revoke button first.
    await p.evaluate(() => { window.sqlFixture.failReadsAfterRevoke = true; });
    await b("Revoke SQL grant on Staging owner").click();
    await p.getByRole("dialog",{name:"Revoke SQL grant?"}).getByRole("button",{name:"Revoke SQL access"}).click();
    await p.getByText("The revoke was carried out, but the list could not be refreshed. Refresh to see the current state.").waitFor();
    await h("SQL grant state unavailable").waitFor();
    assert.equal(await p.getByText("SQL grant revoked.").count(), 0);
    assert.equal(await p.getByText("The action was not confirmed",{exact:false}).count(), 0);
    assert.equal(await b("Revoke SQL grant on Staging owner").count(), 0);
    const owner = await p.evaluate(() => window.sqlFixture.state.grants.find(g=>g.login==="postgres"));
    assert.equal((await calls("mcp_sql_revoke")).at(-1).grantId, owner.id);
    assert.equal(owner.status, "revoked");
    assert(await p.evaluate(() => window.sqlFixture.failReads && !window.sqlFixture.failReadsAfterRevoke));
    await p.evaluate(() => { window.sqlFixture.failReads = false; });
    await b("Refresh SQL grants").click();
    await grants.getByText("postgres", { exact: true }).waitFor();
    assert.equal(await b("Revoke SQL grant on Staging owner").count(), 0);
    // The revoke is carried out, its own read fails, and the panel's next read is held:
    // while that read is out, the list is cleared, so the grant is never shown as active.
    await b("Inspect role on Staging owner").click();
    await duration.selectOption("480");
    await b("Grant access as postgres").click();
    await b("Revoke SQL grant on Staging owner").waitFor();
    await p.evaluate(() => { const f = window.sqlFixture; f.heldReads.length = 0; f.failOwn = true; });
    await b("Revoke SQL grant on Staging owner").click();
    await p.getByRole("dialog",{name:"Revoke SQL grant?"}).getByRole("button",{name:"Revoke SQL access"}).click();
    await p.waitForFunction(() => window.sqlFixture.heldReads.length === 1);
    await p.getByText("The revoke was carried out, but the list could not be refreshed. Refresh to see the current state.").waitFor();
    await p.getByText("Checking SQL grants…").waitFor();
    assert.equal(await b("Revoke SQL grant on Staging owner").count(), 0);
    assert.equal(await grants.count(), 0);
    await p.evaluate(() => window.sqlFixture.heldReads.shift().resume());
    await p.getByText("The revoke was carried out.",{exact:true}).waitFor();
    // Both postgres grants are listed now, and both are revoked.
    await grants.getByText("postgres", { exact: true }).nth(1).waitFor();
    assert.equal(await b("Revoke SQL grant on Staging owner").count(), 0);
    await p.locator(".mcp-crumb").getByRole("button",{name:"AI integrations"}).click(); await h("AI integrations").waitFor();
    await b("Review SQL query grants").waitFor();
    console.log("MCP SQL renderer passed privileged-login consent, duration, production opt-in, caps, result review and release, held failure codes, suspension and resume, revocation and four viewports.");
  } finally { await p.close(); }
}
