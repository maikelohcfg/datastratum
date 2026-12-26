import assert from "node:assert/strict";

const original = [111,108,100,0,255], proposal = [110,101,119,128,0];
const binaryKey = [...new TextEncoder().encode("ds:design:string:"),0,255];
const beforeHex = "6F 6C 64 00 FF", afterHex = "6E 65 77 80 00";

export function keyEditHost({engine,original,binaryKey,launcher}) {
  window.isTauri = true;
  const data = window.stringEdits = { calls:[],status:"applied",observation:"current",connected:true,code:null,command:null,
    original,readOnly:false,inspectMode:"ordinary",current:[...original] };
  const token = name => name + "-" + ++seq;
  const target = { connectionId:"commerce-key-profile",connectionRevision:4,sessionId:"key-session-1",engine,environmentLaunched:launcher,
    connectionName:"Commerce cache",environment:"development",host:"cache.example.test",port:6379,database:"1",keyUsername:"fixture_editor",schema:"",transaction:"Idle" };
  const fields = { name:target.connectionName,environment:target.environment,host:target.host,port:target.port,database:target.database,
    username:target.keyUsername,storage:"session",ssh:null,key:{engine:engine.startsWith("Valkey") ? "valkey" : "redis",ca:null} };
  let seq=0, page=null,capture=null;
  const reviews = new Map(), receipts = new Map();
  const keys = [binaryKey,[117,110,114,101,108,97,116,101,100],[108,105,115,116],[104,117,103,101],[]];
  const copy = structuredClone, value = v => ({kind:"value",value:v}), bytes = (b,more=false) => ({kind:"bytes",bytes:[...b],more});
  const err = (kind,code,message) => ({kind,code,message});
  function evidence(mode,actual) {
    const v = mode === "missing" ? null : mode === "list" ? null : mode === "huge" ? Array(4096).fill(97) : actual;
    return {keyType:value(mode === "missing" ? "none" : mode === "list" ? "list" : "string"),ttl:value(mode === "missing" ? "-2" : "-1"),
      value:mode === "denied" ? {kind:"error",code:"NOPERM"} : v ? bytes(v,mode === "huge") : {kind:"skipped"}};
  }
  function bindCapture(key,result) {
    const id = !data.readOnly && !data.captureError && result.keyType.value === "string" && result.value.kind === "bytes" && !result.value.more ? token("capture") : null;
    capture = id && {id,key:copy(key),sessionId:target.sessionId,original:copy(result.value.bytes)};
    return id;
  }
  const reopen = () => { target.sessionId=token("new-key-session"); page=null; capture=null; };
  data.replaceSession = () => { reopen(); window.dispatchEvent(new Event("focus")); };
  data.replaceRevision = () => { target.connectionRevision++; data.replaceSession(); };
  data.disconnect = () => { data.connected=false; window.dispatchEvent(new Event("focus")); };
  data.connect = () => { reopen(); data.connected=true; window.dispatchEvent(new Event("focus")); };
  window.__TAURI_INTERNALS__ = { async invoke(command,args={}) {
    data.calls.push({command,args:copy(args)});
    if (command === "workbench_context") return data.connected ? {state:"connected",target:copy(target)} : {state:"disconnected"};
    if (command === "shell_ready" || command === "profile_discard") return;
    if (command === "export_list") return [];
    if (command === "profiles_list") return [{id:target.connectionId,revision:target.connectionRevision,fields:copy(fields),credentialAttached:true}];
    if (command === "profile_open") return {draftId:token("draft"),profileId:target.connectionId,revision:target.connectionRevision,fields:copy(fields),
      vaultAvailable:true,credentialAttached:true,credentialSessionOverride:false,credentialPending:false,credentialOutcomeUnconfirmed:false,pinnedFingerprint:null};
    if (command === "profile_disconnect") { data.connected=false; page=null; capture=null; return; }
    if (command === "profile_connect") { data.connected=true; reopen(); return {state:"connected",target:copy(target)}; }
    if (!data.connected || args.sessionId !== target.sessionId) throw err("stale",null,"Different key session.");
    if (command === "key_reopen") { reopen(); return copy(target); }
    if (command === "key_scan_start" || command === "key_scan_next") {
      capture=null; page={...args,pageId:token("page"),batch:1,keys,end:"complete"}; return copy(page);
    }
    if (command === "key_inspect") {
      if (page?.pageId !== args.pageId || page.generation !== args.generation) throw err("stale",null,"Different scan page.");
      const mode = args.index === 2 ? "list" : args.index === 3 ? "huge" : data.inspectMode;
      const observation=evidence(mode,args.index === 0 ? data.current : args.index === 4 ? [] : [117]);
      return {...args,...observation,captureId:bindCapture(keys[args.index],observation),editDenied:data.readOnly,editCaptureError:data.captureError ?? null};
    }
    if (command === "key_edit_stage") {
      if (!capture || capture.id !== args.captureId || capture.sessionId !== args.sessionId) throw err("stale",null,"Capture expired.");
      const review = {reviewId:token("review"),captureId:capture.id,sessionId:target.sessionId,key:copy(capture.key),original:copy(capture.original),
        proposed:copy(args.proposed),target:copy(target),verifiedTls:true};
      reviews.set(review.reviewId,review);
      return data.badReview ? {...review,target:{...target,database:"9"}} : copy(review);
    }
    if (command === "key_edit_discard") { if (!receipts.has(args.reviewId)) reviews.delete(args.reviewId); return; }
    const r=reviews.get(args.reviewId);
    if (!r || r.target.connectionRevision !== target.connectionRevision) throw err("stale",null,"Unknown review.");
    if (command === "key_edit_status") {
      if (data.statusLost) throw Error("Native status response unavailable");
      return copy(receipts.get(r.reviewId) ?? null);
    }
    if (command === "key_edit_apply") {
      if (r.sessionId !== args.sessionId || receipts.has(r.reviewId)) throw err("stale",null,"Review no longer dispatchable.");
      if (data.pauseApply) { data.pauseApply=false; await new Promise(resolve => { data.releaseApply=resolve; }); }
      const receipt={reviewId:r.reviewId,sessionId:r.sessionId,status:data.status,
        code:data.status === "denied" ? "NOPERM" : data.code,command:data.status === "denied" ? "WATCH" : data.command};
      receipts.set(r.reviewId,copy(receipt)); capture=null;
      if (receipt.status === "applied") data.current=copy(r.proposed);
      if (data.replyLost) throw Error("Native response unavailable");
      return data.wrongReceipt ? {...receipt,sessionId:"different"} : copy(receipt);
    }
    if (command === "key_edit_verify" || command === "key_edit_refresh") {
      const verify=command === "key_edit_verify", mode=data.observation;
      if (mode === "different-server") throw err("read","IDENTITY_CHANGED","The server run ID changed. This read cannot verify the reviewed server.");
      if (mode === "refused") throw err("denied","NOPERM","MULTI returned NOPERM.");
      if (data.pauseObservation) { data.pauseObservation=false; await new Promise(resolve => { data.releaseObservation=resolve; }); }
      const exact = mode === "proposed" ? r.proposed : mode === "original" ? r.original : mode === "different" ? [254,0] : mode === "empty" ? [] : data.current;
      const observed=evidence(mode,exact), id=verify ? null : bindCapture(r.key,observed);
      return {reviewId:r.reviewId,sessionId:verify ? token("independent-read") : args.sessionId,key:data.wrongObservation ? [13] : copy(r.key),...observed,
        identity:r.target.engine.endsWith("(configured)") ? "configured_only" : "matched",captureId:id};
    }
    throw Error("Unexpected string edit IPC " + command);
  }};
}

