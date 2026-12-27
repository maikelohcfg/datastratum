import assert from "node:assert/strict";
import { assertVisibleRows } from "./compact-grid-browser.mjs";

export function hashHost({engine,shared,launcher,windowed}) {
  window.isTauri=true;
  const data=window.hashFixture={calls:[],scanMode:"ordinary",readMode:"ordinary",shared,pausedRead:false,pausedScan:false};
  const t={connectionId:"saved-cache",connectionRevision:7,sessionId:"hash-session-1",engine,environmentLaunched:launcher,
    connectionName:"Commerce cache",environment:"development",host:"cache.example.test",port:6379,database:"1",keyUsername:"ds_field_reader",schema:"",transaction:"Idle"};
  const b=s=>[...new TextEncoder().encode(s)], hashKey=[...b("ds:design:hash:"),0,255], sku=[...b("sku:"),0,255], binary=[0,255,65,13,10];
  const keys=[hashKey,b("other"),b("second hash"),[]], fields=[b("large"),sku,[],[92,90],b("text")], str=value=>({kind:"value",value});
  const copy=structuredClone, err=(kind,code,message)=>({kind,code,message});
  let seq=0,rootPage=null,capture=null,stringCapture=null,pin=null,prior=null,page=null,sessionEnded=false,gridReview=null;
  const token=name=>name+"-"+(++seq);
  function newSession() { prior=pin && copy(pin); pin=null; capture=null; stringCapture=null; page=null; rootPage=null; sessionEnded=false; t.sessionId=token("fresh-session"); }
  data.replaceSession=()=>{newSession();window.dispatchEvent(new Event("focus"));};
  data.replaceRevision=()=>{t.connectionRevision++;data.replaceSession();};
  data.breakSession=()=>{sessionEnded=true;};
  function replySource(key) { return {hashId:token("hash"),key:copy(key),target:copy(t),verifiedTls:true,dedicatedReads:!shared}; }
  async function hold(name) { if(data["pause"+name]) {data["pause"+name]=false;await new Promise(resolve=>{ data["release"+name]=resolve; });} }
  window.__TAURI_INTERNALS__={async invoke(command,args={}) {
    data.calls.push({command,args:copy(args)});
    if(windowed && command==="workspaces_list") return {keys:["cache"],limit:32};
    if(command==="workbench_context") return {state:"connected",target:copy(t)};
    if(command==="profiles_list" || command==="export_list") return [];
    if(command==="shell_ready") return;
    if(args.sessionId!==t.sessionId) throw err("stale",null,"This session is no longer current.");
    if(command==="key_reopen") { newSession();return copy(t); }
    if(sessionEnded) throw err("session_ended",null,"The key session ended.");
    if(command==="key_scan_start") {
      capture=null;stringCapture=null;rootPage={...args,pageId:token("root"),batch:1,keys:copy(keys),end:"complete"};return copy(rootPage);
    }
    if(command==="key_inspect") {
      if(!rootPage || args.pageId!==rootPage.pageId) throw err("stale",null,"This key batch is no longer current.");
      const hash=args.index!==1;
      capture=hash ? {id:token("capture"),key:copy(keys[args.index])} : null;
      stringCapture=hash ? null : {id:token("string-capture"),key:copy(keys[args.index])};
      return {...args,hashCaptureId:capture?.id ?? null,captureId:stringCapture?.id ?? null,editDenied:false,keyType:str(hash ? "hash" : "string"),ttl:str("-1"),
        value:hash ? {kind:"skipped"} : {kind:"bytes",more:false,bytes:[49]}};
    }
    if(command==="key_edit_stage" && stringCapture?.id===args.captureId) return {reviewId:token("string-review"),captureId:stringCapture.id,
      sessionId:t.sessionId,key:copy(stringCapture.key),original:[49],proposed:copy(args.proposed),target:copy(t),verifiedTls:true};
    if(command==="key_edit_discard") return;
    if(command==="key_grid_stage") {
      const change=args.change;
      if(!pin || !page || change.hashId!==pin.hashId || change.pageId!==page.pageId || change.kind!=="edit_hash") throw Error("Invalid hash review request");
      gridReview={reviewId:token("field-review"),target:copy(t),items:change.fields.map(({index,value})=>({
        key:copy(pin.key),field:copy(page.fields[index]),original:copy(binary),proposed:copy(value),nativeType:"hash",expiresAt:null,
      }))};
      return copy(gridReview);
    }
    if(command==="key_grid_apply" && gridReview?.reviewId===args.reviewId) throw Error("Lost apply reply");
    if(command==="key_grid_receipt" && gridReview?.reviewId===args.reviewId) {
      if(!data.receiptRequested) { data.receiptRequested=true; throw Error("Receipt temporarily unavailable"); }
      return {reviewId:args.reviewId,status:"applied",affected:1,code:null};
    }
    if(command==="key_grid_discard" && gridReview?.reviewId===args.reviewId) { gridReview=null;return; }
    if(command==="key_hash_open" || command==="key_hash_resume") {
      const resume=command==="key_hash_resume", src=resume ? prior : capture;
      if(!src || (resume ? src.hashId!==args.hashId : src.id!==args.captureId)) throw err("stale",null,"No matching source pin.");
      const response=replySource(src.key); pin=copy(response);page=null;
      await hold("Open");
      return data.wrongSource ? {...response,key:[43]} : response;
    }
    if(!pin || args.hashId!==pin.hashId) throw err("stale",null,"This hash is no longer current.");
    if(command==="key_hash_start" || command==="key_hash_next") {
      const next=command==="key_hash_next";
      if(next && (!page || args.pageId!==page.pageId || args.generation!==page.generation || page.end!=="more")) throw err("stale",null,"This field batch is no longer current.");
      const mode=data.scanMode,batch=next ? page.batch+1 : 1;
      if(mode==="identity"){sessionEnded=true;throw err("session_ended","IDENTITY_CHANGED","The field scan reached a different server run ID.");}
      if(["ERR","NOPERM","WRONGTYPE","LOADING"].includes(mode)) {page=null;throw err(mode==="NOPERM" ? "denied" : "read",mode,"HSCAN returned "+mode+".");}
      let returned=batch===1 ? fields : batch===2 ? [] : [sku,sku,fields[3]],end=batch<3 ? "more" : "complete";
      if(mode==="complete-empty"){returned=[];end="complete";}
      if(mode==="key_limit"){returned=[sku,[]];end=mode;}
      if(mode==="byte_limit"){returned=Array.from({length:32},()=>Array(4096).fill(92));end=mode;}
      if(mode==="entry_limit"){returned=Array.from({length:256},(_,i)=>[i]);end=mode;}
      if(pin.key.length===0 || pin.key[0]===115){returned=[b("alternate")];end="complete";}
      sessionEnded=shared && ["key_limit","entry_limit","byte_limit"].includes(end);
      page={...args,batch,pageId:token("fields"),fields:copy(returned),end,sessionEnded};
      const response=copy(page); await hold("Scan");
      if(mode==="bad-page") response.hashId="wrong-source";
      if(mode==="bad-bounds") response.fields=[Array(4097).fill(97)];
      return response;
    }
    if(command==="key_hash_read") {
      if(!page || page.pageId!==args.pageId || !page.fields[args.index]) throw err("stale",null,"This field is no longer current.");
      const mode=data.readMode, field=page.fields[args.index];
      let value;
      if(mode==="identity"){sessionEnded=true;throw err("session_ended","IDENTITY_CHANGED","The server run ID changed.");}
      if(["NOPERM","WRONGTYPE","LOADING"].includes(mode)) throw err(mode==="NOPERM" ? "denied" : "read",mode,"HGET returned "+mode+".");
      if(mode==="nil") value={kind:"nil"};
      else if(mode==="wide" || field[0]===108) {value={kind:"oversize",length:mode==="wide" ? "9007199254740993" : "4097"};sessionEnded=shared;}
      else value={kind:"bytes",bytes:mode==="boundary" ? Array(4096).fill(90) : mode==="malformed" ? Array(4097).fill(90) :
        field[0]===116 ? b("\uFEFFA\n\\\t\u202eB") : field[0]===115 ? binary : field.length ? [49] : []};
      const response={...args,value,sessionEnded}; await hold("Read");
      if(mode==="stale") response.pageId="wrong-page";
      return response;
    }
    throw Error("Unexpected hash browser command "+command);
  }};
}

