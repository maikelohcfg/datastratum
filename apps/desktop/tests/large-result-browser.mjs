import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";

function widePage(){
  const largeRows=101025;
  const base=window.__TAURI_INTERNALS__.invoke;
  window.__TAURI_INTERNALS__.invoke=async(cmd,args)=>{
    const receipt=await base(cmd,args);
    if(cmd==="editor_page"){
      if(args.runId===window.largePagingRun){
        const start=args.index*args.pageSize, count=Math.min(args.pageSize,largeRows-start);
        return {columns:[{name:"n",nativeType:"int8"}],firstRow:String(start+1),pageCount:Math.ceil(largeRows/args.pageSize),
          page:{rows:Array.from({length:count},(_,i)=>[{kind:"int64",value:String(start+i+1)}]),encodedBytes:32000}};
      }
      const columns=Array.from({length:72},(_,i)=>({name:"field_"+i,nativeType:"text"}));
      const rows=Array.from({length:96},(_,r)=>columns.map((_,c)=>({kind:"text",value:(r===95 && c===71?"last • ":"")+r+"/"+c})));
      return {columns,firstRow:"1",page:{rows,encodedBytes:61042}};
    }
    if(cmd==="editor_start" && receipt.batch){
      const large=args.source.includes("generate_series");
      if(large)window.largePagingRun=receipt.batch.id;
      Object.assign(receipt.batch.statements[0],large?{rows:String(largeRows),pages:Math.ceil(largeRows/500)}:{rows:"96",pages:1});
    }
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

    await p.setViewportSize({width:1240,height:780});
    const draft=panel.locator("textarea.inputarea").first();
    await draft.focus();await p.keyboard.press("ControlOrMeta+a");await p.keyboard.insertText("SELECT generate_series(1,101025);");
    const scope=panel.getByText("Current statement · line 1",{exact:true});
    await scope.waitFor();
    await p.evaluate(()=>{window.holdParameterScope="statement";});
    await p.keyboard.insertText(" ");
    await p.waitForFunction(()=>!!window.releaseParameterDescription);
    assert(await scope.isVisible());assert(await panel.locator(".sql-range-mark").count()>0);
    await p.evaluate(()=>{window.releaseParameterDescription();});
    await panel.getByRole("button",{name:"Run all",exact:true}).click();
    await panel.getByText("Rows 1–50 of 101025",{exact:true}).waitFor();
    const sizes=panel.getByRole("combobox",{name:"Rows per page"});
    assert.deepEqual(await sizes.evaluate(select=>Array.from(select.options,option=>option.value)),["25","50","100","250","500","1000"]);
    await sizes.selectOption("1000");
    await panel.getByText("Rows 1–1000 of 101025",{exact:true}).waitFor();
    await panel.getByRole("button",{name:"Next result page"}).click();
    await panel.getByText("Rows 1001–2000 of 101025",{exact:true}).waitFor();
    await grid.getByRole("gridcell",{name:"1001",exact:true}).waitFor();
    await panel.getByRole("spinbutton",{name:"Result page number"}).fill("102");
    await panel.getByRole("button",{name:"Go to result page"}).click();
    await panel.getByText("Rows 101001–101025 of 101025",{exact:true}).waitFor();
    await grid.getByRole("gridcell",{name:"101001",exact:true}).waitFor();
    assert.equal(await p.evaluate(()=>window.sqlCalls.filter(call=>call.command==="editor_start").length),2);
    console.log("Large SQL result renderer bounded 6,912 cached cells, reached the final row/column, opened the exact-value inspector and maintained keyboard focus across virtualized columns.");
  }finally{await p.close();}
}
