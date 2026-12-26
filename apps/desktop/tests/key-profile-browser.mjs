import assert from "node:assert/strict";

// Native-shaped settings and receipts. No password or CA path crosses this test bridge.
export function keyProfileHost() {
  window.isTauri = true;
  const f = window.keyProfiles = { calls: [], mode: "ok", choice: "device", vault: true, target: null };
  const saved = new Map(), drafts = new Map(), copy = structuredClone;
  const family = engine => engine === "redis" ? "Redis" : "Valkey";
  const versions = { redis: "7.4.12", valkey: "8.1.3" };
  const scope = p => JSON.stringify([p.key.engine, p.host.toLowerCase(), p.port, p.username, p.key.ca?.sha256, p.storage]);
  const ca = { name: "commerce-dev-ca.pem", sha256: "1234abcd".repeat(8) };
  let seq = 0;
  f.expire = id => { const item = saved.get(id); item.revision++; item.fields.database = "4"; item.binding = null; };
  function check(fields) {
    const identity = { engine: fields.key.engine, version: f.mode === "limited" ? null : versions[fields.key.engine] };
    const failed = { wrong: ["error", "Configured engine mismatch."], select: ["error", "SELECT permission denied (NOPERM)."],
      range: ["error", "Logical database rejected (ERR)."], tls: ["tls_error", "TLS verification failed."],
      auth: ["auth_error", "ACL authentication rejected (WRONGPASS)."], noauth: ["auth_error", "ACL authentication rejected (NOAUTH)."] }[f.mode];
    const db = fields.database === "0" ? "DB 0 used the fresh connection default." : "SELECT " + fields.database + " succeeded.";
    const identityMessage = f.mode === "limited" ? "INFO returned NOPERM. Only the configured engine is known." : "Verified TLS and ACL authentication succeeded.";
    return { status: failed?.[0] ?? "ok", message: failed?.[1] ?? db + " " + identityMessage + " The temporary connection closed.",
      keyIdentity: failed ? null : f.mode === "bad-identity" ? { engine: identity.engine === "redis" ? "valkey" : "redis", version: "1.0" } : identity,
      sqlstate: null, presentedFingerprint: null, pinnedFingerprint: null };
  }
  function publicDraft(d) {
    const { binding, ...result } = d;
    return copy({ ...result, credentialAttached: binding === scope(d.fields) });
  }
  window.__TAURI_INTERNALS__ = { async invoke(command, args = {}) {
    f.calls.push({ command, args: copy(args) });
    if (command === "export_list") return [];
    if (command === "shell_ready") return;
    if (command === "workbench_context") return f.target ? { state: "connected", target: copy(f.target) } : { state: "disconnected" };
    if (command === "profiles_list") return Array.from(saved.values(), s => ({ id:s.profileId, revision:s.revision, fields:copy(s.fields), credentialAttached:!!s.binding }));
    if (command === "key_scan_start" && args.sessionId === f.target?.sessionId) return {
      ...args, pageId: "opaque-" + ++seq, batch: 1, keys: [[97,0,255]], end: "complete",
    };
    if (command === "profile_disconnect") {
      if (!f.target || args.sessionId !== f.target.sessionId || args.profileId !== f.target.connectionId) throw "Different session";
      f.target = null; return;
    }
    if (command === "profile_open") {
      const existing = saved.get(args.profileId), engine = existing?.fields.key.engine ?? args.engine;
      if (!["redis","valkey"].includes(engine)) throw "Choose a key profile";
      const d = { draftId: "draft-" + ++seq, profileId: args.profileId, revision: existing?.revision ?? 0, binding: existing?.binding ?? null,
        fields: existing ? copy(existing.fields) : { name:"", environment:"development", host:"", port:6379, database:"0", username:"", storage:"native", ssh:null, key:{engine,ca:null} },
        vaultAvailable:f.vault, credentialSessionOverride:false, credentialPending:false, credentialOutcomeUnconfirmed:false, pinnedFingerprint:null };
      drafts.set(d.draftId,d); return publicDraft(d);
    }
    if (command === "profile_discard") { drafts.delete(args.draftId); return; }
    const d = drafts.get(args.draftId), p = copy(args.fields);
    if (!d || d.fields.key.engine !== p?.key?.engine || p.mongo || p.ssh) throw "Incorrect native draft";
    if (d.profileId && saved.get(d.profileId)?.revision !== d.revision) throw "This profile changed. Reopen it before continuing.";
    if (f.target && f.target.connectionId === d.profileId) throw "Disconnect the active profile first";
    if (command === "profile_select_ca") {
      if (!f.cancelPicker) p.key.ca = ca;
      d.fields = p;
      if (d.binding && scope(p) !== d.binding) { d.binding = null; d.credentialPending = false; }
      return publicDraft(d);
    }
    if (command === "profile_credential") {
      d.fields = p;
      if (f.choice === "cancel") return publicDraft(d);
      if (f.choice === "session") d.fields.storage = "session";
      d.binding = scope(d.fields); d.credentialPending = true; return publicDraft(d);
    }
    if (command === "profile_save") {
      d.fields = p; d.profileId ??= "saved-" + ++seq; d.revision++; d.credentialPending = false;
      if (scope(p) !== d.binding) d.binding = null;
      saved.set(d.profileId,copy(d));
      const reply = publicDraft(d);
      if (f.mismatchedSave) reply.fields.port++;
      if (f.pendingSave) reply.credentialOutcomeUnconfirmed = true;
      return reply;
    }
    if (d.binding !== scope(p)) throw "No native credential for this target";
    const result = check(p);
    if (command === "profile_test") {
      if (f.pause) { f.pause = false; await new Promise(resolve => { f.release = resolve; }); }
      return result;
    }
    if (command === "profile_connect") {
      if (f.target) throw "A session is already active";
      if (result.status !== "ok") throw result.message;
      const e = p.key.engine, identity = result.keyIdentity;
      const target = { connectionId:d.profileId, connectionRevision:d.revision, sessionId:"keys-" + ++seq, environmentLaunched:false,
        connectionName:p.name, engine:family(e) + " " + (identity.version ?? "(configured)"), keyUsername:p.username,
        database:p.database, schema:"", environment:p.environment[0].toUpperCase()+p.environment.slice(1), host:p.host, port:p.port, transaction:"Idle" };
      if (f.wrongConnect) return { state:"connected", target:{ ...target, database:"2147483647" } };
      f.target = target;
      if (f.lostConnect) { f.lostConnect = false; throw "The native reply was interrupted."; }
      return { state:"connected", target:copy(target) };
    }
    throw "Unexpected native command " + command;
  } };
}

