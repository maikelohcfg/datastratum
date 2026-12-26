import assert from "node:assert/strict";
import { checkPickerFocus } from "./file-picker-browser.mjs";

export function fileHost() {
  window.isTauri = true;
  const state = window.files = { current: { state: "disconnected" }, calls: [], pick: "fixture.sqlite3", failure: null,
    loseOpen: false, loseClose: false, wrongReceipt: false, contextFails: false };
  const grants = new Map();
  let next = 0;
  window.__TAURI_INTERNALS__ = { async invoke(cmd, args = {}) {
    state.calls.push([cmd, structuredClone(args)]);
    switch (cmd) {
      case "shell_ready": return;
      case "profiles_list": case "export_list": return [];
      case "workbench_context":
        if (state.contextFails) throw "Bridge unavailable";
        return structuredClone(state.current);
      case "sqlite_file_pick": {
        if (!state.pick) return null;
        if (typeof state.pick === "object") throw state.pick;
        const file = { selectionId: "grant-" + ++next, intent: args.intent, name: state.pick, path: "/fixture/databases/" + state.pick };
        grants.set(file.selectionId, file); return structuredClone(file);
      }
      case "sqlite_file_forget": grants.delete(args.selectionId); return;
      case "sqlite_file_admit": {
        const f = grants.get(args.selectionId);
        if (!f) throw { kind: "stale", message: "Choose the file again." };
        if (state.failure) throw state.failure;
        const receipt = { selectionId: f.selectionId, requestId: args.requestId, access: args.access, sessionId: "local-" + ++next,
          name: f.name, path: f.path, created: f.intent === "create", sqliteVersion: "3.54.1", sizeBytes: "8192" };
        grants.delete(f.selectionId);
        if (state.wrongReceipt) return { state: "sqlite", receipt: {...receipt, requestId: "other-request"} };
        state.current = { state: "sqlite", receipt };
        if (state.loseOpen) throw "Lost response";
        return structuredClone(state.current);
      }
      case "sqlite_file_disconnect":
        if (args.sessionId !== state.current.receipt?.sessionId) throw "Wrong file session";
        state.current = { state: "disconnected" };
        if (state.loseClose) throw "Lost response";
        return structuredClone(state.current);
      default: throw new Error("Unexpected SQLite browser command: " + cmd);
    }
  }};
}

