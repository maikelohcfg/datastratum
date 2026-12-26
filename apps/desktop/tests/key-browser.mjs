import assert from "node:assert/strict";

export function keyHost(engine) {
  window.isTauri = true;
  const f = window.keyFixture = { mode: "ordinary", calls: [], inspectMode: "ordinary", pausedRead: false, pausedScan: false, offline: false };
  const target = { sessionId: "keys-1", connectionId: "fixture-keys", connectionRevision: 1, environmentLaunched: true, engine,
    connectionName: "Commerce cache", environment: "development", host: "localhost", port: engine.startsWith("Valkey") ? 16380 : 16379, database: "0", schema: "", transaction: "Idle" };
  const bytes = s => [...new TextEncoder().encode(s)], key = [...bytes("ds:fixture:bin:"),0,255], value = [0,255,65,13,10,128,0,127];
  const first = [bytes("ds:list"), key, bytes("ds:text"), [], bytes("ds:empty"), bytes("ds:prefix"), bytes("  \\")];
  const num = v => ({ kind: "value", value: v }), error = code => ({ kind: "error", code }), range = (v, more = false) => ({ kind: "bytes", bytes: v, more });
  let retained = null, sequence = 0;
  const issue = (kind, code = null) => ({ kind, code, message: kind === "session_ended" ? "The native key session ended." : "This fixture read is unavailable." });
  f.replaceSession = () => { target.sessionId = "keys-" + ++sequence + "-external"; retained = null; window.dispatchEvent(new Event("focus")); };
  f.replaceDatabase = () => { target.database = "4"; f.replaceSession(); };
  f.failContext = () => { f.unavailableContext = true; window.dispatchEvent(new Event("focus")); };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  const callbacks = new Map();
  window.__TAURI_INTERNALS__ = {
    transformCallback(callback) { const id = callbacks.size+1; callbacks.set(id,callback); return id; },
    async invoke(command, args = {}) {
    if (command === "plugin:event|unlisten") return;
    if (command === "plugin:event|listen") {
      if (args.event === "workbench-menu") f.menu = payload => callbacks.get(args.handler)?.({payload});
      return args.handler;
    }
    f.calls.push({ command, args: structuredClone(args) });
    if (command === "workbench_context") {
      if (f.unavailableContext || f.initialError) throw { engine: target.engine.startsWith("Valkey") ? "valkey" : "redis", message: "The native credential could not open this fixture." };
      return { state: "connected", target: structuredClone(target) };
    }
    if (command === "shell_ready") return;
    if (args.sessionId !== target.sessionId) throw issue("stale");
    if (command === "key_reopen") {
      if (f.rejectReopen) throw issue("read");
      const next = { ...target, sessionId: "keys-" + ++sequence + "-reopened", database: f.wrongReopen ? "9" : target.database };
      if (!f.wrongReopen) { target.sessionId = next.sessionId; f.offline = false; f.unavailableContext = false; retained = null; }
      return next;
    }
    if (f.offline) throw issue("session_ended", f.offlineCode ?? null);
    if (command === "key_scan_start" || command === "key_scan_next") {
      if (f.mode === "denied") throw issue("denied", "NOPERM");
      const isNext = command === "key_scan_next";
      if (isNext && (!retained || retained.generation !== args.generation || retained.pageId !== args.pageId || retained.end !== "more")) throw issue("stale");
      const batch = isNext ? retained.batch + 1 : 1;
      let keys = batch === 1 ? first : batch === 2 ? [] : [key, key, bytes("ds:text")], end = batch < 3 ? "more" : "complete";
      if (f.mode === "empty") { keys = []; end = "complete"; }
      if (f.mode === "entry_limit") { keys = Array.from({ length: 256 }, (_, i) => bytes("k" + i)); end = f.mode; }
      if (f.mode === "key_limit") { keys = [key]; end = f.mode; }
      if (f.mode === "byte_limit") { keys = Array.from({ length: 32 }, () => Array(4096).fill(92)); end = f.mode; }
      const p = { sessionId: args.sessionId, generation: args.generation, batch, pageId: "opaque-" + ++sequence, keys, end };
      retained = p;
      if (f.pausedScan) { f.pausedScan = false; await new Promise(resolve => { f.releaseScan = resolve; }); }
      if (f.mode === "bad-page") return { ...p, sessionId: "wrong-owner" };
      return structuredClone(p);
    }
    if (command !== "key_inspect") throw Error("Unexpected key IPC " + command);
    if (!retained || retained.pageId !== args.pageId || retained.generation !== args.generation || !(args.index in retained.keys)) throw issue("stale");
    const id = retained.keys[args.index], name = new TextDecoder().decode(Uint8Array.from(id)), mode = f.inspectMode;
    let keyType = num(name === "ds:list" ? "list" : "string"), ttl = num("-1"), v = range(value);
    if (name === "ds:list") { ttl = num("59420"); v = { kind: "skipped" }; }
    if (name === "ds:text") { ttl = num("9007199254741005"); v = range(bytes("\uFEFFA\n\\\t\u202eB")); }
    if (!id.length) { ttl = num("0"); v = range(bytes("empty key")); }
    if (name === "ds:empty") v = range([]);
    if (name === "ds:prefix") v = range(Array(4096).fill(97), true);
    if (mode === "prefix-cut") v = range([...Array(4095).fill(97),0xe2], true);
    if (mode === "missing") { keyType = num("none"); ttl = num("-2"); v = { kind: "skipped" }; }
    if (mode === "recreated-after-ttl") ttl = num("-2");
    if (mode === "recreated-after-type") { keyType = num("none"); v = { kind: "skipped" }; }
    if (mode === "changed") v = error("WRONGTYPE");
    if (mode === "hash") { keyType = num("hash"); v = { kind: "skipped" }; }
    if (mode === "type-denied") { keyType = error("NOPERM"); v = { kind: "skipped" }; }
    if (mode === "ttl-denied") ttl = error("NOPERM");
    if (mode === "read-denied") v = error("NOPERM");
    if (mode === "stale") throw issue("stale");
    if (mode === "read-failed") throw issue("read", "LOADING");
    const result = { ...args, keyType, ttl, value: v };
    if (f.pausedRead) { f.pausedRead = false; await new Promise(resolve => { f.releaseRead = resolve; }); }
    if (mode === "bad-inspection") result.index = 250;
    return result;
  } };
}