async function verifyQuickProfile(browser, origin, watch) {
  for (const scenario of ["success", "mismatchedSave", "pendingSave"]) {
    const page = await browser.newPage({viewport: {width:760,height:500}}); watch(page);
    try {
      await page.addInitScript(keyProfileHost);
      await page.goto(origin);
      const button = name => page.getByRole("button", {name, exact:true});
      const host = page.locator("#db-host"), name = page.locator("#profile-name");
      const commands = () => page.evaluate(() => window.keyProfiles.calls.map(c => c.command));
      await button("New connection").click();
      await page.locator("#redis-engine").click();
      await host.waitFor();
      const paste = text => host.evaluate((node,value) => {
        node.select();
        const clipboardData = new DataTransfer();
        clipboardData.setData("text/plain",value);
        return !node.dispatchEvent(new ClipboardEvent("paste",{clipboardData,bubbles:true,cancelable:true}));
      }, text);
      assert(await paste("redis://example.test:6379/0"));
      assert.equal(await host.inputValue(),"");
      assert(await paste("cache.example.test:6389"));
      assert.equal(await host.inputValue(),"cache.example.test");
      assert.equal(await page.locator("#db-port").inputValue(),"6389");
      assert.equal(await name.inputValue(),"cache.example.test");
      await name.fill("My cache");
      await host.fill("other.example.test");
      assert.equal(await name.inputValue(),"My cache");
      await button("Save and connect").click();
      await page.getByText("Credential required",{exact:true}).waitFor();
      assert(!(await commands()).some(cmd => /^profile_(credential|connect|save)$/.test(cmd)));
      await page.locator("#key-native-entry").click();
      await page.getByText("Credential ready for this draft",{exact:true}).waitFor();
      await page.evaluate(key => {window.keyProfiles[key] = true;}, scenario);
      await button("Save and connect").press("Enter");
      if (scenario === "success") {
        await button("Start scan").waitFor();
        assert.deepEqual((await commands()).filter(cmd => /^profile_(credential|test|connect|save)$/.test(cmd)),
          ["profile_credential","profile_save","profile_connect"]);
        assert(!(await commands()).includes("key_scan_start"));
      } else {
        await page.getByText(scenario === "pendingSave" ? "Credential outcome unconfirmed" : "Save result unavailable",{exact:true}).waitFor();
        assert(!(await commands()).includes("profile_connect"));
      }
    } finally { await page.close(); }
  }
}