async function createHash(browser,origin,watch,config={}) {
  const page=await browser.newPage({viewport:{width:1440,height:900}});watch(page);
  await page.addInitScript(hashHost,{engine:"Redis 7.4.12",shared:false,launcher:false,...config});
  await page.goto(origin);
  const button=name=>page.getByRole("button",{name,exact:true}),tab=name=>page.getByRole("tab",{name,exact:true});
  const heading=name=>page.getByRole("heading",{name,exact:true}).waitFor();
  const keys=page.getByRole("listbox",{name:"Returned keys"}),list=page.getByRole("listbox",{name:"Returned fields"});
  const fields=name=>list.getByRole("option",{name,exact:true});
  const set=props=>page.evaluate(x=>{Object.assign(window.hashFixture,x);},props);
  const calls=name=>page.evaluate(n=>window.hashFixture.calls.filter(x=>x.command===n).map(x=>x.args),name);
  const check=(id,text)=>page.waitForFunction(([id,text])=>document.getElementById(id)?.textContent===text,[id,text]);
  async function open(){await button("Browse fields").click();await page.getByRole("tab",{name:/^Hash fields/}).and(page.locator('[aria-selected="true"]')).waitFor();}
  if(config.windowed)await button("Browse keys").click();
  else await button("Start scan").click();
  if (config.fromEdit) await page.locator(".kb-row-edit").first().click();
  else { await keys.getByRole("option").first().click(); await button("Browse fields").waitFor(); }
  return {page,button,tab,heading,keys,list,fields,set,calls,check,open};
}
const skuLabel="sku:\\x00\\xFF, 6 bytes", emptyLabel="Empty field name, 0 bytes";

