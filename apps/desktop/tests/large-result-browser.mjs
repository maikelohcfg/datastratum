import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function widePage(){
  const base=window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke=async(cmd,args)=>{
    const receipt=await base(cmd,args);
    if(cmd==="editor_page"){
      const columns=Array.from({length:72},(_,i)=>({name:"field_"+i,nativeType:"text"}));
      const rows=Array.from({length:96},(_,r)=>columns.map((_,c)=>({kind:"text",value:(r===95 && c===71?"last • ":"")+r+"/"+c})));
      return {columns,firstRow:"1",page:{rows,encodedBytes:61042}};
    }
    if(cmd==="editor_start" && receipt.batch)Object.assign(receipt.batch.statements[0],{rows:"96",pages:1});
    return receipt;
  };
}
export async function verifyLargeResult(browser,origin,watch){
  const p=await browser.newPage({viewport:{width:1240,height:780}});watch(p);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture,widePage].map(fn=>"("+fn.toString()+")();").join("")});
    await p.goto(origin);await p.getByRole("button",{name:"New SQL editor",exact:true}).click();
    const panel=p.locator(".sql-document:visible");await panel.locator("textarea.inputarea").first().focus();await p.keyboard.insertText("SELECT 1;");
    await panel.getByRole("button",{name:"Run all",exact:true}).click();
    const grid=panel.getByRole("grid",{name:"Read-only result",exact:true});await grid.getByRole("gridcell",{name:"0/0",exact:true}).waitFor();
    assert.equal(await grid.getAttribute("aria-rowcount"),"97");assert.equal(await grid.getAttribute("aria-colcount"),"73");
    assert(await grid.getByRole("gridcell").count()<400);
    await grid.getByRole("gridcell",{name:"0/0",exact:true}).focus();await p.keyboard.press("End");
    await p.waitForFunction(()=>document.activeElement?.matches('[data-row="0"][data-col="71"]'));
    await p.keyboard.press("ArrowDown");await p.waitForFunction(()=>document.activeElement?.matches('[data-row="1"][data-col="71"]'));
    await grid.locator("..").evaluate(n=>{n.scrollTop=n.scrollHeight;});
    const last=grid.getByRole("gridcell",{name:"last • 95/71",exact:true});await last.waitFor();await last.focus();
    assert.equal(await last.getAttribute("aria-colindex"),"73");await p.keyboard.press("Enter");const inspect=p.getByRole("dialog",{name:"Inspect value"});
    await inspect.getByText("last • 95/71",{exact:true}).waitFor();await p.keyboard.press("Escape");
    await p.keyboard.press("Home");await p.waitForFunction(()=>document.activeElement?.matches('[data-row="95"][data-col="0"]'));
    await p.setViewportSize({width:390,height:740});assert(await grid.getByRole("gridcell").count()<400);
    console.log("Large SQL result renderer bounded 6,912 cached cells, reached the final row/column, opened the exact-value inspector and maintained keyboard focus across virtualized columns.");
  }finally{await p.close();}
}