async function editor(browser,origin,watch,engine="Redis 7.4.12",launcher=false) {
  const page=await browser.newPage({viewport:{width:1440,height:900}}); watch(page);
  await page.addInitScript(keyEditHost,{engine,original,binaryKey,launcher});
  await page.goto(origin);
  const button=name=>page.getByRole("button",{name,exact:true});
  const wait=async title=>page.getByRole("heading",{name:title,exact:true}).waitFor();
  const set=props=>page.evaluate(x=>Object.assign(window.stringEdits,x),props);
  const calls=name=>page.evaluate(n=>window.stringEdits.calls.filter(x=>x.command===n).map(x=>x.args),name);
  const row=i=>page.getByRole("option").nth(i);
  async function select(i=0) { await row(i).click(); await page.locator("#type-label").waitFor(); }
  async function enter(i=0) { await select(i); await button("Edit string…").click(); await wait("Edit string value"); }
  async function staged() { await page.getByLabel("Replacement bytes").fill(afterHex); await button("Stage change").click(); await button("Review change").waitFor(); }
  async function reviewed() { await enter(); await staged(); await button("Review change").click(); await wait("Review string change"); }
  async function applied(status,settings={}) { await set({status,...settings}); await reviewed(); await button("Apply change").click(); }
  async function finishDialog(title,action) {
    const d=page.getByRole("dialog",{name:title,exact:true}); await d.getByRole("button",{name:action,exact:true}).click(); await d.waitFor({state:"hidden"});
  }
  await button("Start scan").click(); await row(0).waitFor();
  return {page,button,wait,set,calls,row,select,enter,staged,reviewed,applied,finishDialog};
}