async function browsing(browser,origin,watch) {
  const {page,button,tab,heading,keys,list,fields,set,calls,check,open}=await createHash(browser,origin,watch);
  try {
    assert.equal(await tab("Hash fields").count(),0);assert.equal((await calls("key_hash_start")).length,0);
    await open();await check("hash-batch-label","Batch 1 · Server return order");await heading("Select a field");
    assert.equal((await calls("key_hash_read")).length,0);assert.equal((await calls("key_hash_open")).length,1);
    assert.deepEqual(Object.keys((await calls("key_hash_open"))[0]).sort(),["captureId","sessionId"]);
    const names=await list.getByRole("option").evaluateAll(es=>es.map(e=>e.getAttribute("aria-label")));
    assert.deepEqual(names,["large, 5 bytes",skuLabel,emptyLabel,"\\\\Z, 2 bytes","text, 4 bytes"]);
    const sku=fields(skuLabel),empty=fields(emptyLabel),large=fields("large, 5 bytes");
    await large.focus();await page.keyboard.press("End");await page.keyboard.press("Home");await page.keyboard.press("ArrowDown");
    assert.ok(await sku.evaluate(e=>e===document.activeElement));assert.equal((await calls("key_hash_read")).length,0);
    await page.keyboard.press("Enter");await page.getByRole("table",{name:"Returned hexadecimal field value"}).waitFor();
    await check("hash-value-caption","5 bytes returned · RESP bulk string");assert.match(await page.locator("#hash-value-bytes").innerText(),/00 FF 41 0D 0A/);
    assert.ok(await tab("UTF-8").isDisabled());await tab("Hex").press("ArrowRight");await check("hash-value-bytes","AP9BDQo=");
    await page.locator(".kh-identity summary").click();await check("hash-field-hex","73 6B 75 3A 00 FF");await check("hash-field-base64","c2t1OgD/");
    await button("Source").click();const sheet=page.getByRole("dialog",{name:"Hash source"});
    for(const fact of ["Profile · Commerce cache · revision 7","TLS endpoint · cache.example.test:6379","ACL user · ds_field_reader","Logical database · DB 1",
      "Key session · Session hash-session-1","Server identity · Redis 7.4.12 · reported","Environment · Development","Field scan · HSCAN NOVALUES · COUNT 50 hint"])
      await sheet.getByRole("group",{name:fact,exact:true}).waitFor();
    assert.equal(await page.locator("#hash-source-key-hex").textContent(),"64 73 3A 64 65 73 69 67 6E 3A 68 61 73 68 3A 00 FF");
    await page.keyboard.press("Escape");assert.ok(await button("Source").evaluate(e=>e===document.activeElement));
    await tab("Hash fields").press("Home");await keys.getByRole("option").nth(1).click();await check("key-name","other");assert.equal(await button("Browse fields").count(),0);
    await button("Edit string…").click();
    assert.equal(await page.getByLabel("New value",{exact:true}).inputValue(),"1");
    await page.getByLabel("New value",{exact:true}).fill("2");await button("Stage change").click();await button("Review change").click();
    await tab("Hash fields").click();await check("hash-field-name","sku:\\x00\\xFF");await tab("Keys").click();await heading("Review string change");
    await page.getByRole("region",{name:"Reviewed byte comparison"}).getByText('"2"',{exact:true}).waitFor();
    await page.getByRole("group",{name:"Comparison encoding"}).getByText("Hex").click();
    await page.getByRole("region",{name:"Reviewed byte comparison"}).getByText("32",{exact:true}).waitFor();assert.equal((await calls("key_edit_apply")).length,0);
    await button("Discard change").click();await page.getByRole("dialog",{name:"Discard this change?"}).getByRole("button",{name:"Discard change",exact:true}).click();
    await tab("Keys").press("End");await check("hash-field-name","sku:\\x00\\xFF");await check("hash-value-bytes","AP9BDQo=");
    assert.equal((await calls("key_hash_start")).length,1);assert.equal((await calls("key_hash_read")).length,1);
    await button("Read again").click();await page.getByRole("table",{name:"Returned hexadecimal field value"}).waitFor();
    const readArgs=(await calls("key_hash_read")).at(-1);
    assert.deepEqual(Object.keys(readArgs).sort(),["hashId","index","pageId","sessionId"]);assert.equal(readArgs.index,1);
    await button("Next field").click();
    await check("hash-field-name","Empty field name");
    assert.equal((await calls("key_hash_read")).at(-1).index,2);
    await button("Previous field").click();
    await check("hash-field-name","sku:\\x00\\xFF");
    assert.equal((await calls("key_hash_start")).length,1);
    await empty.click();await check("hash-value-bytes","Empty value · 0 bytes");await tab("UTF-8").click();await check("hash-value-bytes","Empty value · 0 bytes");
    await fields("text, 4 bytes").click();await tab("UTF-8").click();await check("hash-value-bytes","\\u{FEFF}A\\n\\\\\\t\\u{202E}B");
    const beforeNext=(await calls("key_hash_read")).length;
    await button("Scan next").click();await heading("Empty field batch");await check("hash-page-count","0 field entries returned");assert.ok(await button("Scan next").isEnabled());
    await button("Scan next").click();await check("hash-cursor-label","Scan complete");assert.equal(await sku.count(),2);assert.ok(await button("Scan next").isDisabled());
    assert.equal((await calls("key_hash_read")).length,beforeNext);await sku.nth(1).click();await heading("Field value");assert.equal((await calls("key_hash_read")).at(-1).index,1);
    const nextArgs=(await calls("key_hash_next"))[0];assert.equal(nextArgs.pageId,readArgs.pageId);assert.equal(nextArgs.generation,1);
    await button("Restart scan").click();await check("hash-batch-label","Batch 1 · Server return order");await sku.click();await heading("Field value");
    for(const [width,height] of [[1440,900],[1100,760],[980,700],[821,540],[760,500],[390,844],[390,700]]) {
      await page.setViewportSize({width,height});
      assert.ok(await page.evaluate(()=>{const s=document.querySelector("#hash-work"),i=s.querySelector(".kb-inspector"),a=s.querySelector("#hash-read-again").getBoundingClientRect();
        return document.documentElement.scrollWidth<=innerWidth+1 && s.scrollWidth<=s.clientWidth+1 && i.scrollWidth<=i.clientWidth+1 && a.top>=0 && a.right<=innerWidth && a.bottom<innerHeight;}),"Hash inspector fits "+width);
      if(width<=820){
        await button("Back to fields").click();assert.ok(await sku.evaluate(e=>e===document.activeElement));assert.ok(await button("Scan next").isVisible());
        await page.keyboard.press("Enter");await heading("Field value");await tab("Hex").focus();await page.keyboard.press("Escape");
        assert.ok(await sku.evaluate(e=>e===document.activeElement));await sku.click();await heading("Field value");
      }
    }
    await page.setViewportSize({width:1440,height:900});await tab("Keys").click();await keys.getByRole("option").nth(2).click();await button("Browse fields").click();
    await fields("alternate, 9 bytes").waitFor();await check("hash-path","second hash");assert.equal((await calls("key_hash_open")).length,2);
    // No hash read is issued when the native source granted to a new selection is inconsistent.
    await tab("Keys").click();await keys.getByRole("option").nth(3).click();await set({wrongSource:true});await open();await heading("Hash source unavailable");
    assert.equal((await calls("key_hash_start")).length,3);await tab("Keys").click();await set({wrongSource:false});await open();await fields("alternate, 9 bytes").waitFor();
    await check("hash-path","Empty key");
  } finally {await page.close();}
}