export async function verifySqliteFiles(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  const set = value => page.evaluate(value => Object.assign(window.files, value), value);
  const button = name => page.getByRole("button", { name, exact: true });
  const radio = name => page.getByRole("radio", { name, exact: true });
  const calls = cmd => page.evaluate(cmd => window.files.calls.filter(([name]) => name === cmd).map(([,args]) => args), cmd);
  const receipt = page.getByRole("region", { name: "SQLite connection receipt" });
  const dlg = page.getByRole("dialog");
  async function start() { await button("New connection").click(); await button("SQLite").click(); await dlg.getByRole("heading",{name:"Open database file"}).waitFor(); }
  async function picker(name, file) { await set({pick:file}); await button(name).click(); }
  async function pickFresh(file) { await picker("Choose file…",file); }
  function issue(kind, message, code = null, symbol = null) { return {kind,message,code,symbol}; }
  try {
    await page.addInitScript(fileHost); await page.goto(origin);
    await start();
    assert(await radio("Read only").isChecked()); assert(await button("Open database").isDisabled());
    assert.equal(await dlg.getByRole("textbox").count(), 0);
    await pickFresh("fixture.sqlite3"); await dlg.getByText("/fixture/databases/fixture.sqlite3").waitFor();
    await picker("Choose another…", null); await dlg.getByText("File selection cancelled.").waitFor();
    await dlg.getByText("fixture.sqlite3",{exact:true}).waitFor(); assert(await button("Open database").isEnabled());
    await button("Create new").click(); assert(await button("Create database").isDisabled()); assert.equal(await dlg.getByText("fixture.sqlite3").count(),0);
    await picker("Choose location…", "fresh.sqlite3"); await button("Open existing").click();
    assert(await radio("Read only").isChecked()); assert(await button("Open database").isDisabled());
    assert.equal((await calls("sqlite_file_forget")).length, 2);
    await pickFresh("very-long-source-filename-for-the-small-window-🗄️-<data>.sqlite3");
    for (const [width,height] of [[360,640],[390,650],[568,350],[680,580],[800,600],[1024,768],[1440,900]]) {
      await page.setViewportSize({width,height});
      assert(await dlg.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
      // The workspace folds Explorer on resize, one render after the dialog reflows.
      await page.waitForFunction(w => innerWidth === w && document.documentElement.scrollWidth <= w + 1, width);
      const box = await button("Open database").boundingBox();
      assert(box && box.x >= 0 && box.x + box.width <= width && box.y + box.height <= height);
    }
    await radio("Read and write").check(); await set({failure:issue("permission","This file could not open with write access.",14,"SQLITE_CANTOPEN")});
    await button("Open database").click(); await dlg.getByText("SQLITE_CANTOPEN · 14").waitFor();
    assert(await radio("Read and write").isChecked()); assert(await button("Open database").isDisabled());
    await radio("Read only").check(); await set({failure:null,loseOpen:true}); await button("Open database").click();
    await receipt.getByRole("heading",{name:"Session open"}).waitFor(); await receipt.getByText("8,192 bytes").waitFor();
    await receipt.getByText("File size at open", { exact: true }).waitFor();
    const location = receipt.getByText("File location", { exact: true });
    assert.equal(await location.isVisible(), false);
    await receipt.locator("summary").press("Enter");
    await location.waitFor();
    await receipt.getByText("SQLite runtime", { exact: true }).waitFor();
    await receipt.locator("summary").press("Enter");
    const attempts = await calls("sqlite_file_admit");
    assert(attempts.every(x => Object.keys(x).sort().join() === "access,requestId,selectionId" && /^[\da-f-]{36}$/.test(x.requestId)));
    assert.deepEqual(attempts.map(x => x.access),["read_write","read_only"]);
    assert.equal(attempts[0].selectionId,attempts[1].selectionId); assert.notEqual(attempts[0].requestId,attempts[1].requestId);
    assert(await receipt.getByRole("button",{name:"New query",exact:true}).isEnabled());
    await set({contextFails:true}); await page.evaluate(() => dispatchEvent(new Event("focus")));
    await receipt.getByRole("heading",{name:"File session unconfirmed"}).waitFor(); assert.equal(await button("Disconnect").count(),0);
    await set({contextFails:false}); await button("Check file session").click(); await receipt.getByRole("heading",{name:"Session open"}).waitFor();
    await page.evaluate(() => { window.files.current = {...window.files.current,state:"sqlite_closed",error:{kind:"replaced",message:"The file at this location changed."}}; dispatchEvent(new Event("focus")); });
    await receipt.getByRole("heading",{name:"Session closed"}).waitFor(); await button("Choose file again").click();
    assert(await button("Open database").isDisabled()); assert(await radio("Read only").isChecked());
    await pickFresh("another.sqlite3"); await radio("Read and write").check(); await button("Open database").click();
    await receipt.getByText("Read and write",{exact:true}).waitFor(); await receipt.getByRole("heading",{name:"another.sqlite3"}).waitFor();
    await set({loseClose:true}); await button("Disconnect").click(); await page.getByText("No active connections.").waitFor();
    await start();
    for (const [kind,message,title,code,symbol] of [
      ["replaced","Choose the file again to confirm its identity.","File changed at this location"],
      ["missing","Choose the file at its current location.","File moved or missing"],
      ["invalid","The selected file could not be read as SQLite.","File format unavailable",26,"SQLITE_NOTADB"],
    ]) {
      await picker(await button("Choose file…").count() ? "Choose file…" : "Choose another…","selected.sqlite3");
      await set({failure:issue(kind,message,code,symbol)}); await button("Open database").click();
      await dlg.getByRole("alert").getByText(title).waitFor(); assert(await button("Open database").isDisabled());
      if (symbol) await dlg.getByText(symbol + " · " + code).waitFor();
    }
    await picker("Choose another…",issue("protected","Choose a user database outside application storage."));
    await dlg.getByRole("alert").getByText("Private DataStratum file").waitFor(); assert(await button("Open database").isDisabled());
    await button("Create new").click(); await picker("Choose location…","new.sqlite3");
    await set({failure:issue("occupied","Choose a different filename.")}); await button("Create database").click();
    await dlg.getByRole("alert").getByText("A file already exists here").waitFor(); assert(await button("Create database").isDisabled());
    await picker("Choose another…","other.sqlite3"); await set({failure:null,wrongReceipt:true}); await button("Create database").click();
    await dlg.getByRole("alert").getByText("Creation outcome unconfirmed").waitFor(); assert(await button("Create database").isDisabled());
    await button("Inspect with Open existing").click(); assert(await button("Open database").isDisabled()); assert(await radio("Read only").isChecked());
    await button("Create new").click(); await picker("Choose location…","created.sqlite3"); await set({wrongReceipt:false});
    await page.setViewportSize({width:360,height:640}); await button("Create database").click();
    await receipt.getByRole("heading",{name:"New database open"}).waitFor(); await receipt.getByText("Read and write",{exact:true}).waitFor();
    assert(await receipt.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await button("Disconnect").click(); await page.getByText("No active connections.").waitFor();
    await start(); assert(await button("Open database").isDisabled()); assert(await radio("Read only").isChecked());
    await checkPickerFocus(page, () => pickFresh("cancelled.sqlite3"));
    await radio("Read and write").check();
    await picker("Choose another…", null);
    await dlg.getByText("File selection cancelled.").waitFor();
    assert(await radio("Read and write").isChecked());
    await picker("Choose another…", "different.sqlite3");
    await dlg.getByText("different.sqlite3",{exact:true}).waitFor();
    assert(await radio("Read only").isChecked(),"SQLite write access followed the previous file");
    await dlg.getByText("File changed. Access reset to read only.").waitFor();
    await button("Open database").click();
    await receipt.getByRole("heading",{name:"Session open"}).waitFor();
    assert.equal((await calls("sqlite_file_admit")).at(-1).access,"read_only");
    await button("Disconnect").click(); await page.getByText("No active connections.").waitFor();
    await start(); await pickFresh("cancelled.sqlite3"); await page.keyboard.press("Escape"); assert.equal(await dlg.count(),0);
    assert(!(await calls("profile_open")).length);
    const store = await page.evaluate(() => JSON.stringify(localStorage) + JSON.stringify(sessionStorage));
    assert(!store.includes(".sqlite3") && !store.includes("grant-"));
    console.log("SQLite local files passed · opaque native selections, exact access and receipt, creation acknowledgement, changed identity, cancellation, retirement, diagnostics, disconnect and compact layouts.");
  } finally { await page.close(); }
}
