import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";
import {mcpEventFixture} from "./mcp-event-fixture.mjs";
async function contrast(locator){
  return locator.evaluate(el=>{
    function lum(color){
      const nums=color.match(/[\d.]+/g).slice(0,3).map(Number).map(c=>{const v=c/255;return v<=0.04045?v/12.92:((v+0.055)/1.055)**2.4;});
      return nums[0]*.2126+nums[1]*.7152+nums[2]*.0722;
    }
    let bg;for(let node=el;node&&!bg;node=node.parentElement){const color=getComputedStyle(node).backgroundColor;if(!["transparent","rgba(0, 0, 0, 0)"].includes(color))bg=color;}
    const a=lum(getComputedStyle(el).color),b=lum(bg);return (Math.max(a,b)+.05)/(Math.min(a,b)+.05);
  });
}
export async function verifyAppearance(browser,origin,watch){
  const ctx=await browser.newContext({viewport:{width:1240,height:800},colorScheme:"dark"});
  const p=await ctx.newPage();watch(p);
  const b=n=>p.getByRole("button",{name:n,exact:true}),scheme=val=>p.waitForFunction(val=>document.documentElement.dataset.appearance===val,val);
  try{
    await p.addInitScript({content:[installSqlFixture,mcpEventFixture].map(f=>"("+f.toString()+")();").join("")});await p.goto(origin);await scheme("dark");
    await b("Appearance").click();const dialog=p.getByRole("dialog",{name:"Appearance"});
    assert(await dialog.getByLabel("Use system appearance").isChecked());assert(await contrast(dialog.getByRole("button",{name:"Done"}))>=4.5);
    assert(await contrast(dialog.locator("legend"))>=4.5);await b("Done").click();await b("New SQL editor").click();
    const editor=p.locator(".sql-document:visible textarea.inputarea").first();await editor.focus();await p.keyboard.insertText("SELECT 1;");
    await p.waitForFunction(()=>getComputedStyle(document.querySelector(".monaco-editor-background")).backgroundColor==="rgb(25, 37, 56)");
    await b("Run all").click();const cell=p.getByRole("gridcell",{name:"9007199254740993",exact:true});await cell.waitFor();assert(await contrast(cell)>=4.5);
    await b("Appearance").click();await dialog.getByLabel("Light",{exact:true}).check();await scheme("light");await b("Done").click();
    await p.waitForFunction(()=>getComputedStyle(document.querySelector(".monaco-editor-background")).backgroundColor==="rgb(255, 255, 255)");
    await p.reload();await scheme("light");await b("Appearance").click();await dialog.getByLabel("Dark",{exact:true}).check();await scheme("dark");
    await p.setViewportSize({width:390,height:740});assert(await dialog.evaluate(d=>d.scrollWidth<=d.clientWidth+1));await b("Done").click();
    await p.emulateMedia({colorScheme:"light"});await scheme("dark");await b("Appearance").click();await dialog.getByLabel("Use system appearance").check();await scheme("light");
    await p.emulateMedia({colorScheme:"dark"});await scheme("dark");
    console.log("Cobalt appearance passed light, dark and live system changes, per-device persistence, compact settings, Monaco colors and WCAG AA text contrast for the dialog, primary action and result grid.");
  }finally{await ctx.close();}
}
