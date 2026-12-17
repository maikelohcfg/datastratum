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

// Every SQL token the editor colours keeps 4.5:1 against the editor and the
// active line in both themes, and uses a colour of the Cobalt editor theme
// rather than a Monaco default.
const tokenPalette={
  light:["rgb(23, 34, 58)","rgb(81, 68, 168)","rgb(82, 99, 125)","rgb(155, 71, 22)","rgb(33, 102, 74)","rgb(60, 78, 105)","rgb(36, 78, 182)"],
  dark:["rgb(228, 236, 250)","rgb(201, 183, 255)","rgb(165, 180, 201)","rgb(245, 187, 142)","rgb(156, 215, 189)","rgb(199, 212, 231)","rgb(170, 197, 255)"],
};
const tokenSample=[
  "-- line comment","/* block comment */",
  "SELECT \"Quoted\", [bracketed], name, COUNT(*) AS total, CAST(x AS integer), 42, 3.5e2, 'paid', N'unicode', @var, $1",
  "FROM orders WHERE status <> 'paid' AND total >= 10 OR note IS NULL;",
  "BEGIN TRY SELECT 1; END TRY BEGIN CATCH SELECT 2; END CATCH;",
  "SELECT CASE WHEN a = 1 THEN 'yes' ELSE 'no' END, x || y, -z % 3;",
].join("\n");
export async function verifyEditorTokenContrast(browser,origin,watch){
  for(const scheme of ["light","dark"]){
    const ctx=await browser.newContext({viewport:{width:1240,height:800},colorScheme:scheme});
    const p=await ctx.newPage();watch(p);
    try{
      await p.addInitScript({content:"("+installSqlFixture.toString()+")();"});await p.goto(origin);
      await p.waitForFunction(s=>document.documentElement.dataset.appearance===s,scheme);
      await p.getByRole("button",{name:"New SQL editor",exact:true}).click();
      const editor=p.locator(".sql-document:visible textarea.inputarea").first();await editor.focus();
      await p.keyboard.insertText(tokenSample);
      await p.locator(".sql-document:visible .view-lines").filter({hasText:"CATCH"}).waitFor();
      // Monaco colours tokens progressively. Measure once comments, keywords,
      // names, punctuation, functions, numbers and strings all have colours.
      await p.waitForFunction(()=>new Set([...document.querySelectorAll(".sql-document .view-lines .view-line span[class^=mtk]")]
        .filter(s=>s.textContent.trim()).map(s=>getComputedStyle(s).color)).size>=7);
      const found=await p.locator(".sql-document:visible .monaco-editor").first().evaluate(root=>{
        const bg=getComputedStyle(root.querySelector(".monaco-editor-background")).backgroundColor;
        const line=root.querySelector(".view-overlays .current-line");
        const active=line ? getComputedStyle(line).backgroundColor : bg;
        const tokens=[...root.querySelectorAll(".view-lines .view-line span[class^=mtk]")].filter(s=>s.textContent.trim())
          .map(s=>({text:s.textContent.trim(),color:getComputedStyle(s).color}));
        return {bg,active,tokens};
      });
      const lum=c=>{const n=c.match(/[\d.]+/g).slice(0,3).map(Number).map(v=>{v/=255;return v<=.04045?v/12.92:((v+.055)/1.055)**2.4;});return n[0]*.2126+n[1]*.7152+n[2]*.0722;};
      const ratio=(a,b)=>{const x=lum(a),y=lum(b);return (Math.max(x,y)+.05)/(Math.min(x,y)+.05);};
      assert(found.tokens.length>=20,"the sample is tokenized");
      const kinds=new Map(found.tokens.map(t=>[t.text,t.color]));
      for(const [a,b] of [["'paid'","SELECT"],["COUNT","name"],["42","'paid'"],["-- line comment","SELECT"]])
        assert.notEqual(kinds.get(a),kinds.get(b),`${a} and ${b} are told apart`);
      assert.notEqual(found.active,"rgba(0, 0, 0, 0)","the active line has a background");
      const colors=new Map();for(const t of found.tokens) colors.set(t.color,[...colors.get(t.color)??[],t.text]);
      const problems=[];
      for(const [color,texts] of colors){
        const where=`${color} for ${texts.slice(0,4).join(" ")}`;
        if(!tokenPalette[scheme].includes(color)) problems.push("unthemed "+where);
        if(ratio(color,found.bg)<4.5) problems.push(`${ratio(color,found.bg).toFixed(2)}:1 on the editor, ${where}`);
        if(ratio(color,found.active)<4.5) problems.push(`${ratio(color,found.active).toFixed(2)}:1 on the active line, ${where}`);
      }
      assert.deepEqual(problems,[],`${scheme} theme token colours`);
      console.log(`  ${scheme}: ${colors.size} token colours, lowest ${Math.min(...[...colors.keys()].flatMap(c=>[ratio(c,found.bg),ratio(c,found.active)])).toFixed(2)}:1`);
    }finally{await ctx.close();}
  }
  console.log("Editor token colours passed in light and dark: every SQL token uses a Cobalt colour with 4.5:1 on the editor and the active line.");
}
