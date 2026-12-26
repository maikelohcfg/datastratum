import assert from "node:assert/strict";

// The desktop receives field values, native credential presence and public certificate identity.
export function mysqlProfileHost(shared = false) {
  window.isTauri = true;
  const f = window.mysqlProfiles = { calls:[], mode:"ok", choice:"device", vault:true, target:null };
  const saved = new Map(), drafts = new Map(), clone = structuredClone;
  const root = "mysql-root", child = "mysql-child";
  const labels = { mysql:"MySQL", mariadb:"MariaDB" };
  const versions = { mysql:"8.4.13", mariadb:"11.4.8-MariaDB-ubu2404" };
  const comments = { mysql:"MySQL Community Server - GPL", mariadb:"mariadb.org binary distribution" };
  const ca = {name:"commerce-roots.pem",sha256:"e1f20000".repeat(8)};
  let seq = 0;
  const scope = p => JSON.stringify([p.mysql.engine,p.host.toLowerCase(),p.port,p.username,p.mysql.ca?.sha256,p.storage,p.transport ?? "verified_tls"]);
  const receipt = d => {
    const {binding,...rest} = d;
    return clone({...rest,credentialAttached:binding === scope(d.fields)});
  };
  f.expire = id => {
    const d=saved.get(id); d.revision++; d.fields.database="new_target"; d.binding=null;
  };
  const stale = d => { if (d.profileId && saved.get(d.profileId)?.revision !== d.revision) throw "This profile changed. Reopen it before continuing."; };
  function check(p) {
    const engine = p.mysql.engine, other = engine === "mysql" ? "mariadb" : "mysql";
    const observed = f.mode === "mismatch" ? other : engine;
    const ok = { status:"ok",message:"The verified test connection succeeded and its session closed.",sqlstate:null,serverCode:null,
      presentedFingerprint:null,pinnedFingerprint:null,mysqlIdentity:{state:"reported",family:observed,version:versions[observed],comment:comments[observed],database:p.database || null} };
    const diagnostics = {
      tls:["tls_error","The TLS endpoint or certificate could not be verified.",null,null],
      auth:["auth_error","Database authentication failed.",1045,"28000"],
      missing:["error","The requested database does not exist.",1049,"42000"],
      denied:["error","Access to the requested database was denied.",1044,"42000"],
      unavailable:["unavailable","The server identity observation was unavailable.",1142,"42000"],
      identity_denied:["unavailable","The server identity observation was unavailable.",1044,"42000"],
      transport:["unavailable","The database connection is unavailable.",null,null],
    };
    if (diagnostics[f.mode]) {
      const [status,message,serverCode,sqlstate] = diagnostics[f.mode];
      return {...ok,status,message,serverCode,sqlstate,mysqlIdentity:f.mode === "unavailable" || f.mode === "identity_denied"
        ? {state:"unavailable",family:null,version:null,comment:null,database:null} : null};
    }
    const i = ok.mysqlIdentity;
    if (f.mode === "mismatch") i.state="mismatch";
    if (f.mode === "unknown") Object.assign(i,{state:"unknown",family:null,version:"8.4.13-fork",comment:"An independent distribution"});
    if (f.mode === "conflicting") Object.assign(i,{state:"conflicting",family:null,version:versions.mariadb,comment:comments.mysql});
    if (f.mode === "database_mismatch" || f.mode === "database_null") Object.assign(i,{state:"database_mismatch",database:f.mode === "database_null" ? null : "reporting_archive"});
    if (i.state !== "reported") return {...ok,status:"error",message:"The observed server identity or selected database does not match."};
    if (f.mode === "uncorroborated_ok") return {...ok,mysqlIdentity:null};
    return ok;
  }
  window.__TAURI_INTERNALS__ = { async invoke(command,args={},options) {
    const workspace = options?.headers?.["datastratum-workspace"];
    f.calls.push({command,args:clone(args),workspace});
    if (command === "shell_ready" || command === "export_list") return [];
    if (command === "workbench_context") {
      const target = workspace === child ? f.child : f.target;
      return target ? {state:"connected",target:clone(target)} : f.closed ? {state:"profile_closed",changed:false} : {state:"disconnected"};
    }
    if (shared) {
      if (command === "workspaces_list") return {keys:f.child ? [root, child] : [root], limit:32, databaseParents:f.child ? {[child]:root} : {}};
      if (command === "workbench_window_start") return null;
      if (command === "connection_databases" || command === "workspace_open_database") {
        if (workspace !== root || args.sessionId !== f.target?.sessionId) throw "This server connection does not own the requested database.";
        if (command === "connection_databases") return {names:["reporting"], next:null, limited:false, message:null};
        if (args.database !== "reporting") throw "Unknown database.";
        f.child ??= {...f.target,database:args.database,mysqlIdentity:{...f.target.mysqlIdentity,database:args.database},sessionId:"child-session"};
        return {workspaceKey:child, context:{state:"connected", target:clone(f.child)}};
      }
      if (command === "mysql_catalog_objects") {
        if (workspace !== child || args.source.database !== "reporting" || args.source.sessionId !== f.child?.sessionId) throw "Choose a database before browsing its objects.";
        const entries=["activity",...Array.from({length:f.catalogSize??0},(_,i)=>"fixture_"+String(i+1).padStart(3,"0"))];
        const matches=entries.filter(name=>name>(args.after??"") && name.includes(args.search??""));
        const objects=matches.slice(0,25).map(name=>({name,objectType:"BASE TABLE",engine:"InnoDB"}));
        return {source:args.source,after:args.after,nextAfter:matches.length>25?objects.at(-1).name:null,pageId:"reporting-page",objects};
      }
      if (command === "mysql_editor_open") {
        if (workspace !== child || args.source.sessionId !== f.child?.sessionId) throw "Wrong editor workspace.";
        return {source:clone(args.source),editorId:"shared-editor",available:true,sqlMode:"",autocommit:true,transaction:"idle",batch:null};
      }
    }
    if (command === "profiles_list") return [...saved.values()].map(d=>({id:d.profileId,revision:d.revision,fields:clone(d.fields),credentialAttached:!!d.binding}));
    if (command === "profile_disconnect") {
      if (args.profileId !== f.target?.connectionId || args.sessionId !== f.target?.sessionId) throw "Different active session.";
      f.target=null; return;
    }
    if (command === "profile_open") {
      const existing=saved.get(args.profileId), engine=existing?.fields.mysql.engine ?? args.engine;
      if (!(engine in labels)) throw "Expected a MySQL or MariaDB draft.";
      const d={ draftId:"draft-"+ ++seq, profileId:args.profileId,revision:existing?.revision ?? 0,binding:existing?.binding ?? null,
        fields:existing ? clone(existing.fields) : {name:"",environment:"development",host:"",port:3306,database:"",username:"",storage:"native",ssh:null,mysql:{engine,ca:null}},
        credentialPending:false,credentialSessionOverride:false,credentialOutcomeUnconfirmed:false,vaultAvailable:f.vault,pinnedFingerprint:null };
      drafts.set(d.draftId,d); return receipt(d);
    }
    if (command === "profile_discard") {drafts.delete(args.draftId);return;}
    const d=drafts.get(args.draftId), p=clone(args.fields);
    if (!d || p?.mysql?.engine !== d.fields.mysql.engine || p?.ssh || p?.mongo || p?.key) throw "Unexpected command or target.";
    stale(d);
    if (f.target && d.profileId === f.target.connectionId) throw "Disconnect the active profile first.";
    if (command === "profile_select_ca") {
      if (!f.cancelPicker) p.mysql.ca=ca;
      d.fields=p;
      if (d.binding && d.binding !== scope(p)) {d.binding=null;d.credentialPending=false;}
      return receipt(d);
    }
    if (command === "profile_credential") {
      d.fields=p;
      if (f.choice === "cancel") return receipt(d);
      if (f.choice === "session") d.fields.storage="session";
      if (!d.vaultAvailable && d.fields.storage === "native") throw "Native credential store is locked.";
      d.binding=scope(d.fields);d.credentialPending=true;return receipt(d);
    }
    if (command === "profile_save") {
      d.fields=p;d.profileId??="saved-"+ ++seq;d.revision++;d.credentialPending=false;
      if (d.binding !== scope(p)) d.binding=null;
      saved.set(d.profileId,clone(d));return receipt(d);
    }
    if (d.binding !== scope(p)) throw "A credential for this target is required.";
    const report=check(p);
    if (command === "profile_test") {
      if (f.pauseTest) {f.pauseTest=false;await new Promise(resolve=>{f.release=resolve;});stale(d);}
      return report;
    }
    if (command === "profile_connect") {
      if (f.target) throw "Disconnect the active database session first.";
      if (report.status !== "ok") throw report;
      const i=report.mysqlIdentity, label=labels[p.mysql.engine];
      const target={ connectionId:d.profileId,connectionRevision:d.revision,sessionId:"sql-family-"+ ++seq,environmentLaunched:false,
        connectionName:p.name,environment:p.environment.slice(0,1).toUpperCase()+p.environment.slice(1),database:p.database,schema:"",host:p.host.toLowerCase(),
        port:p.port,engine:label+" "+versions[p.mysql.engine],transaction:"Idle",mysqlUsername:p.username,mysqlIdentity:i };
      if (f.wrong) return {state:"connected",target:{...target,...f.wrong}};
      f.target=target;
      if (f.lostConnect) {f.lostConnect=false;throw "The native reply was interrupted.";}
      return {state:"connected",target:clone(target)};
    }
    throw "Unexpected native command.";
  }};
}