export async function verifyKeyBrowser(browser, origin, watch) {
  for (const engine of ["Redis 7.4.12", "Valkey 8.1.3"]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } }); watch(page);
    try {
      await page.addInitScript(keyHost, engine); await page.goto(origin);
      const button = name => page.getByRole("button", { name, exact: true }), tab = name => page.getByRole("tab", { name, exact: true });
      const heading = name => page.getByRole("heading", { name, exact: true }).waitFor();
      const list = page.getByRole("listbox", { name: "Returned keys" }), option = name => list.getByRole("option", { name, exact: true });
      const text = id => page.locator("#" + id).textContent(), check = (id, expected) => page.waitForFunction(([id, s]) => document.getElementById(id)?.textContent === s, [id, expected]);
      const count = command => page.evaluate(cmd => window.keyFixture.calls.filter(c => c.command === cmd).length, command);
      const settings = next => page.evaluate(v => Object.assign(window.keyFixture, v), next);
      const prefix = "ds:fixture:bin:\\x00\\xFF", binary = option(prefix + ", 17 bytes");
      const begin = async () => { await button("Start scan").click(); await check("batch-label", "Batch 1 · Server return order"); };
      const restart = async mode => { await settings({ mode }); await button("Restart scan").click(); await check("batch-label", "Batch 1 · Server return order"); };
      const again = async mode => { await settings({ inspectMode: mode }); await button("Inspect again").click(); };
      const valueTable = page.getByRole("table", { name: "Returned hexadecimal bytes" });
      await heading("Scan this database"); await check("cursor-label", "Ready to scan");
      await page.waitForFunction(() => window.keyFixture.calls.some(c => c.command === "shell_ready" && c.args.firstObject === "ready-to-scan"));
      assert.equal(await count("key_scan_start"), 0); assert.equal(await count("key_inspect"), 0);
      await page.getByLabel("Key browser target").getByText(engine, { exact: true }).waitFor();
      await page.evaluate(() => window.keyFixture.menu("export"));
      await page.getByText(/This command is unavailable/).waitFor();
      await button("Dismiss").click();
      assert.equal(await count("key_scan_start"), 0);
      await page.keyboard.press("Control+k"); const menu = page.getByRole("dialog", { name: "Key browser commands" });
      await menu.getByRole("button", { name: "Start scan" }).click(); await check("page-count", "7 key entries returned"); await heading("Select a key");
      await page.waitForFunction(() => window.keyFixture.calls.some(c => c.command === "shell_ready" && c.args.firstObject?.startsWith("opaque-")));
      assert.equal(await count("key_inspect"), 0); assert.equal(await count("key_scan_start"), 1);
      const order = await list.getByRole("option").evaluateAll(nodes => nodes.map(n => n.getAttribute("aria-label")));
      assert.deepEqual(order.slice(0, 4), ["ds:list, 7 bytes", prefix + ", 17 bytes", "ds:text, 7 bytes", "Empty key, 0 bytes"]);
      await list.getByRole("option").first().focus(); await page.keyboard.press("End");
      assert.equal(await page.evaluate(() => document.activeElement.getAttribute("aria-label")), "  \\\\, 3 bytes");
      await page.keyboard.press("Home"); await page.keyboard.press("Enter"); await check("type-label", "list"); await check("ttl-label", "59,420 ms");
      await page.keyboard.press("Escape"); assert.ok(await list.getByRole("option").first().evaluate(e => e === document.activeElement));
      await page.keyboard.press("ArrowDown"); await page.keyboard.press("Enter"); await check("key-name", prefix);
      await check("ttl-reply", "PTTL → -1"); await check("value-caption", "8 bytes returned");
      const tableCell = valueTable.getByRole("row").nth(1).getByRole("cell").nth(1); assert.equal(await tableCell.innerText(), "00 FF 41 0D 0A 80 00 7F");
      await page.locator("#raw-key summary").click(); assert.equal(await text("raw-hex"), "64 73 3A 66 69 78 74 75 72 65 3A 62 69 6E 3A 00 FF");
      assert.equal(await text("raw-base"), Buffer.from("64733a666978747572653a62696e3a00ff", "hex").toString("base64"));
      assert.ok(await tab("UTF-8").isDisabled());
      await tab("Hex").press("ArrowRight"); assert.equal(await text("bytes-panel"), "AP9BDQqAAH8="); await tab("Base64").press("ArrowRight");
      assert.equal(await tab("Hex").getAttribute("aria-selected"), "true");
      const first = await page.evaluate(() => window.keyFixture.calls.find(c => c.command === "key_scan_start").args);
      assert.deepEqual(Object.keys(first).sort(), ["generation", "sessionId"]);
      const inspected = await page.evaluate(() => window.keyFixture.calls.filter(c => c.command === "key_inspect").at(-1).args);
      assert.deepEqual(Object.keys(inspected).sort(), ["generation", "index", "pageId", "sessionId"]); assert.equal(inspected.index, 1);

      await button("Scan next").click(); await heading("Empty batch"); await check("cursor-label", "Cursor available");
      assert.equal(await list.getByRole("option").count(), 0); assert.equal(await page.locator("#evidence").count(), 0);
      await button("Scan next").click(); await check("batch-label", "Batch 3 · Server return order"); await check("cursor-label", "Scan complete");
      assert.equal(await binary.count(), 2); assert.ok(await button("Scan next").isDisabled()); await binary.last().click(); await check("type-label", "string");
      assert.equal(await page.evaluate(() => window.keyFixture.calls.filter(c => c.command === "key_inspect").at(-1).args.index), 1);
      await restart("ordinary");
      assert.ok(await page.evaluate(() => { const c = window.keyFixture.calls.filter(c => c.command === "key_scan_start"); return c.at(-1).args.generation > c[0].args.generation; }));
      if (engine.startsWith("Valkey")) { await binary.click(); await check("value-caption", "8 bytes returned"); continue; }

      await option("ds:text, 7 bytes").click(); await check("ttl-label", "≈ 104249991 d 8 h");
      await check("ttl-reply", "PTTL → 9007199254741005");
      await tab("UTF-8").click(); assert.equal(await text("bytes-panel"), "\\u{FEFF}A\\n\\\\\\t\\u{202E}B");
      await option("Empty key, 0 bytes").click(); await check("ttl-label", "0 ms"); await page.locator("#raw-key summary").click(); await check("raw-base", "0 bytes");
      await tab("UTF-8").click(); await check("bytes-panel", "empty key");
      await option("ds:empty, 8 bytes").click(); await check("value-caption", "0 bytes returned"); await page.getByText(/empty string and a key that disappeared/).waitFor();
      await option("ds:prefix, 9 bytes").click(); await check("value-caption", "First 4,096 bytes · More bytes observed");
      assert.equal(await valueTable.locator("tbody tr").count(), 512); await tab("Base64").click(); assert.equal(await text("bytes-panel"), Buffer.alloc(4096,97).toString("base64"));
      await again("prefix-cut"); await valueTable.waitFor(); assert.ok(await tab("UTF-8").isDisabled());
      await settings({ inspectMode: "ordinary" }); await binary.click(); await check("key-name", prefix);
      await again("type-denied"); await check("type-reply", "TYPE → NOPERM"); await check("ttl-reply", "PTTL → -1"); assert.equal(await page.locator("#bytes-panel").count(), 0);
      await again("ttl-denied"); await check("ttl-reply", "PTTL → NOPERM"); await valueTable.waitFor();
      await again("read-denied"); await check("value-caption", "Request denied"); await page.getByText("GETRANGE permission denied · NOPERM").waitFor(); assert.equal(await page.locator("#bytes-panel").count(), 0);
      await again("changed"); await page.getByText("Type changed during inspection", { exact: true }).waitFor();
      await again("hash"); await check("type-label", "hash"); await page.getByText("Native hash key").waitFor();
      await again("missing"); await check("type-reply", "TYPE → none"); await check("ttl-reply", "PTTL → -2"); await page.getByText("Key no longer present", { exact: true }).waitFor();
      await again("recreated-after-ttl"); await page.getByText("PTTL found no key. GETRANGE then returned value bytes.").waitFor(); await valueTable.waitFor();
      await again("recreated-after-type"); await page.getByText("TYPE found no key. PTTL then observed an existing key.").waitFor(); await check("ttl-label", "Persistent");
      await again("bad-inspection"); await heading("Key inspection failed"); assert.equal(await page.locator("#bytes-panel").count(), 0);
      await again("ordinary"); await valueTable.waitFor();
      // A later selection and a new scan both retire an unrelated delayed inspector reply.
      await settings({ pausedRead: true, inspectMode: "read-denied" }); await button("Inspect again").click();
      await page.waitForFunction(() => typeof window.keyFixture.releaseRead === "function"); await settings({ inspectMode: "ordinary" });
      await option("ds:text, 7 bytes").click(); await check("key-name", "ds:text");
      await page.evaluate(() => { window.keyFixture.releaseRead(); delete window.keyFixture.releaseRead; }); await check("key-name", "ds:text");
      await settings({ pausedRead: true }); await binary.click(); await page.waitForFunction(() => typeof window.keyFixture.releaseRead === "function");
      await restart("ordinary"); await page.evaluate(() => window.keyFixture.releaseRead()); await heading("Select a key");
      await binary.click(); await check("key-name", prefix);
      await again("stale"); await heading("This scan is no longer current"); assert.equal(await button("Open new session").count(), 0);
      await settings({ inspectMode: "ordinary" }); await restart("empty"); await heading("No keys returned"); assert.ok(await button("Scan next").isDisabled());
      for (const [mode, n, label] of [["entry_limit",256,/exceeded 256/],["key_limit",1,/4 KiB key limit/],["byte_limit",32,/128 KiB batch budget/]]) {
        await restart(mode); await heading("Scan stopped at a limit"); await page.getByText(label).waitFor();
        assert.equal(await list.getByRole("option").count(), n); assert.ok(await button("Scan next").isDisabled()); await check("page-count", n + (n === 1 ? " key entry retained" : " key entries retained"));
        await list.getByRole("option").first().click(); await check("type-label", "string");
      }
      await settings({ mode: "denied" }); await button("Restart scan").click(); await heading("SCAN permission denied"); await check("page-count", "NOPERM"); assert.equal(await list.getByRole("option").count(), 0);
      await settings({ mode: "bad-page" }); await button("Restart scan").click(); await heading("Key scan failed"); assert.equal(await list.getByRole("option").count(), 0);
      await restart("ordinary"); await binary.click(); await check("key-name", prefix);
      for (const [width, height] of [[1440,900],[1100,760],[980,700],[821,540],[760,500],[390,844],[390,700]]) {
        await page.setViewportSize({ width, height });
        assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1 && document.documentElement.scrollHeight <= innerHeight + 1));
        assert.deepEqual(await page.evaluate(() => [...document.querySelectorAll(".kb-body,.kb-master,.kb-inspector,.kb-inspector-scroll,#bytes-panel,.kb-identity,.kb-page,.target-bar")]
          .filter(n => n.clientWidth && n.scrollWidth > n.clientWidth + 1).map(n => n.className)), []);
        if (width <= 820) {
          await button("Back to keys").click(); await binary.waitFor(); await binary.press("Enter"); await check("type-label", "string");
          await page.locator("#raw-key summary").focus(); await page.keyboard.press("Escape"); await page.waitForFunction(() => document.activeElement.getAttribute("role") === "option");
          await binary.click(); await check("key-name", prefix);
        }
      }
      await page.setViewportSize({ width: 1440, height: 900 });
      await settings({ offline: true, offlineCode: "NOAUTH" }); await button("Inspect again").click(); await heading("This key session ended"); await check("page-count", "Cursor discarded · NOAUTH");
      assert.equal(await list.getByRole("option").count(), 0); assert.equal(await page.locator("#evidence").count(), 0); assert.ok(await button("Scan next").isDisabled());
      const lastScan = await count("key_scan_start");
      await settings({ wrongReopen:true }); await button("Open new session").click(); await page.getByText("The new session does not match the original key browser target.").waitFor();
      await settings({ wrongReopen:false }); await button("Open new session").click(); await heading("Scan this database"); assert.equal(await count("key_scan_start"), lastScan);
      await begin();
      await settings({ pausedScan: true }); await button("Scan next").click(); await heading("Scanning database 0");
      await page.evaluate(() => window.keyFixture.replaceSession()); await heading("This key session ended");
      await button("Open new session").click(); await heading("Scan this database"); await begin();
      await page.evaluate(() => window.keyFixture.releaseScan()); await check("batch-label", "Batch 1 · Server return order");
      await binary.click(); await check("key-name", prefix); await page.evaluate(() => window.keyFixture.replaceDatabase()); await heading("Scan this database");
      assert.equal(await list.getByRole("option").count(), 0); assert.equal(await page.locator("#evidence").count(), 0); await page.getByText("DB 4", { exact: true }).waitFor();
      const lastStart = await count("key_scan_start"); await page.evaluate(() => window.keyFixture.failContext()); await heading("Redis connection unavailable");
      await settings({ unavailableContext: false }); await button("Try again").click(); await heading("Scan this database");
      assert.equal(await count("key_scan_start"), lastStart);
    } finally { await page.close(); }
  }
  const configured = await browser.newPage(); watch(configured);
  try {
    await configured.addInitScript(keyHost, "Valkey (configured)"); await configured.goto(origin);
    await configured.getByLabel("Key browser target").getByText("Valkey (configured)", { exact: true }).waitFor();
    assert.equal(await configured.evaluate(() => window.keyFixture.calls.filter(c => c.command === "key_scan_start").length), 0);
  } finally { await configured.close(); }
  console.log("Redis and Valkey key browser passed · native cursor ownership, binary identity, bounded values, partial permissions, lost sessions and seven responsive layouts");
}