async function exactFlow(browser,origin,watch) {
  const {page,button,wait,set,calls,row,select,enter,finishDialog}=await editor(browser,origin,watch);
  try {
    await select(2); assert.ok(await button("Edit string…").isDisabled()); await page.getByText("Editing is available for existing string values.").waitFor();
    await select(3); assert.ok(await button("Edit string…").isDisabled()); await page.getByText("The original value exceeds the 4 KiB edit limit.").waitFor();
    await set({readOnly:true}); await select(); assert.ok(await button("Edit string…").isDisabled());
    await set({readOnly:false,captureError:"MULTI returned NOPERM."}); await select(4); await page.getByText("MULTI returned NOPERM.").waitFor();
    assert.ok(await button("Edit string…").isDisabled()); await set({captureError:null});
    await enter(); const text=page.getByLabel("Replacement bytes"),stage=button("Stage change"),format=page.getByRole("group",{name:"Input encoding"});
    assert.equal(await text.inputValue(),beforeHex); assert.ok(await text.evaluate(e=>e===document.activeElement)); assert.ok(await stage.isDisabled());
    await text.fill("0F F"); assert.ok(await stage.isDisabled()); await format.getByText("Base64").click(); assert.equal(await text.inputValue(),"0F F");
    await text.fill("00 80 FF"); await format.getByText("Base64").click(); assert.equal(await text.inputValue(),"AID/");
    await text.fill("Zh=="); assert.ok(await stage.isDisabled()); await page.getByText(/zero unused padding bits/).waitFor();
    await text.fill("Zg"); assert.ok(await stage.isDisabled()); await text.fill("Zg=="); await format.getByText("Hex").click(); assert.equal(await text.inputValue(),"66");
    await text.fill("FF".repeat(4097)); assert.ok(await stage.isDisabled()); await text.fill("FF".repeat(4096)); assert.ok(await stage.isEnabled());
    await text.fill(""); assert.ok(await stage.isDisabled()); const empty=page.getByRole("checkbox",{name:"Use empty string (0 bytes)"});
    await empty.check(); assert.ok(await stage.isEnabled()); await stage.click(); await button("Review change").click();
    await page.getByText("Empty string",{exact:true}).waitFor(); assert.deepEqual((await calls("key_edit_stage")).at(-1).proposed,[]);
    await page.keyboard.press("Escape"); await button("Review change").waitFor(); await button("Edit staged bytes").click();
    assert.ok(await empty.isChecked()); await empty.uncheck(); await text.fill(afterHex); await stage.click();
    await button("Review change").click(); const review=page.getByRole("region",{name:"Reviewed byte comparison"});
    await review.getByText(beforeHex,{exact:true}).waitFor(); await review.getByText(afterHex,{exact:true}).waitFor();
    await page.getByRole("group",{name:"Reviewed target · development · Commerce cache · DB 1 · ACL user fixture_editor · Key session key-session-1 · revision 4 · Redis 7.4.12 · reported",exact:true}).waitFor();
    await page.getByText("Key and endpoint details",{exact:true}).click(); await page.getByText("cache.example.test:6379",{exact:true}).first().waitFor();
    await page.getByText("Verified TLS endpoint",{exact:true}).waitFor(); await page.getByText("fixture_editor",{exact:true}).waitFor();
    await page.getByText("Key session key-session-1 · revision 4",{exact:true}).waitFor();
    assert.equal((await calls("key_edit_apply")).length,0);
    const args=(await calls("key_edit_stage")).at(-1);
    assert.deepEqual(Object.keys(args).sort(),["captureId","proposed","sessionId"]); assert.deepEqual(args.proposed,proposal);
    for(const [width,height] of [[1440,900],[1100,760],[980,700],[822,540],[760,500],[390,844],[390,700]]) {
      await page.setViewportSize({width,height});
      assert.ok(await page.evaluate(()=>{
        const footer=document.querySelector(".ks-actions").getBoundingClientRect(),apply=[...document.querySelectorAll(".ks-actions button")].at(-1).getBoundingClientRect();
        const pane=document.querySelector(".ks-pane"),cards=[...pane.querySelectorAll(".ks-comparison .ks-bytes")].map(x=>x.getBoundingClientRect());
        return document.documentElement.scrollWidth<=innerWidth+1 && pane.scrollWidth<=pane.clientWidth+1 && footer.bottom<=innerHeight && apply.width>0 &&
          apply.left>=0 && apply.right<=innerWidth && apply.top>=0 && apply.bottom<=footer.bottom && (innerWidth>740 || cards[0].bottom<=cards[1].top+1);
      }),"Review fits " + width + "×" + height);
    }
    await page.setViewportSize({width:1440,height:900});
    await row(1).click(); await finishDialog("Leave this key?","Keep editing"); await wait("Review string change");
    await button("Connection profile").click(); await finishDialog("Leave this key?","Keep editing"); assert.equal((await calls("profile_open")).length,0);
    await button("Discard change").click(); await finishDialog("Discard this change?","Keep change");
    await set({pauseApply:true}); await button("Apply change").click(); await page.waitForFunction(()=>!!window.stringEdits.releaseApply);
    assert.ok(await button("Applying…").isDisabled()); await row(1).click(); assert.equal(await page.getByRole("dialog").count(),0);
    await page.evaluate(()=>window.stringEdits.releaseApply()); await wait("String change applied"); assert.equal((await calls("key_edit_apply")).length,1);
    await set({current:[90,1]}); await button("Inspect again").click(); await wait("Key inspector"); assert.match(await page.locator("#bytes-panel").innerText(),/5A 01/);
    await button("Edit string…").click(); assert.equal(await text.inputValue(),"5A 01"); await button("Cancel").click(); await wait("Key inspector");
    await row(1).click(); await button("Edit string…").click(); await page.getByLabel("New value",{exact:true}).fill("55"); await stage.click(); await row(0).click(); await finishDialog("Leave this key?","Discard and leave");
    await page.waitForFunction(()=>document.querySelector("#key-name")?.textContent.includes("ds:design:string")); assert.ok((await calls("key_edit_discard")).length>=2);
    assert.equal((await calls("key_edit_apply")).length,1);
  } finally { await page.close(); }
}