export async function verifyMysqlProfiles(browser, origin, watch) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  try {
    await page.addInitScript(mysqlProfileHost);await page.goto(origin);
    const sheet=page.locator(".profile-sheet"), field=name=>sheet.getByLabel(name,{exact:true});
    const button=name=>page.getByRole("button",{name,exact:true}), action=name=>sheet.getByRole("button",{name,exact:true});
    const feedback=name=>sheet.locator(".profile-feedback").getByRole("button",{name,exact:true});
    const text=(id,expected)=>page.waitForFunction(([id,expected])=>document.getElementById(id)?.textContent===expected,[id,expected]);
    const note=title=>text("feedback-title",title);
    const set=options=>page.evaluate(options=>Object.assign(window.mysqlProfiles,options),options);
    const count=name=>page.evaluate(name=>window.mysqlProfiles.calls.filter(c=>c.command===name).length,name);
    const profile=sheet.getByRole("tab",{name:"Profile",exact:true}), trust=sheet.getByRole("tab",{name:"Transport & trust"});
    const name=field("Profile name"), host=field("Database host"), db=field("Target database"), user=field("Database user");
    const entry=sheet.locator("#mysql-native-entry"), save=action("Save profile"), test=action("Test connection"), connect=action("Connect");
    const discard=page.getByRole("dialog",{name:"Discard profile changes?"});
    const close=async()=>{await action("Close connection setup").click();await sheet.waitFor({state:"hidden"});};
    const enter=async()=>{
      await entry.click();await sheet.getByText("Credential ready for this draft",{exact:true}).waitFor();
    };
    const fill=async(label,hostname,account="report_reader")=>{
      await name.fill(label);await host.fill(hostname);await db.fill("datastratum_fixture");await user.fill(account);await field("Environment").selectOption("staging");
    };
    const expectFocus=id=>page.waitForFunction(id=>document.activeElement?.id===id,id);
    const openEvidence=async()=>{
      await feedback("Identity details").click();
      await page.waitForFunction(()=>document.getElementById("identity-evidence")?.open && document.activeElement?.matches("#identity-evidence summary"));
    };
    const raw=()=>sheet.locator("#identity-observations dd").allTextContents();
    const disconnected=()=>page.evaluate(()=>window.mysqlProfiles.target===null);
    const mysqlRaw=["8.4.13","MySQL Community Server - GPL","datastratum_fixture"];
    const mariaRaw=["11.4.8-MariaDB-ubu2404","mariadb.org binary distribution","datastratum_fixture"];

    await button("New connection").click();
    for(const engine of ["PostgreSQL","MySQL","MariaDB","MongoDB","Redis","Valkey"]) await action(engine).waitFor();
    assert.equal(await count("profile_open"),0);
    await action("MySQL").click();await expectFocus("db-host");assert.equal(await field("Port").inputValue(),"3306");assert.equal(await db.inputValue(),"");
    await name.fill("Discard this draft");await action("Change engine").click();await discard.getByRole("button",{name:"Keep editing"}).click();
    await page.keyboard.press("Escape");await discard.getByRole("button",{name:"Discard changes"}).click();await sheet.waitFor({state:"hidden"});
    await button("New connection").click();await action("MariaDB").click();await fill("Commerce reporting","reports.example.test");
    await text("identity-configured","MariaDB");await text("identity-reported","Not checked");
    await db.fill("x".repeat(65));await test.click();await expectFocus("db-name");assert.equal(await count("profile_test"),0);
    await db.fill("datastratum_fixture");await user.fill("u".repeat(129));await test.click();await expectFocus("db-user");await user.fill("report_reader");
    await test.click();await note("Credential required");assert.equal(await count("profile_test"),0);
    await profile.press("End");await expectFocus("tab-trust");await sheet.getByText("Public certificate authorities",{exact:true}).waitFor();
    assert.equal(await sheet.locator('input[type="file"],input[type="password"]').count(),0);
    assert.equal(await sheet.getByRole("checkbox").count(),1);assert.equal(await sheet.getByLabel("Use bastion").isChecked(),false);
    await set({cancelPicker:true});await action("Choose CA file…").click();await sheet.getByText("Public certificate authorities",{exact:true}).waitFor();
    await set({cancelPicker:false});await action("Choose CA file…").click();await sheet.getByText("commerce-roots.pem",{exact:true}).waitFor();
    await sheet.getByText("Certificate authority details",{exact:true}).click();await text("ca-fingerprint","e1f20000".repeat(8));
    await trust.press("Home");await expectFocus("tab-profile");await enter();await test.click();await note("Test passed · MariaDB");
    await openEvidence();assert.deepEqual(await raw(),mariaRaw);await text("identity-version",mariaRaw[0]);
    assert.ok(await disconnected());assert.equal(await count("profile_save"),0);assert.equal(await count("profile_connect"),0);
    for(const [width,height] of [[1440,900],[1100,760],[820,640],[760,500],[680,500],[390,844],[390,700]]){
      await page.setViewportSize({width,height});
      assert.ok(await sheet.evaluate(el=>{
        const body=el.querySelector(".sheet-body"),foot=el.querySelector(".sheet-foot").getBoundingClientRect();
        return body.scrollWidth<=body.clientWidth+1 && el.scrollWidth<=el.clientWidth+1 && foot.top>=0 && foot.bottom<=innerHeight+1 &&
          (innerWidth>680 || el.querySelector(".summary").getBoundingClientRect().top>=el.querySelector(".main-panel").getBoundingClientRect().bottom-1);
      }),"Responsive profile at "+width+"×"+height);
      await openEvidence();
    }
    await page.setViewportSize({width:1440,height:900});
    await save.click();await note("Profile saved");assert.ok(await disconnected());assert.equal(await count("profile_connect"),0);
    assert.equal(await action("Change engine").count(),0);await trust.click();await action("Use public certificate authorities").click();
    await text("identity-reported","Not checked");await profile.click();await sheet.getByText("Entry needed for this target",{exact:true}).waitFor();
    await test.click();await note("Credential required");await action("Close connection setup").click();await discard.getByRole("button",{name:"Discard changes"}).click();
    await button("Open profile Commerce reporting").click();await profile.waitFor();await text("identity-reported","Not checked");

    const cases=[
      ["mismatch","Server family does not match","MySQL","Review endpoint","db-host",null],
      ["unknown","Server family unrecognized","Unrecognized","Identity details",null,null],
      ["conflicting","Server identity is inconclusive","Conflicting reports","Identity details",null,null],
      ["unavailable","Server identity unavailable · 1142","Unavailable","Review endpoint","db-host","42000"],
      ["identity_denied","Server identity unavailable · 1044","Unavailable","Review endpoint","db-host","42000"],
      ["database_mismatch","Selected database does not match","MariaDB","Review database","db-name",null],
      ["database_null","Selected database does not match","MariaDB","Review database","db-name",null],
      ["missing","Unknown database · 1049","Not checked","Review database","db-name","42000"],
      ["denied","Database access denied · 1044","Not checked","Review database","db-name","42000"],
      ["tls","TLS verification failed","Not checked","Review trust","tab-trust",null],
      ["auth","Authentication rejected · 1045","Not checked","Enter password…",null,"28000"],
    ];
    for(const [mode,title,reported,recovery,focus,state] of cases){
      await set({mode});await test.click();await note(title);await text("identity-reported",reported);
      if(state) assert.equal(await sheet.locator(".error-code").textContent(),"SQLSTATE "+state);
      const before=await count("profile_connect");await connect.click();await note(title);assert.equal(await count("profile_connect"),before+1);
      assert.ok(await disconnected());assert.equal(await page.locator(".mysql-shell").count(),0);
      if(recovery==="Identity details"){
        assert.match(await sheet.locator("#profile-note-message").innerText(), /closed the connection.*Identity details/);
        await openEvidence();assert.deepEqual(await raw(),mode==="unknown"?["8.4.13-fork","An independent distribution","datastratum_fixture"]:[mariaRaw[0],mysqlRaw[1],"datastratum_fixture"]);
      }else if(focus){
        if(mode==="mismatch"||mode.startsWith("database_")){
          await sheet.locator("#identity-evidence summary").click();
          assert.deepEqual(await raw(),mode==="mismatch"?mysqlRaw:[...mariaRaw.slice(0,2),mode==="database_null"?"NULL":"reporting_archive"]);
        }
        await feedback(recovery).click();await expectFocus(focus);if(focus==="tab-trust") await profile.click();
      }else{
        await set({choice:"cancel"});const before=await count("profile_credential");await feedback(recovery).click();assert.equal(await count("profile_credential"),before+1);
      }
      assert.equal(await db.inputValue(),"datastratum_fixture");
    }
    await set({mode:"uncorroborated_ok"});await test.click();await note("Server identity unavailable");await text("identity-reported","Not checked");
    for(const wrong of [{database:"another"},{mysqlUsername:"other"},{connectionRevision:90},{mysqlIdentity:null},{engine:"MySQL 8.4.13"},{host:"other.example.test"}]){
      await set({mode:"ok",wrong});await connect.click();await note("Session not confirmed");assert.ok(await disconnected());
    }
    await set({wrong:null,mode:"ok",choice:"device"});await connect.click();await sheet.waitFor({state:"hidden"});
    await page.getByRole("heading",{name:"Database connection",exact:true}).waitFor();await page.getByText("Session open",{exact:true}).waitFor();
    await text("workspace-configured","MariaDB");await text("workspace-identity","MariaDB "+mariaRaw[0]);
    await text("workspace-user","report_reader");await text("workspace-tls","reports.example.test");await text("workspace-revision","1");
    await page.waitForFunction(()=>window.mysqlProfiles.calls.some(c=>c.command==="shell_ready" && c.args.sessionId===window.mysqlProfiles.target.sessionId && c.args.firstObject==="database-connection"));
    assert.ok(await button("SQL").isEnabled());assert.equal(await count("schema_objects"),0);assert.equal(await count("mysql_editor_run"),0);
    const original=await page.evaluate(()=>window.mysqlProfiles.target);
    await button("Connection profile").click();await text("identity-reported","MariaDB");assert.ok(await host.isDisabled());assert.ok(await test.isDisabled());await close();

    await set({vault:false,choice:"session"});await button("New connection").click();await action("MySQL").click();await fill("Commerce warehouse","Warehouse.Example.Test","warehouse_user");
    await sheet.getByText("Commerce reporting · datastratum_fixture · revision 1. Disconnect that session before connecting here.").waitFor();
    await user.fill("x".repeat(33));await test.click();await expectFocus("db-user");await user.fill("warehouse_user");await enter();
    await set({pauseTest:true});await test.click();await page.waitForFunction(()=>!!window.mysqlProfiles.release);
    assert.ok(await name.isDisabled());await text("workspace-identity","MariaDB "+mariaRaw[0]);
    await page.evaluate(()=>window.mysqlProfiles.release());await note("Test passed · MySQL");await openEvidence();assert.deepEqual(await raw(),mysqlRaw);
    await text("identity-configured","MySQL");await text("identity-reported","MySQL");await save.click();await note("Profile saved");assert.ok(await connect.isDisabled());
    assert.deepEqual(await page.evaluate(()=>window.mysqlProfiles.target),original);await close();await text("workspace-user","report_reader");
    await button("Connection profile").click();await action("Disconnect").click();await connect.waitFor();assert.ok(await host.isEditable());await close();
    const attempts=await count("profile_connect");
    await button("Open profile Commerce warehouse").click();await set({lostConnect:true});await connect.click();await sheet.waitFor({state:"hidden"});
    await text("workspace-configured","MySQL");await text("workspace-identity","MySQL "+mysqlRaw[0]);await text("workspace-user","warehouse_user");
    await text("workspace-tls","warehouse.example.test");assert.equal(await count("profile_connect"),attempts+1);
    for(const [width,height] of [[760,500],[390,700],[1440,900]]){
      await page.setViewportSize({width,height});assert.ok(await page.locator(".mysql-receipt").evaluate(el=>{
        const r=el.getBoundingClientRect();return r.left>=0&&r.right<=innerWidth+1&&el.scrollWidth<=el.clientWidth+1;
      }));await button("Connection profile").click();await text("identity-reported","MySQL");await close();
    }
    await button("Connection profile").click();await action("Disconnect").click();await connect.waitFor();await close();
    await set({vault:true,choice:"device",pauseTest:true});await button("Open profile Commerce reporting").click();
    await page.evaluate(()=>delete window.mysqlProfiles.release);await test.click();await page.waitForFunction(()=>!!window.mysqlProfiles.release);
    await page.evaluate(id=>{window.mysqlProfiles.expire(id);window.mysqlProfiles.release();},original.connectionId);
    await note("Profile revision changed");await text("identity-reported","Not checked");assert.ok(await test.isDisabled());assert.ok(await connect.isDisabled());
    await action("Reload revision").click();await page.getByRole("dialog",{name:"Reload saved revision?"}).getByRole("button",{name:"Reload revision"}).click();
    await sheet.getByText("Profile revision 2",{exact:true}).waitFor();assert.equal(await db.inputValue(),"new_target");
    assert.ok(await page.evaluate(()=>window.mysqlProfiles.calls.every(c=>!(/password|secret|caPath|BEGIN CERTIFICATE/i.test(JSON.stringify(c.args))))));
    for(const name of ["schema_objects","open_query","sql_run","mongo_collections","key_scan_start"]) assert.equal(await count(name),0);
    console.log("MySQL and MariaDB saved profiles passed · exact identity, structured diagnostics, native trust, pinned sessions, stale/late replies and seven responsive layouts");
  }finally{await page.close();}
  for (const storage of ["native", "session"]) await verifyMariaDbServerProfile(browser, origin, watch, storage);
}

