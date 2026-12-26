import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";

// Keep command completion under test control, with no native files or database.
function heldExports() {
  const host = window.host, invoke = window.__TAURI_INTERNALS__.invoke;
  const grants = [];
  host.history = { reads: 0, actions: [], phase: "streaming" };
  const test = host.history;
  window.__TAURI_INTERNALS__.invoke = async (cmd, args, options) => {
    if (["export_start", "export_check", "export_cleanup", "export_cancel"].includes(cmd)) test.actions.push(cmd);
    if (cmd === "export_formats") return ["spreadsheet_csv", "csv"].map(format => ({ format, reason: null }));
    if (cmd === "export_pick_destination") {
      grants.push(args);
      return { token: "fixture-grant", displayPath: "Exports/test-items.csv" };
    }
    if (cmd === "export_start") {
      if (grants.length !== 1 || args.destinationToken !== "fixture-grant" || args.sessionId !== "session-dev" ||
          args.tabId !== grants[0].tabId) throw Error("Wrong export target");
      await new Promise(resolve => { test.accept = resolve; });
      test.job = { id: args.jobId, sourceTabId: args.tabId, connectionId: "dev", connectionRevision: 1,
        sessionId: args.sessionId, database: "orders", schema: "public", table: "items", role: "reader",
        format: args.format, scope: "Entire table", destination: "Exports/test-items.csv", phase: "streaming",
        rows: "2", bytes: "18", startedAtMs: Date.now(), elapsedMs: 100, message: null, statementCompleted: false, transaction: null };
      return structuredClone(test.job);
    }
    if (cmd === "export_cancel") {
      if (args.jobId !== test.job.id) throw Error("Wrong cancellation");
      const phase = await new Promise(resolve => { test.cancelled = resolve; });
      test.phase = "published";
      test.offline = true;
      return { ...test.job, phase };
    }
    if (cmd === "export_check") {
      if (args.jobId !== test.job.id) throw Error("Wrong job");
      await new Promise(resolve => { test.checked = resolve; });
      test.phase = "published";
      test.offline = true;
      return { ...test.job, phase: test.phase };
    }
    if (cmd === "export_list") {
      test.reads++;
      if (test.offline) throw Error("Journal temporarily unavailable");
      const snapshot = test.job ? [{ ...test.job, phase: test.phase }] : [];
      if (test.hold) {
        test.hold = false;
        await new Promise(resolve => { test.release = resolve; });
      }
      return snapshot;
    }
    return invoke(cmd, args, options);
  };
}