async function outcomes(browser,origin,watch) {
  const test=await editor(browser,origin,watch,"Valkey 8.1.3",true);
  const {page,button,wait,set,calls,row,enter,reviewed,finishDialog}=test;
  try {
    const cases = [
      ["watched","String change conflicted","Key changed during WATCH",{}],
      ["missing","String change conflicted","Key no longer exists",{}],
      ["type_changed","String change conflicted","Native type changed",{}],
      ["denied","Write permission denied","WATCH denied · NOPERM",{}],
      ["rejected","String change rejected","SET rejected · ERR",{command:"SET",code:"ERR"}],
      ["rejected","String change rejected","Local activity journal unavailable",{command:null,code:"ACTIVITY_UNAVAILABLE"}],
    ];
    for(const [status,title,reason,info] of cases) {
      await test.applied(status,{code:null,command:null,...info}); await wait(title); await wait(reason);
      assert.equal(await button("Apply change").count(),0); assert.equal(await button("Verify in fresh session").count(),0);
      await button("Discard change").click(); await finishDialog("Discard this change?","Discard change");
    }
    await test.applied("conflict"); await wait("Original bytes changed"); await set({observation:"different"}); await button("Inspect again").click();
    await page.getByText("Differs from both values",{exact:true}).waitFor(); await button("Use fresh read for new edit").click();
    const text=page.getByLabel("Replacement bytes"); assert.equal(await text.inputValue(),afterHex); await page.getByText("FE 00",{exact:true}).waitFor();
    await button("Stage change").click(); await button("Review change").click(); await page.getByRole("region",{name:"Reviewed byte comparison"}).getByText("FE 00").waitFor();
    const previous=(await calls("key_edit_apply")).length; assert.equal(previous,cases.length+1); await set({status:"applied",replyLost:true,observation:"current"});
    await button("Apply change").click(); await wait("String change applied"); assert.equal((await calls("key_edit_apply")).length,previous+1);
    assert.deepEqual((await calls("key_edit_status")).at(-1),(await calls("key_edit_apply")).at(-1));
    const reads = (await calls("key_inspect")).length;
    await button("Inspect again").click();
    await button("Delete key…").waitFor();
    assert.ok(await button("Next key").isEnabled());
    assert.equal(await row(0).getAttribute("aria-selected"), "true");
    assert.equal((await calls("key_inspect")).length, reads);
    assert.equal((await calls("key_edit_apply")).length, previous + 1);
    await set({current:original,replyLost:false}); await reviewed();
    await page.evaluate(()=>window.stringEdits.replaceSession()); await wait("Editing session ended"); assert.equal(await button("Apply change").count(),0);
    await button("Reinspect in new session").click(); await button("Use fresh read for new edit").click(); await wait("Edit string value");
    assert.equal(await text.inputValue(),afterHex); await button("Stage change").click(); await button("Review change").click();
    const newReview=(await calls("key_edit_stage")).at(-1); assert.notEqual(newReview.sessionId,"key-session-1"); await button("Apply change").click(); await wait("String change applied");
    assert.equal((await calls("key_edit_apply")).at(-1).sessionId,newReview.sessionId);
    await button("Start scan").click(); await row(0).waitFor(); await set({current:original}); await enter();
    await page.getByRole("group",{name:"Input encoding"}).getByText("Base64").click();
    await text.fill("hm"); await page.evaluate(()=>window.stringEdits.replaceSession()); await wait("Editing session ended");
    await button("Reinspect in new session").click(); await button("Start scan").click(); await enter();
    assert.equal(await text.inputValue(),"hm"); assert.ok(await button("Stage change").isDisabled());
    await page.keyboard.press("Escape"); await enter(); await set({badReview:true}); await text.fill(afterHex); await button("Stage change").click();
    await wait("Change could not be staged"); assert.equal(await button("Review change").count(),0);
  } finally { await page.close(); }
}