async function verifyMariaDbServerProfile(browser, origin, watch, storage) {
  const page = await browser.newPage({viewport:{width:1440,height:900}});
  watch(page);
  try {
    await page.addInitScript(mysqlProfileHost, true);
    await page.goto(origin);
    await page.evaluate(storage => Object.assign(window.mysqlProfiles, { choice: storage === "session" ? "session" : "device", vault: storage === "native" }), storage);
    const explorer = page.getByRole("complementary", { name:"Explorer", exact:true });
    const sheet = page.locator(".profile-sheet");
    const transport = sheet.getByRole("combobox", {name:"Database transport", exact:true});
    const button = name => sheet.getByRole("button", {name, exact:true});
    const note = title => sheet.getByText(title, {exact:true}).waitFor();
    const calls = command => page.evaluate(command => window.mysqlProfiles.calls.filter(call => call.command === command), command);
    await explorer.getByRole("button", {name:"New connection", exact:true}).click();
    await button("MariaDB").click();
    await sheet.getByLabel("Profile name", {exact:true}).fill("Warehouse server");
    await sheet.getByLabel("Database host", {exact:true}).fill("warehouse.example.test");
    await sheet.getByLabel("Database user", {exact:true}).fill("reader");
    assert.equal(await sheet.getByLabel("Target database", {exact:true}).inputValue(), "");
    await transport.selectOption("plain");
    await sheet.getByText("This connection sends database traffic over unencrypted TCP. Others on the network can read it and can obtain the saved password.", {exact:true}).waitFor();
    await sheet.locator("#mysql-native-entry").click();
    await note("Credential ready for this target");

    if (storage === "native") {
      await sheet.getByRole("tab", {name:"Transport & trust"}).click();
      assert.equal(await transport.inputValue(), "plain");
      await transport.selectOption("verified_tls");
      await note("Credential needed for this transport");
      await button("Test connection").click();
      assert.equal((await calls("profile_test")).length, 0);
      assert.equal((await calls("profile_credential")).length, 1);
      await transport.selectOption("plain");
      await sheet.getByRole("tab", {name:"Profile", exact:true}).click();
      await sheet.getByText("Credential ready for this draft", {exact:true}).waitFor();
    }

    await button("Test connection").click();
    await note("Test passed · MariaDB");
    await button("Save profile").click();
    await note("Profile saved");
    await button("Connect").click();
    await sheet.waitFor({state:"hidden"});
    const home = page.getByRole("region",{name:"Connected Home"});
    const choose = home.getByRole("button",{name:"Open database reporting",exact:true});
    await choose.waitFor();
    assert.equal((await calls("workspace_open_database")).length, 0);
    const server = explorer.getByRole("button", {name:/Warehouse server.*MariaDB.*Connected/});
    await server.waitFor();
    assert.equal(await page.getByRole("button", {name:"Browse objects", exact:true}).count(), 0);
    assert.equal((await calls("mysql_catalog_objects")).length, 0);
    if (storage === "native") await page.evaluate(()=>{window.mysqlProfiles.catalogSize=166;});
    if (storage === "native") await choose.click();
    else await explorer.getByRole("button", {name:"reporting", exact:true}).click();
    await home.getByRole("button",{name:"Open data for activity",exact:true}).waitFor();
    assert.equal((await calls("workspace_open_database")).length, 1);
    await explorer.getByRole("button", {name:"activity", exact:true}).waitFor();
    if (storage === "native") {
      const scroller=page.locator(".window-explorer");
      const objects=page.locator('.explorer-object-rows[data-windowed="true"]');
      for (const last of ["fixture_024","fixture_049","fixture_074","fixture_099","fixture_124","fixture_149"]) {
        await scroller.evaluate(element=>element.scrollTo(0,element.scrollHeight));
        await page.waitForFunction(after=>window.mysqlProfiles.calls.some(call=>call.command==="mysql_catalog_objects" && call.args.after===after), last);
      }
      // The last page grows the virtual list beyond the previous scroll bottom.
      await explorer.getByRole("button",{name:"More objects",exact:true}).waitFor({state:"detached"});
      await scroller.evaluate(element=>element.scrollTo(0,element.scrollHeight));
      await explorer.getByRole("button",{name:"fixture_166",exact:true}).waitFor();
      assert.ok(await objects.locator("[data-object-row]").count()<80,"Explorer keeps the rendered catalog bounded");
      await explorer.getByRole("button",{name:"fixture_166",exact:true}).focus();
      await page.keyboard.press("Home");
      assert.ok(await explorer.getByRole("button",{name:"activity",exact:true}).evaluate(node=>document.activeElement===node));
      await page.keyboard.press("ArrowDown");
      assert.ok(await explorer.getByRole("button",{name:"fixture_001",exact:true}).evaluate(node=>document.activeElement===node));
      const search=explorer.getByRole("searchbox",{name:"Search tables and views"});
      await search.fill("fixture_166");
      await explorer.getByRole("button",{name:"fixture_166",exact:true}).waitFor();
      assert.equal(await explorer.getByRole("button",{name:"activity",exact:true}).count(),0);
      await search.clear();
      await explorer.getByRole("button",{name:"activity",exact:true}).waitFor();
    }
    await explorer.getByRole("button", {name:"Database catalog", exact:true}).click();
    await page.getByRole("heading", {name:"Database catalog", exact:true}).waitFor();
    assert.ok(await server.isVisible());
    if (storage === "native") {
      const strip=page.getByRole("tablist",{name:"Workspace documents"});
      const documentActions=page.getByRole("group",{name:"Document actions"});
      const catalog=strip.getByRole("tab",{name:/^Database catalog/});
      const before=(await calls("mysql_catalog_objects")).filter(call=>!call.args.purpose).length;
      await documentActions.getByRole("button",{name:"Close database catalog",exact:true}).click();
      await catalog.waitFor({state:"detached"});
      await explorer.getByRole("button",{name:"Database catalog",exact:true}).click();
      await catalog.waitFor();
      assert.equal((await calls("mysql_catalog_objects")).filter(call=>!call.args.purpose).length,before);
      const actions=explorer.getByRole("button",{name:"Actions for Warehouse server",exact:true});
      const receipt=page.getByRole("menuitem",{name:"Server connection",exact:true});
      await actions.click();await receipt.focus();await page.keyboard.press("Escape");
      await receipt.waitFor({state:"hidden"});assert.ok(await actions.evaluate(node=>node===document.activeElement));
      await actions.click();await receipt.click();await receipt.waitFor({state:"hidden"});
      await page.getByRole("heading",{name:"Server connection",exact:true}).waitFor();
      await documentActions.getByRole("button",{name:"Close connection details",exact:true}).click();
      await page.getByRole("heading",{name:"Database catalog",exact:true}).waitFor();
      assert.equal((await calls("workspace_close")).length,0);
      await explorer.getByRole("button",{name:"New SQL for selected database"}).click();
      const editor=page.getByRole("textbox",{name:"SQL editor Query 1",exact:true});
      const tab=strip.getByRole("tab",{name:/Query 1.*Warehouse server.*reporting/});
      await editor.press("F6");
      assert(await tab.evaluate(el=>el===document.activeElement));
      assert.equal(await page.getByRole("tabpanel",{name:/Query 1.*Warehouse server.*reporting/}).getAttribute("aria-labelledby"),await tab.getAttribute("id"));
      await tab.press("F6");
      assert(await editor.evaluate(el=>el===document.activeElement));
    }
    const entries = await calls("profile_credential");
    assert.equal(entries.length, 1);
    assert.equal(entries[0].args.fields.transport, "plain");
    for (const command of ["profile_test", "profile_save", "profile_connect"]) {
      const [attempt, ...extra] = await calls(command);
      assert.equal(extra.length, 0);
      assert.equal(attempt.workspace, "mysql-root");
      assert.equal(attempt.args.fields.storage, storage);
    }
    assert.ok((await calls("mysql_catalog_objects")).every(call => call.workspace === "mysql-child" && call.args.source.database === "reporting"));

    await page.evaluate(() => {
      Object.assign(window.mysqlProfiles, {closed:true, target:null, child:null});
      window.dispatchEvent(new Event("focus"));
    });
    const saved = explorer.getByRole("button", {name:"Connect to Warehouse server", exact:true});
    await saved.waitFor();
    assert.match(await saved.textContent(), /Connect/);
  } finally { await page.close(); }
}