export async function verifyExportHistory(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1366, height: 768 } });
  watch(page);
  const button = (root, name) => root.getByRole("button", { name, exact: true });
  const dock = page.getByRole("region", { name: "Background jobs", exact: true });
  const active = button(page, "Activity").locator(".window-job-count");
  const readCount = () => page.evaluate(() => window.host.history.reads);
  const settled = () => page.evaluate(() => new Promise(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  try {
    await page.addInitScript({
      content: "window.hostCloseFixture=true;(" + multiHost.toString() + ")();(" + heldExports.toString() + ")();",
    });
    await page.goto(origin);
    const tree = page.getByRole("complementary", { name: "Explorer" });
    const strip = page.getByRole("tablist", { name: "Workspace documents" });
    for (const name of ["Orders prod", "Orders dev"]) {
      const title = page.getByRole("button", { name: new RegExp("^" + name) });
      const item = tree.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li").filter({ has: title });
      await item.getByRole("button", { name: new RegExp("^" + name) }).click();
      for (const row of ["orders", "public", "items"]) await button(item, row).click();
      await strip.getByRole("tab", { name: new RegExp("items.*" + name), selected: true }).waitFor();
    }
    await settled();
    // Hidden windows do no work. Returning to a window or focusing it
    // should request a single snapshot for both panes and the rail.
    const hidden = await readCount();
    await page.evaluate(() => {
      Object.defineProperty(document, "hidden", { configurable: true, value: true });
      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
      window.dispatchEvent(new Event("focus"));
    });
    await settled();
    assert.equal(await readCount(), hidden);
    await page.evaluate(() => {
      delete document.hidden;
      delete document.visibilityState;
      document.dispatchEvent(new Event("visibilitychange"));
    });
    await settled();
    assert.equal(await readCount() - hidden, 1);
    const before = await readCount();
    await page.evaluate(() => window.dispatchEvent(new Event("focus")));
    await settled();
    assert.equal(await readCount() - before, 1, "One history read on focus, independent of the pane count");
    await button(page, "Export…").click();
    const setup = page.getByRole("dialog", { name: "Export table" });
    await button(setup, "Choose destination…").click();
    await button(setup, "Start export").click();
    await page.waitForFunction(() => !!window.host.history.accept);
    // Switch panes before the start is admitted. The new pane's list
    // captures an empty journal and returns after the start succeeds.
    await page.evaluate(() => { window.host.history.hold = true; });
    await strip.getByRole("tab", { name: /items.*Orders prod/ }).click();
    await page.waitForFunction(() => !!window.host.history.release);
    await page.evaluate(() => window.host.history.accept());
    await active.waitFor({ timeout: 3500 });
    await dock.getByText("1 active").waitFor();
    await page.evaluate(() => window.host.history.release());
    await settled();
    assert.equal(await active.innerText(), "1");
    // A different process can change the journal while this window is
    // still reading it. The rail must adopt the new pane's snapshot too.
    await page.evaluate(() => {
      delete window.host.history.release;
      window.host.history.hold = true;
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForFunction(() => !!window.host.history.release);
    await page.evaluate(() => { window.host.history.phase = "publication_unconfirmed"; });
    await strip.getByRole("tab", { name: /items.*Orders dev/ }).click();
    await dock.getByText("1 recent").waitFor();
    await active.waitFor({ state: "detached" });
    await page.evaluate(() => window.host.history.release());
    await settled();
    assert.equal(await active.count(), 0);

    // Opening Activity while a file check is running repeats the old
    // phase. The subsequent read fails, but both views know the outcome.
    const check = button(dock, "Check local files");
    await check.click();
    await page.waitForFunction(() => !!window.host.history.checked);
    await button(page, "Activity").click();
    const history = page.getByRole("region", { name: "Local export history", exact: true });
    await history.getByRole("button", { name: /test-items\.csv.*Publication unconfirmed/ }).waitFor();
    await settled();
    assert.equal(await check.isDisabled(), true);
    await page.evaluate(() => window.host.history.checked());
    const warning = /Local job history is unavailable/;
    await history.getByText(warning).waitFor();
    await history.getByRole("button", { name: /test-items\.csv.*File published/ }).waitFor();
    await dock.getByText("File published", { exact: true }).waitFor();
    assert.equal(await check.count(), 0);
    await page.evaluate(() => { window.host.history.offline = false; });
    await button(history, "Refresh job history").click();
    await history.getByText(warning).waitFor({ state: "detached" });
    // A cancellation can lose the race to publication. Whichever reply
    // carries that outcome must win, even when the next list fails.
    for (const publishedFirst of [false, true]) {
      await page.evaluate(id => {
        const test = window.host.history;
        test.offline = false;
        delete test.cancelled;
        test.job = { ...test.job, id };
        test.phase = "streaming";
      }, publishedFirst ? "second" : "first");
      const cancel = button(dock, "Cancel export");
      await button(history, "Refresh job history").click();
      await cancel.click();
      await page.waitForFunction(() => !!window.host.history.cancelled);
      if (publishedFirst) await page.evaluate(() => { window.host.history.phase = "published"; });
      const count = await readCount();
      await button(history, "Refresh job history").click();
      await page.waitForFunction(n => window.host.history.reads > n, count);
      await settled();
      if (publishedFirst) await dock.getByText("File published", { exact: true }).waitFor();
      else assert.equal(await cancel.isDisabled(), true);
      await page.evaluate(first => window.host.history.cancelled(first ? "cancelling" : "published"), publishedFirst);
      await history.getByText(warning).waitFor();
      await dock.getByText("File published", { exact: true }).waitFor();
      assert.equal(await cancel.count(), 0);
    }
    assert.deepEqual(await page.evaluate(() => window.host.history.actions),
      ["export_start", "export_check", "export_cancel", "export_cancel"]);
  } finally {
    await page.close();
  }
}