async function lostSessionReceipt(browser,origin,watch) {
  const test=await editor(browser,origin,watch);
  const {page,button,wait,set,calls}=test;
  try {
    await test.applied("session_lost",{wrongReceipt:true}); await wait("Editing session ended");
    await wait("Change was not sent"); assert.equal(await button("Verify in fresh session").count(),0);
    const issued=(await calls("key_edit_apply"))[0]; assert.deepEqual((await calls("key_edit_status"))[0],issued);
    await set({observation:"different"}); await button("Reinspect in new session").click(); await button("Use fresh read for new edit").click();
    assert.equal((await calls("key_reopen")).length,1); assert.equal((await calls("key_edit_apply")).length,1);
    const refreshed=(await calls("key_edit_refresh"))[0]; assert.equal(refreshed.reviewId,issued.reviewId); assert.notEqual(refreshed.sessionId,issued.sessionId);
    assert.equal(await page.getByLabel("Replacement bytes").inputValue(),afterHex);
    await button("Stage change").click(); await button("Review change").click(); await wait("Review string change"); await set({status:"applied",wrongReceipt:false});
    await button("Apply change").click(); await wait("String change applied");
    const sent=(await calls("key_edit_apply")).at(-1); assert.equal(sent.sessionId,refreshed.sessionId); assert.notEqual(sent.reviewId,issued.reviewId);
  } finally { await page.close(); }
}

