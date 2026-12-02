import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
import {fileHost} from "./sqlite-file-browser.mjs";

export async function verifyWorkbenchShortcuts(browser,origin,watch){
  const context=await browser.newContext(),main=await context.newPage();watch(main);
  try{
    await main.addInitScript({content:[installSqlFixture,mcpEventFixture].map(f=>"("+f.toString()+")();").join("")});
    await main.goto(origin);
    const btn=(page,name)=>page.getByRole("button",{name,exact:true}),bind=(page,command)=>btn(page,"Set shortcut for "+command);
    await btn(main,"Keyboard shortcuts").click();await bind(main,"Find a command").click();await main.keyboard.press("Control+b");
    await main.getByRole("status").filter({hasText:"already opens Toggle side panel"}).waitFor();
    await main.keyboard.press("Control+c");await main.getByRole("status").filter({hasText:"reserved"}).waitFor();
    await main.keyboard.press("F9");await bind(main,"Toggle side panel").click();await main.keyboard.press("F8");
    await btn(main,"Save shortcuts").click();await main.keyboard.press("F9");await main.getByRole("dialog",{name:"Command palette"}).waitFor();
    await main.keyboard.press("Escape");await main.reload();await btn(main,"Keyboard shortcuts").waitFor();
    assert.equal(await btn(main,"Find a command").getAttribute("aria-keyshortcuts"),"F9");
    await main.keyboard.press("Control+k");assert.equal(await main.getByRole("dialog",{name:"Command palette"}).count(),0);
    const side=btn(main,"Toggle side panel"),was=await side.getAttribute("aria-pressed");await main.keyboard.press("F8");assert.notEqual(await side.getAttribute("aria-pressed"),was);
    const sqlite=await context.newPage();watch(sqlite);
    await sqlite.addInitScript({content:"("+fileHost.toString()+")();("+mcpEventFixture.toString()+")();window.files.current={state:'sqlite',receipt:{selectionId:'f',requestId:'r',access:'read_only',sessionId:'sq',name:'fixture.sqlite',path:'/fixture.sqlite',created:false,sqliteVersion:'3.54',sizeBytes:'8192'}};"});
    await sqlite.goto(origin);await btn(sqlite,"Find a command").waitFor();assert.equal(await btn(sqlite,"Find a command").getAttribute("aria-keyshortcuts"),"F9");
    await sqlite.keyboard.press("F9");await sqlite.getByRole("dialog",{name:"Command palette"}).waitFor();await sqlite.keyboard.press("Escape");
    await btn(sqlite,"Keyboard shortcuts").click();await btn(sqlite,"Restore defaults").click();await btn(sqlite,"Save shortcuts").click();
    await main.waitForFunction(()=>document.getElementById("open-commands")?.getAttribute("aria-keyshortcuts")==="Control+K Meta+K");
    console.log("Workbench shortcuts preserved defaults, rejected collisions and reserved editing keys, applied reassignment after reload, and synchronized changes between PostgreSQL and SQLite workbenches.");
  }finally{await context.close();}
}