async function failures(browser,origin,watch) {
  const {page,button,tab,heading,fields,list,set,calls,open,check}=await createHash(browser,origin,watch,{engine:"Valkey 8.1.3",launcher:true});
  try {
    await open(); await fields(skuLabel).waitFor();
    const sku=fields(skuLabel),empty=fields(emptyLabel),large=fields("large, 5 bytes");
    await large.click();await heading("Value exceeds the preview limit");await check("hash-declared-length","4,097 bytes");await check("hash-preview-limit","4,096 bytes");
    assert.equal(await page.locator("#hash-value-bytes").count(),0);assert.ok(await button("Scan next").isEnabled());
    for(const [width,height] of [[821,540],[760,500],[390,844],[390,700]]){
      await page.setViewportSize({width,height});await button("Source").click();
      assert.ok(await page.evaluate(()=>{const d=document.querySelector(".kh-source"),r=d.getBoundingClientRect();
        return r.left>=0 && r.right<=innerWidth && r.top>=0 && r.bottom<=innerHeight && d.scrollWidth<=d.clientWidth+1;}),"Source fits "+width+"×"+height);
      await button("Close").click();assert.ok(await page.locator("#hash-declared-length").isVisible());
      assert.ok(await button("Source").evaluate(e=>e===document.activeElement));
    }
    await page.setViewportSize({width:1440,height:900});
    for(const [mode,title] of [["wide","Value exceeds the preview limit"],["nil","No value returned · nil"],["NOPERM","Field value denied · NOPERM"],
      ["WRONGTYPE","Key type changed · WRONGTYPE"],["LOADING","Field value unavailable · LOADING"],["stale","Field value unavailable"],["malformed","Field value unavailable"]]) {
      await set({readMode:mode});await sku.click();await heading(title);assert.equal(await page.locator("#hash-value-bytes").count(),0);
      assert.equal(await list.getByRole("option").count(),5);
      if(mode==="wide") await check("hash-declared-length","9,007,199,254,740,993 bytes");
      if(mode==="WRONGTYPE") await check("hash-batch-label","Batch 1 · Earlier field names");
    }
    await set({readMode:"boundary"});await button("Read again").click();await check("hash-value-caption","4,096 bytes returned · RESP bulk string");
    assert.equal(await tab("UTF-8").getAttribute("aria-selected"),"true");
    await tab("Hex").click();
    assert.equal(await page.getByRole("table",{name:"Returned hexadecimal field value"}).getByRole("row").count(),513);
    await set({readMode:"ordinary",pauseRead:true});await sku.click();await heading("Reading field value");
    await page.waitForFunction(()=>!!window.hashFixture.releaseRead);await empty.click();await check("hash-value-bytes","Empty value · 0 bytes");
    await page.evaluate(()=>window.hashFixture.releaseRead());await check("hash-field-name","Empty field name");assert.equal(await page.getByRole("table").count(),0);
    for(const [mode,title,rows] of [["NOPERM","Field scan denied · NOPERM",0],["ERR","Field-only scan unavailable · ERR",0],["WRONGTYPE","Hash type unavailable · WRONGTYPE",0],
      ["LOADING","Field-only scan unavailable · LOADING",0],["complete-empty","No field names returned",0],["key_limit","Field scan stopped",2],
      ["entry_limit","Field scan stopped",256],["byte_limit","Field scan stopped",32],["bad-bounds","Field-only scan unavailable",0],["bad-page","Field-only scan unavailable",0]]) {
      await set({scanMode:mode});await button("Restart scan").click();await heading(title);assert.equal(await list.getByRole("option").count(),rows);
      assert.ok(await button("Scan next").isDisabled());assert.equal(await page.locator("#hash-value-bytes").count(),0);
      if(mode==="key_limit"){await sku.click();await heading("Field value");}
    }
    await set({scanMode:"ordinary",pauseScan:true});await button("Restart scan").click();await heading("Reading field names");
    await page.waitForFunction(()=>!!window.hashFixture.releaseScan);await page.evaluate(()=>window.hashFixture.replaceSession());await heading("Earlier session ended");
    await page.evaluate(()=>window.hashFixture.releaseScan());assert.equal(await list.getByRole("option").count(),0);
    await button("Reopen session").click();await check("hash-cursor-label","Ready to scan");
    const total=(await calls("key_hash_start")).length;await button("Start field scan").click();await sku.waitFor();assert.equal((await calls("key_hash_start")).length,total+1);
    await set({readMode:"identity"});await sku.click();await heading("Server identity changed");await check("hash-cursor-label","Session ended");assert.equal(await sku.getAttribute("aria-disabled"),"true");
    const before=(await calls("key_hash_read")).length;await sku.press("Enter");assert.equal((await calls("key_hash_read")).length,before);
    await button("Reopen key session").click();await check("hash-cursor-label","Ready to scan");assert.equal(await list.getByRole("option").count(),0);
    await set({readMode:"ordinary"});await button("Start field scan").click();await sku.click();await heading("Field value");
    await set({scanMode:"identity"});await button("Restart scan").click();await heading("Server identity changed");await check("hash-cursor-label","Session ended");
    await page.evaluate(()=>window.hashFixture.replaceRevision());await tab("Hash fields").waitFor({state:"detached"});await tab("Keys").waitFor();
  } finally {await page.close();}
}

