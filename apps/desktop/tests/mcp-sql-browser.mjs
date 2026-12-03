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
    canWrite:false,writePrivileges:[],assumableRoles:[],signalsSessions:false,...extra});
  const identities = {
    reader:identity("ds_reader"),
    owner:identity("postgres",{superuser:true,canWrite:true,writePrivileges:["SUPERUSER"]}),
    writer:{...identity("app_writer",{canWrite:true,writePrivileges:["can modify orders.orders"]}),engine:"mysql",serverVersion:"8.4.13"},
    prod:identity("ds_reader"),
    shared:identity("app_shared",{signalsSessions:true}),
  };
  const digest = n => "sha256:" + String(n).padStart(64,"0");
  const f = window.sqlFixture = {calls:[],state,n:0,reviews:{},
    result(status,extra={}) {
      const g = state.grants.find(g=>g.status==="active" || g.status==="suspended");
      const id = "result-" + ++f.n;
      state.results.push({id,grantId:g.id,clientLabel:client.label,connectionName:g.connectionName,operation:"execute",
        sql:"SELECT id, label FROM orders\nWHERE id > 1",statementDigest:digest(f.n),status,payloadJson:"",rowCount:0,truncated:null,result:null,planJson:null,error:null,...extra});
      return id;
    }};
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = {async invoke(cmd,a={}) {
    if (["profiles_list","shell_ready","export_list"].includes(cmd)) return [];
    if (cmd === "workbench_context") return {state:"disconnected"};
    if (cmd === "mcp_clients_state") return structuredClone(clients);
    if (!cmd.startsWith("mcp_sql_")) throw new Error(cmd);
    if (cmd !== "mcp_sql_state") f.calls.push({cmd,...a});
    const reviewed = id => state.connections.find(c=>c.id===id);
    switch (cmd) {
      case "mcp_sql_state": break;
      case "mcp_sql_inspect": {
        const c = reviewed(a.connectionId), who = identities[a.connectionId];
        if (a.clientId !== client.id || !c || !who) throw "Unknown connection";
        const warnings = [];
        if (who.superuser) warnings.push(who.login + " is a superuser or can become one. SQL query grants are refused for this login.");
        if (who.canWrite) warnings.push(who.role + " holds privileges that can change data or schema (" + who.writePrivileges.join(", ") + "). Statements still run in a read-only transaction.");
        if (who.signalsSessions) warnings.push("Submitted SQL can cancel or end other sessions of " + who.login + ", including DataStratum's own editor sessions on this connection. Statements naming these functions are refused, but that is not a guarantee. Grant a dedicated low-privilege login.");
        if (c.environment === "production") warnings.push(c.productionEnabled ? "Production connection. SQL grants are enabled for this revision." : "Production connection. Enable SQL grants for this connection before granting.");
        const id = "review-" + ++f.n; f.reviews[id] = c.id;
        return {id,clientId:client.id,connectionId:c.id,connectionRevision:c.revision,connectionName:c.name,environment:c.environment,
          identity:who,warnings,grantable:!who.superuser && (c.environment !== "production" || c.productionEnabled)};
      }
      case "mcp_sql_grant": {
        if (!a.consent || ![15,60].includes(a.minutes)) throw "Confirm that this client may submit its own read-only SQL to this connection.";
        const inspected = f.reviews[a.reviewId], c = reviewed(inspected), who = identities[inspected];
        if (a.clientId !== client.id || !c) throw "The reviewed connection changed.";
        if (who.canWrite && !a.acknowledgeWrite) throw "Acknowledge the write privileges.";
        state.grants.push({id:"grant-" + ++f.n,clientId:client.id,clientLabel:client.label,connectionId:c.id,connectionRevision:c.revision,
          connectionName:c.name,engine:who.engine,environment:c.environment,database:c.database,login:who.login,role:who.role,caps:a.caps,
          automaticRelease:a.automaticRelease,expiresAt:new Date(Date.now() + a.minutes * 60000).toISOString(),status:"active",warnings:[],
          failures:0,failureBudget:8});
        state.activity.push("SQL query grant issued");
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
        break;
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
  const consent = p.getByRole("checkbox",{name:"Let Codex CLI submit its own read-only SQL to this connection."});
  const warnings = p.getByRole("list",{name:"Role warnings"});
  try {
    await p.addInitScript(sqlBridge); await p.goto(origin);
    await b("External clients").click();
    await p.getByRole("navigation",{name:"Client registrations"}).getByRole("button",{name:/Codex CLI/}).click();
    await b("Review SQL query grants").click(); await h("SQL query grants").waitFor();
    const table = p.getByRole("region",{name:"Saved connections"});
    await table.getByText("Structured reads only").waitFor();
    assert.equal(await b("Inspect role on Event store").count(), 0);

    // A superuser login is identified and cannot receive a grant.
    await b("Inspect role on Staging owner").click(); await h("Grant SQL access on Staging owner").waitFor();
    await warnings.getByText(/postgres is a superuser/).waitFor();
    assert.equal(await b("Grant SQL access").count(), 0);
    await p.getByText("Superuser logins cannot receive SQL grants.",{exact:false}).waitFor();
    await b("Back").click();

    // A login with write privileges needs an explicit acknowledgement before consent counts.
    await b("Inspect role on Staging writer").click(); await h("Grant SQL access on Staging writer").waitFor();
    await warnings.getByText(/app_writer holds privileges that can change data/).waitFor();
    await p.getByText("Write privileges · 1").click();
    await p.locator("details code").getByText("can modify orders.orders").waitFor();
    await consent.check(); assert(await b("Grant SQL access").isDisabled());
    await p.getByRole("checkbox",{name:/I understand app_writer can change data/}).check();
    assert(await b("Grant SQL access").isEnabled());
    await b("Cancel").click();

    // A login that can signal its own other sessions is grantable, with a warning.
    await b("Inspect role on Shared login").click(); await h("Grant SQL access on Shared login").waitFor();
    await warnings.getByText(/can cancel or end other sessions of app_shared/).waitFor();
    await warnings.getByText(/Grant a dedicated low-privilege login/).waitFor();
    await b("Cancel").click();

    // Production stays excluded until the operator enables this connection revision.
    await b("Inspect role on Production reader").click(); await h("Grant SQL access on Production reader").waitFor();
    assert.equal(await b("Grant SQL access").count(), 0);
    await p.getByText("Allow SQL grants on this production connection first. The setting is not saved and lasts until DataStratum restarts.").waitFor();
    await b("Back").click();
    // The operator is told where they enable it that the choice is not persisted.
    const allow = p.getByRole("checkbox",{name:"Allow SQL grants on Production reader"});
    assert.equal(await allow.getAttribute("aria-describedby").then(id => p.locator("#" + id).textContent()),
      "Not saved. Lasts until DataStratum restarts or the connection changes.");
    await allow.check();
    assert.deepEqual((await calls("mcp_sql_production")).map(c=>[c.connectionId,c.revision,c.enabled]), [["prod",3,true]]);
    await p.getByRole("checkbox",{name:"Allow SQL grants on Production reader"}).uncheck();
    assert.equal((await calls("mcp_sql_production")).at(-1).enabled, false);

    // The least-privilege reader: changing a limit withdraws consent.
    await b("Inspect role on Staging reader").click(); await h("Grant SQL access on Staging reader").waitFor();
    assert.equal(await warnings.count(), 0);
    await p.getByText("ds_reader",{exact:true}).first().waitFor();
    for (const [width,height] of [[1440,900],[1024,720],[760,500],[390,740]]) {
      await p.setViewportSize({width,height});
      assert(await p.locator(".mcp-scroll").evaluate(e=>e.scrollWidth<=e.clientWidth+1 && document.documentElement.scrollWidth<=innerWidth+1), "Overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});
    assert(await b("Grant SQL access").isDisabled());
    await consent.check(); await p.getByLabel("Rows").fill("50"); assert(!(await consent.isChecked()));
    await p.getByLabel("Time limit (seconds)").fill("31"); await consent.check(); assert(await b("Grant SQL access").isDisabled());
    await p.getByLabel("Time limit (seconds)").fill("10"); await consent.check();
    await p.getByRole("radio",{name:"Release results automatically within the limits"}).check();
    await p.getByText("Rows reach the client without a desktop review.",{exact:false}).waitFor();
    assert(!(await consent.isChecked()));
    await p.getByRole("radio",{name:"Review each result before release"}).check(); await consent.check();
    await b("Grant SQL access").click();
    const grant = (await calls("mcp_sql_grant"))[0];
    assert.deepEqual([grant.minutes,grant.caps,grant.automaticRelease,grant.consent,grant.acknowledgeWrite],
      [15,{maxRows:50,maxBytes:65536,timeoutSeconds:10},false,true,false]);
    const grants = p.getByRole("region",{name:"SQL grants"});
    await grants.getByText("50 rows · 64 KiB · 10 s").waitFor();
    await grants.getByText("Review each result").waitFor();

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
    await pending.getByRole("button",{name:"Release to client"}).first().click();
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

    // Revocation is confirmed in a dialog, then withdraws pending results.
    await p.evaluate(() => window.sqlFixture.result("pendingReview",{payloadJson:"{}"}));
    await h("Awaiting your review · 1").waitFor();
    await b("Revoke SQL grant on Staging reader").click();
    const dialog = p.getByRole("dialog",{name:"Revoke SQL grant?"});
    assert.equal(await p.evaluate(()=>document.activeElement.textContent), "Cancel");
    await dialog.getByRole("button",{name:"Revoke SQL access"}).click();
    await p.getByText("SQL grant revoked.").waitFor();
    await grants.getByText("Revoked").waitFor();
    await recent.getByText("Withdrawn").waitFor();
    assert.equal((await calls("mcp_sql_revoke")).length, 1);
    await p.getByText("SQL activity · 4 events").click();
    await p.getByText("SQL text and values are not recorded.",{exact:false}).waitFor();
    await p.locator(".mcp-crumb").getByRole("button",{name:"External clients"}).click(); await h("External MCP clients").waitFor();
    await b("Review SQL query grants").waitFor();
    console.log("MCP SQL renderer passed role warnings, superuser refusal, write acknowledgement, production opt-in, caps and consent reset, review, release, decline, held failure codes, suspension and resume, revocation and 4 viewports.");
  } finally { await p.close(); }
}