async function unknown(browser,origin,watch,configured) {
  const test=await editor(browser,origin,watch,configured ? "Valkey (configured)" : "Redis 7.4.12");
  const {page,button,wait,set,calls,row,select}=test;
  try {
    await test.applied("unknown",{replyLost:true,statusLost:configured}); await wait("Write outcome unknown"); assert.equal(await button("Apply change").count(),0);
    if (configured) await wait("Native receipt unavailable"); else await wait("EXEC acknowledgement unavailable");
    const originalReview=(await calls("key_edit_apply"))[0]; assert.deepEqual((await calls("key_edit_status"))[0],originalReview);
    await set({statusLost:false,observation:"different-server"}); await button("Verify in fresh session").click(); await wait("Server identity changed");
    await wait("EXEC acknowledgement unavailable");
    await set({observation:"refused"}); await button("Verify in fresh session").click(); await wait("Verification denied · NOPERM");
    await set({observation:"proposed",wrongObservation:true}); await button("Verify in fresh session").click(); await wait("Verification unavailable");
    assert.equal(await page.getByRole("region",{name:"Fresh key observation"}).count(),0);
    await button("Open new session").click(); await button("Start scan").click();
    await select(); assert.ok(await button("Edit string…").isDisabled());
    await page.getByText("Verify the earlier uncertain change in a fresh session before editing this key again.").waitFor();
    await button("Outcome unknown").click();
    await set({wrongObservation:false});
    for(const [mode,label] of [["proposed","Matches proposed bytes"],["original","Matches captured bytes"],["different","Differs from both values"],
      ["empty","Differs from both values"],["missing","Key observed missing"],["list","Observed type · list"],["huge","Value exceeds 4 KiB"],["denied","Verification denied · NOPERM"]]) {
      await set({observation:mode}); await page.getByRole("button",{name:/^Verify (again )?in fresh session$/}).click();
      const fresh=page.getByRole("region",{name:"Fresh key observation"});
      await fresh.getByText(new RegExp(label)).first().waitFor(); await wait("Write outcome unknown");
      assert.equal(await button("Use fresh read for new edit").count(),0); assert.equal(await button("Apply change").count(),0);
      if (configured) await fresh.getByText("Original server identity unavailable",{exact:true}).waitFor();
      if (mode==="empty") assert.equal(await page.locator("#key-edit-observed-bytes").textContent(),"Empty string");
      if (mode==="proposed") assert.equal(await page.locator("#key-edit-observed-bytes").textContent(),afterHex);
    }
    // Deliberately disconnect through the saved profile, then reopen the same revision from the disconnected desktop.
    await button("Connection profile").click(); const sheet=page.getByRole("dialog").first();
    await sheet.getByRole("button",{name:"Disconnect",exact:true}).click();
    await page.waitForFunction(()=>!window.stringEdits.connected); await sheet.getByRole("button",{name:"Connect",exact:true}).click();
    await sheet.waitFor({state:"hidden"}); await wait("Write outcome unknown");
    await button("Start scan").click(); await select(0); assert.ok(await button("Edit string…").isEnabled());
    await select(1); await page.locator("#key-name").getByText("unrelated",{exact:true}).waitFor();
    assert.ok(await button("Edit string…").isEnabled()); await button("Outcome unknown").click(); await wait("Write outcome unknown");
    await set({observation:"original"}); await page.getByRole("button",{name:/^Verify (again )?in fresh session$/}).click();
    await page.getByText("Matches captured bytes · Original outcome unknown",{exact:true}).waitFor();
    const verified=(await calls("key_edit_verify")).at(-1); assert.notEqual(verified.sessionId,originalReview.sessionId);
    assert.equal(verified.reviewId,originalReview.reviewId); assert.equal((await calls("key_edit_apply")).length,1);
    // An old receipt cannot attach to a changed saved connection revision, even if a delayed read returns identical bytes.
    await set({pauseObservation:true}); await button("Verify again in fresh session").click();
    await page.waitForFunction(()=>!!window.stringEdits.releaseObservation);
    await page.evaluate(()=>window.stringEdits.replaceRevision()); await button("Start scan").waitFor();
    await page.evaluate(()=>window.stringEdits.releaseObservation()); assert.equal(await button("Outcome unknown").count(),0);
    await button("Start scan").click(); await row(0).click(); await page.locator("#key-name").waitFor();
    assert.equal(await page.locator("#key-edit-disposition").count(),0);
  } finally { await page.close(); }
}

export async function verifyKeyEditing(browser,origin,watch) {
  await exactFlow(browser,origin,watch);
  await outcomes(browser,origin,watch);
  await lostSessionReceipt(browser,origin,watch);
  await unknown(browser,origin,watch,false);
  await unknown(browser,origin,watch,true);
  console.log("Redis and Valkey string editing passed · exact binary input, guarded receipts, conflict recovery, independent verification, session changes and seven responsive layouts");
}