export async function verifyKeyProfiles(browser, origin, watch) {
  await verifyQuickProfile(browser, origin, watch);
  const page = await browser.newPage({ viewport:{ width:1440, height:900 } }); watch(page);
  try {
    await page.addInitScript(keyProfileHost); await page.goto(origin);
    const sheet = page.locator(".profile-sheet"), act = name => sheet.getByRole("button", { name, exact:true });
    const button = name => page.getByRole("button", { name, exact:true }), field = name => sheet.getByLabel(name,{exact:true});
    const host = field("Database host"), db = field("Logical database"), user = field("ACL user"), name = field("Profile name");
    const profile = sheet.getByRole("tab", { name:"Profile",exact:true }), trust = sheet.getByRole("tab", { name:"Transport & trust" });
    const note = expected => sheet.locator(".profile-feedback").getByText(expected,{exact:true}).waitFor();
    const see = (id, text) => page.waitForFunction(([id, text]) => document.getElementById(id)?.textContent === text, [id,text]);
    const setup = options => page.evaluate(options => Object.assign(window.keyProfiles, options), options);
    const count = command => page.evaluate(c => window.keyProfiles.calls.filter(x => x.command === c).length, command);
    const test = act("Test connection"), connect = act("Connect"), save = act("Save profile"), entry = sheet.locator("#key-native-entry");
    const create = async engine => { await button("New connection").click(); await act(engine).click(); await name.waitFor(); };
    const attach = async () => { await entry.click(); await sheet.getByText("Credential ready for this draft",{exact:true}).waitFor(); };
    const close = async () => { await act("Close connection setup").click(); await sheet.waitFor({state:"hidden"}); };

    await button("New connection").click();
    for (const engine of ["PostgreSQL","MongoDB","Redis","Valkey"]) await act(engine).waitFor();
    assert.equal(await count("profile_open"),0); await act("Redis").click();
    await name.waitFor(); assert.equal(await host.evaluate(n => n === document.activeElement),true);
    assert.equal(await user.inputValue(),"default");
    assert.equal(await db.inputValue(),"0"); assert.equal(await field("Port").inputValue(),"6379");
    await name.fill("Discard"); await act("Change engine").click();
    const discard = page.getByRole("dialog",{name:"Discard profile changes?"});
    await discard.getByRole("button",{name:"Discard changes"}).click(); await act("Redis").click();
    await name.fill("Commerce cache"); await host.fill("cache.example.test"); await user.fill("ds_cache_reader");
    await sheet.getByText("DB 0 is the default on a fresh connection.").waitFor();
    for (const invalid of ["2147483648","-1","3.5","1e2"]) {
      await db.fill(invalid); await test.click(); await sheet.getByText("Enter a decimal database index between 0 and 2147483647.").waitFor();
      assert.equal(await db.getAttribute("aria-invalid"),"true"); assert.equal(await count("profile_test"),0);
    }
    await db.fill("0000"); await test.click(); await note("Credential required"); assert.equal(await db.inputValue(),"0");
    assert.equal(await db.getAttribute("aria-describedby"),"db-help"); assert.equal(await count("profile_test"),0);
    await profile.press("ArrowRight"); await trust.waitFor(); await sheet.getByText("Public certificate authorities",{exact:true}).waitFor();
    assert.equal(await sheet.getByRole("checkbox").count(),1); assert.equal(await sheet.getByLabel("Use bastion").isChecked(),false); assert.equal(await sheet.locator('input[type="password"],input[type="file"]').count(),0);
    await act("Choose CA file…").click(); await sheet.getByText("commerce-dev-ca.pem",{exact:true}).waitFor();
    await sheet.getByText("Certificate authority details").click(); await see("ca-fingerprint","1234abcd".repeat(8));
    await setup({cancelPicker:true}); await act("Choose CA file…").click(); await see("ca-fingerprint","1234abcd".repeat(8));
    await trust.press("Home"); await entry.waitFor(); await attach();
    await test.click(); await note("Test passed · Redis 7.4.12"); await see("summary-identity","Redis 7.4.12 · reported");
    const initialEntries = await count("profile_credential");
    await db.fill("1"); await test.click(); await note("Test passed · Redis 7.4.12");
    assert.equal(await count("profile_credential"), initialEntries);
    await db.fill("0"); await test.click(); await note("Test passed · Redis 7.4.12");
    await field("Environment").selectOption("staging"); await see("summary-identity","Redis 7.4.12 · reported");
    await test.click(); await note("Test passed · Redis 7.4.12");
    for (const [width,height] of [[1440,900],[1100,760],[760,500],[680,500],[390,844],[390,700]]) {
      await page.setViewportSize({width,height}); assert.ok(await sheet.evaluate(el => {
        const body = el.querySelector(".sheet-body"), foot = el.querySelector(".sheet-foot").getBoundingClientRect();
        return el.scrollWidth <= el.clientWidth + 1 && body.scrollWidth <= body.clientWidth + 1 && foot.bottom <= innerHeight && foot.top >= 0 &&
          (innerWidth > 680 || el.querySelector(".summary").getBoundingClientRect().top >= el.querySelector(".main-panel").getBoundingClientRect().bottom - 1);
      }),"Key profile fits at " + width);
    }
    await page.setViewportSize({width:1440,height:900});
    await save.click(); await note("Profile saved"); assert.equal(await count("profile_connect"),0); assert.equal(await count("key_scan_start"),0);
    assert.equal(await act("Change engine").count(),0);
    await trust.click(); await act("Use public certificate authorities").click(); await see("summary-identity","Not checked");
    await profile.click(); await sheet.getByText("Entry needed for this target").waitFor(); await test.click(); await note("Credential required");
    await act("Close connection setup").click(); await discard.getByRole("button",{name:"Keep editing"}).click();
    await act("Close connection setup").click(); await discard.getByRole("button",{name:"Discard changes"}).click(); await sheet.waitFor({state:"hidden"});
    await button("Open profile Commerce cache").click();
    const modes = [["wrong","Server engine does not match","Review endpoint","db-host"], ["select","Database selection denied · NOPERM","Review database","db-name"],
      ["range","Database index rejected · ERR","Review database","db-name"], ["tls","TLS verification failed","Review trust","tab-trust"],
      ["noauth","ACL authentication rejected · NOAUTH",null,null], ["auth","ACL authentication rejected · WRONGPASS",null,null]];
    for (const [mode,title,action,focus] of modes) {
      await setup({mode}); await test.click(); await note(title); await see("summary-identity",mode==="wrong" ? "Different engine reported" : "Not checked");
      const prev=await count("profile_connect"); await connect.click(); await note(title); assert.equal(await count("profile_connect"),prev+1);
      if (action) { await act(action).click(); await page.waitForFunction(id => document.activeElement.id === id,focus); await profile.click(); }
    }
    await setup({mode:"bad-identity"}); await test.click(); await note("Server identity unavailable"); await see("summary-identity","Not checked");
    await setup({mode:"ok",wrongConnect:true}); await connect.click(); await note("Session not confirmed"); assert.equal(await page.locator(".kb-shell").count(),0);
    await setup({wrongConnect:false}); await connect.click(); await sheet.waitFor({state:"hidden"}); await see("cursor-label","Ready to scan");
    await see("key-server-identity","Redis 7.4.12 · reported"); await see("key-acl-user","ds_cache_reader"); await see("key-profile-revision","1");
    assert.equal(await count("key_scan_start"),0); assert.equal(await count("key_inspect"),0);
    await button("Connection profile").click(); await sheet.getByText("DB 0 · revision 1. Disconnect to edit this profile.").waitFor();
    assert.ok(await host.isDisabled()); assert.ok(await entry.isDisabled()); assert.ok(await test.isDisabled()); await close();
    await button("Start scan").click(); await see("batch-label","Batch 1 · Server return order");
    const redisTarget=await page.evaluate(() => window.keyProfiles.target);
    await setup({vault:false,choice:"session",mode:"limited"}); await create("Valkey"); await name.fill("Valkey queue"); await host.fill("queue.example.test");
    await db.fill("0003"); await user.fill("queue_reader"); await attach();
    await setup({pause:true}); await test.click(); await page.waitForFunction(() => !!window.keyProfiles.release);
    assert.ok(await db.isDisabled()); await page.evaluate(() => window.keyProfiles.release()); await note("Test passed · Configured engine only");
    await see("summary-identity","Configured only · INFO denied"); await sheet.getByText("SELECT 3 succeeded. INFO returned NOPERM. Only the configured engine is known. The temporary connection closed.").waitFor();
    await sheet.getByText("Commerce cache · DB 0 · revision 1. Disconnect that session before connecting here.").waitFor();
    await save.click(); await note("Profile saved"); assert.ok(await connect.isDisabled());
    assert.deepEqual(await page.evaluate(() => window.keyProfiles.target),redisTarget); assert.equal(await count("key_scan_start"),1);
    await close(); await see("batch-label","Batch 1 · Server return order");
    await button("Connection profile").click(); await act("Disconnect").click(); await connect.waitFor(); assert.ok(await host.isEditable()); await close();
    await button("Open profile Valkey queue").click(); await setup({lostConnect:true});
    const connectAttempts = await count("profile_connect");
    await connect.click(); await sheet.waitFor({state:"hidden"}); await see("key-server-identity","Configured only · INFO denied");
    assert.equal(await count("profile_connect"),connectAttempts + 1);
    await see("key-acl-user","queue_reader"); await see("cursor-label","Ready to scan"); assert.equal(await count("key_scan_start"),1);
    await button("Connection profile").click(); await see("summary-identity","Configured only · INFO denied");
    await act("Disconnect").click(); await connect.waitFor(); await close();
    await setup({vault:true}); await button("Open profile Commerce cache").click(); await name.waitFor();
    await page.evaluate(id => window.keyProfiles.expire(id),redisTarget.connectionId); await test.click(); await note("Profile revision changed");
    assert.ok(await test.isDisabled()); assert.ok(await connect.isDisabled()); await act("Reload revision").click();
    await page.getByRole("dialog",{name:"Reload saved revision?"}).getByRole("button",{name:"Reload revision"}).click();
    await sheet.getByText("Profile revision 2",{exact:true}).waitFor(); assert.equal(await db.inputValue(),"4"); await see("summary-identity","Not checked");
    await sheet.getByText("No credential attached",{exact:true}).waitFor();
    assert.ok(await page.evaluate(() => window.keyProfiles.calls.filter(c => c.args.fields).every(c => !Object.keys(c.args.fields).some(k => /password|path|pem/i.test(k)))));
    console.log("Redis and Valkey saved profiles passed · native trust and credentials, database selection, independent receipts, pinned targets, stale revisions and six responsive layouts");
  } finally { await page.close(); }
}