async function sharedConnection(browser,origin,watch) {
  const {page,button,tab,heading,fields,list,set,calls,open,check}=await createHash(browser,origin,watch,{engine:"Redis (configured)",shared:true});
  try {
    await open();await fields(skuLabel).waitFor();await button("Source").click();
    await page.getByRole("group",{name:"Server identity · Redis · configured only",exact:true}).waitFor();await button("Close").click();
    await fields("large, 5 bytes").click();await heading("Value exceeds the preview limit");await check("hash-cursor-label","Session ended");
    await check("hash-declared-length","4,097 bytes");assert.ok(await button("Scan next").isDisabled());assert.ok(await button("Read again").isDisabled());
    assert.equal(await fields(skuLabel).getAttribute("aria-disabled"),"true");assert.equal(await list.getByRole("option").count(),5);
    const old=(await calls("key_hash_read"))[0];await tab("Keys").click();await heading("This key session ended");await button("Open new session").click();
    await page.waitForFunction(()=>document.getElementById("cursor-label")?.textContent==="Ready to scan");await tab("Hash fields").click();await heading("Value exceeds the preview limit");
    await button("Reopen key session").click();await check("hash-cursor-label","Ready to scan");
    const rebound=(await calls("key_hash_resume"))[0];assert.equal(rebound.hashId,old.hashId);assert.notEqual(rebound.sessionId,old.sessionId);
    assert.equal((await calls("key_reopen")).length,1);assert.equal((await calls("key_scan_start")).length,1);assert.equal((await calls("key_hash_start")).length,1);
    assert.equal(await list.getByRole("option").count(),0);assert.equal(await page.locator("#hash-value-bytes").count(),0);
    await set({scanMode:"key_limit"});await button("Start field scan").click();await heading("Field scan stopped");await check("hash-cursor-label","Session ended");
    assert.equal(await list.getByRole("option").count(),2);assert.equal(await fields(emptyLabel).getAttribute("aria-disabled"),"true");
    await button("Reopen session").click();await check("hash-cursor-label","Ready to scan");await set({scanMode:"ordinary"});await button("Start field scan").click();
    await fields(skuLabel).click();await heading("Field value");const fresh=(await calls("key_hash_read")).at(-1);
    assert.notEqual(fresh.hashId,old.hashId);assert.notEqual(fresh.pageId,old.pageId);assert.notEqual(fresh.sessionId,old.sessionId);
  } finally {await page.close();}
}

