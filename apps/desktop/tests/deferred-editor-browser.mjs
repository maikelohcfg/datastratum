import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
function host(){
  const base=window.__TAURI_INTERNALS__.invoke,receipts=new Map();
  const f=window.deferredFixture={attempts:[],fault:""};
  window.__TAURI_INTERNALS__.invoke=async(cmd,a={})=>{
    if(cmd==="editor_open" && a.requestId){
      f.attempts.push(a.requestId);
      if(f.fault==="refuse"){f.fault="";throw {kind:"rejected",message:"Close a reader to release a session slot."};}
      if(!receipts.has(a.requestId))receipts.set(a.requestId,await base(cmd,a));
      if(f.fault==="lost"){f.fault="";throw Error("Reply lost");}
      if(f.fault==="hold"){f.fault="";await new Promise(resolve=>{f.resume=resolve;});}
      return structuredClone(receipts.get(a.requestId));
    }
    return base(cmd,a);
  };
}
export async function verifyDeferredEditors(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1240,height:820}});watch(p);
  const btn=n=>p.getByRole("button",{name:n,exact:true}),tab=n=>p.getByRole("tab",{name:"query-"+n+".sql",exact:true});
  const edit=n=>p.getByRole("textbox",{name:"SQL editor query-"+n+".sql",exact:true}),starts=()=>p.evaluate(()=>window.sqlCalls.filter(c=>c.command==="editor_start").map(c=>c.args));
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,host].map(f=>"("+f.toString()+")();").join("")});await p.goto(origin);
    for(let i=1;i<=51;i++){await btn("New SQL editor").click();await edit(i).focus();await p.keyboard.insertText("SELECT "+i+";");}
    assert.equal(await p.getByRole("tab",{name:/^query-\d+\.sql$/}).count(),51);assert.equal(await p.locator(".monaco-editor textarea.inputarea").count(),1);
    assert.deepEqual(await p.evaluate(()=>window.deferredFixture.attempts),[]);assert.equal((await starts()).length,0);
    await tab(1).click();await edit(1).focus();await p.keyboard.press("End");await p.keyboard.insertText("X");await tab(51).click();
    await tab(1).click();await edit(1).focus();await p.keyboard.press("ControlOrMeta+z");await p.keyboard.press("Control+Enter");
    await p.getByRole("gridcell",{name:"9007199254740993",exact:true}).waitFor();assert.equal((await starts()).at(-1).source,"SELECT 1;");
    await tab(2).click();await p.evaluate(()=>window.deferredFixture.fault="lost");await btn("Run all").click();
    await p.getByText(/opening was not confirmed/).waitFor();assert.equal((await starts()).length,1);await btn("Run all").click();
    await p.getByRole("gridcell",{name:"9007199254740993",exact:true}).waitFor();let ids=await p.evaluate(()=>window.deferredFixture.attempts);
    assert.equal(ids[1],ids[2]);assert.equal((await starts()).at(-1).source,"SELECT 2;");assert.notEqual((await starts())[0].editorId,(await starts())[1].editorId);
    await tab(3).click();await p.evaluate(()=>window.deferredFixture.fault="refuse");await btn("Run all").click();
    await p.getByText("Close a reader to release a session slot.",{exact:true}).waitFor();await btn("Run all").click();await p.getByRole("gridcell",{name:"9007199254740993",exact:true}).waitFor();
    ids=await p.evaluate(()=>window.deferredFixture.attempts);assert.notEqual(ids[3],ids[4]);assert.equal((await starts()).at(-1).source,"SELECT 3;");
    await tab(4).click();await p.evaluate(()=>window.deferredFixture.fault="hold");await btn("Run all").click();await p.waitForFunction(()=>typeof window.deferredFixture.resume==="function");
    await tab(51).click();await p.evaluate(()=>window.deferredFixture.resume());await p.waitForFunction(()=>window.sqlCalls.filter(c=>c.command==="editor_open").length===4);
    await btn("Close query-51.sql").click();await btn("Close editor").click();assert.equal((await starts()).length,3);
    assert.equal((await p.evaluate(()=>window.sqlCalls.filter(c=>c.command==="editor_close"))).length,0);
    console.log("51 PostgreSQL drafts retained independent text and undo with one visible Monaco editor, zero initial native sessions, idempotent lost-open recovery, safe pool refusal and no SQL after switching during admission.");
  }finally{await p.close();}
}