export async function verifyHashBrowser(browser,origin,watch) {
  await browsing(browser,origin,watch);await failures(browser,origin,watch);await sharedConnection(browser,origin,watch);
  for(const engine of ["Redis 7.4.12","Valkey 8.1.3"]){
    await closingDocuments(browser,origin,watch,engine);
    await editingDrafts(browser,origin,watch,engine);
  }
  console.log("Redis and Valkey hash fields passed · pinned sources, grid draft recovery, independent tab closure, field-only paging, exact byte reads, permissions, limits and responsive layouts");
}

async function editingDrafts(browser,origin,watch,engine) {
  const {page,button,tab,fields,calls}=await createHash(browser,origin,watch,{engine,fromEdit:true});
  try {
    const sku=fields(skuLabel), empty=fields(emptyLabel);
    const bytes=page.getByRole("textbox",{name:"Hex bytes for sku:\\x00\\xFF",exact:true});
    const confirmation=page.getByRole("dialog",{name:"Discard grid edits?"});
    await sku.waitFor();
    await page.setViewportSize({width:760,height:500});
    await assertVisibleRows(page.locator("#hash-work .kb-list-scroll:visible"),{rows:".nosql-record-row",header:null,minimum:2});
    await sku.press("F2");
    await bytes.waitFor();
    await page.setViewportSize({width:1440,height:900});
    assert.equal(await bytes.inputValue(),"00 FF 41 0D 0A");
    await bytes.fill("A");
    await empty.dblclick();
    assert.equal(await bytes.inputValue(),"A");
    assert.equal(await page.getByRole("textbox",{name:"Value for Empty field name"}).count(),0);
    await bytes.press("Tab");
    await page.getByText("Complete each hexadecimal byte with two digits.",{exact:true}).waitFor();
    assert.equal(await bytes.getAttribute("aria-invalid"),"true");
    assert.ok(await button("Stage").evaluate(element=>element===document.activeElement));
    assert.equal(await bytes.inputValue(),"A");
    assert.equal(await button("Save hash fields").count(),0);
    assert.equal((await calls("key_grid_stage")).length,0);
    assert.equal((await calls("key_grid_apply")).length,0);
    await bytes.press("Shift+Tab");
    assert.ok(await bytes.evaluate(element=>element!==document.activeElement));
    await button("Cancel edit").press("Enter");
    assert.ok(await sku.evaluate(element=>element===document.activeElement));
    assert.equal(await button("Save hash fields").count(),0);

    await sku.press("F2");
    await bytes.fill("DE AD 00 FF");
    await tab("Keys").click();
    await tab("Hash fields").click();
    assert.equal(await bytes.inputValue(),"DE AD 00 FF");
    const scans=(await calls("key_hash_start")).length;
    await button("Restart scan").click();
    await confirmation.getByRole("button",{name:"Keep editing"}).press("Enter");
    assert.equal((await calls("key_hash_start")).length,scans);
    assert.equal(await bytes.inputValue(),"DE AD 00 FF");
    await bytes.press("Tab");
    const emptyBytes=page.getByRole("textbox",{name:"Value for Empty field name"});
    await emptyBytes.waitFor();
    assert.equal(await emptyBytes.inputValue(),"");
    await emptyBytes.press("Escape");
    assert.ok(await empty.evaluate(element=>element===document.activeElement));
    await button("Save hash fields").click();
    const review=page.getByRole("dialog",{name:"Review key server change"});
    await review.getByText("DE AD 00 FF",{exact:true}).waitFor();
    assert.deepEqual((await calls("key_grid_stage")).at(-1).change.fields,[{index:1,value:[222,173,0,255]}]);
    assert.equal((await calls("key_grid_apply")).length,0);
    await review.getByRole("button",{name:"Cancel review"}).click();
    await button("Close hash fields").click();
    await confirmation.getByRole("button",{name:"Keep editing"}).click();
    assert.ok(await button("Save hash fields").isEnabled());
    await button("Restart scan").click();
    await confirmation.getByRole("button",{name:"Discard and continue"}).click();
    await sku.waitFor();
    assert.equal((await calls("key_hash_start")).length,scans+1);
    assert.equal(await button("Save hash fields").count(),0);
    await page.setViewportSize({width:760,height:500});
    await page.locator("#hash-field-list .kb-row-edit").nth(3).click();
    const field = page.locator(".hash-cell-editor textarea");
    assert.equal(await field.inputValue(),"1");
    await field.fill("  mañana ☕\n");
    const encoding = page.getByRole("combobox",{name:"Field value encoding"});
    await encoding.selectOption("Hex");
    assert.match(await field.inputValue(),/^20 20 6D/);
    await encoding.selectOption("UTF-8");
    assert.equal(await field.inputValue(),"  mañana ☕\n");
    await field.press("Control+Enter");
    await review.waitFor();
    assert.deepEqual((await calls("key_grid_stage")).at(-1).change.fields,
      [{index:3,value:[...new TextEncoder().encode("  mañana ☕\n")]}]);
    assert.equal((await calls("key_grid_apply")).length,0);
    await review.getByRole("button",{name:"Apply change"}).click();
    const receipt=page.getByRole("dialog",{name:"Key server write receipt"});
    if (engine.startsWith("Valkey")) {
      await receipt.getByRole("button",{name:"Close",exact:true}).click();
      await button("View uncertain field write").click();
    }
    await receipt.getByRole("button",{name:"Check for receipt"}).click();
    await receipt.getByText(/applied/).waitFor();
    await receipt.getByRole("button",{name:"Close",exact:true}).click();
    await receipt.waitFor({state:"hidden"});
    assert.equal(await page.getByText("Session ended",{exact:true}).count(),0);
    assert.equal(await button("Save hash fields").count(),0);
    assert.equal(await button("Discard and continue").count(),0);
    assert.equal((await calls("key_grid_apply")).length,1);
    assert.equal((await calls("key_grid_receipt")).length,2);
    assert.equal((await calls("key_reopen")).length,0);
  } finally { await page.close(); }
}

async function closingDocuments(browser,origin,watch,engine) {
  const {page,button,heading,keys,fields,calls,check,open}=await createHash(browser,origin,watch,{engine,launcher:true,windowed:true});
  const keysTab=page.getByRole("tab",{name:/^Keys/}), hashTab=page.getByRole("tab",{name:/^Hash fields/});
  try {
    await open();await fields(skuLabel).click();await heading("Field value");
    const read=await calls("key_hash_read");
    await keysTab.click();await button("Close key browser").click();
    await keysTab.waitFor({state:"detached"});
    await hashTab.and(page.locator('[aria-selected="true"]')).waitFor();
    await check("hash-field-name","sku:\\x00\\xFF");
    assert.deepEqual(await calls("key_hash_read"),read);
    assert.equal((await calls("key_hash_open")).length,1);
    await button("Browse keys").click();await keysTab.waitFor();
    await keys.getByRole("option").nth(1).click();await button("Edit string…").click();
    await page.getByRole("group",{name:"Input encoding"}).getByText("Hex").click();
    await page.getByLabel("Replacement bytes").fill("32");await button("Stage change").click();await button("Review change").click();
    await button("Close hash fields").click();await hashTab.waitFor({state:"detached"});
    await heading("Review string change");
    await page.getByRole("region",{name:"Reviewed byte comparison"}).getByText("32",{exact:true}).waitFor();
    assert.equal((await calls("key_edit_discard")).length,0);
  } finally { await page.close(); }
}
