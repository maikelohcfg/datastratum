import assert from "node:assert/strict";

export function savedComparison() {
  window.isTauri = true;
  const state = window.comparisonTest = { calls: [], delay: null, fail: false };
  const source = (id, values) => ({
    id, connectionName: "Staging", connectionId: "stage", database: "orders_staging", connectionRevision: 4,
    schema: "dispatch", role: "reader", server: "[127.0.0.1]:5432", capturedAt: "2026-11-27T14:07:31.000Z",
    formatVersion: 1, fingerprint: "b".repeat(64), coverage: "captured_scope", tableCount: 3, definitionCount: 9,
    sequence: 2, previousSequence: null, previousFingerprint: null, ...values,
  });
  const reference = source("dev", { connectionId: "dev", connectionName: "Development", database: "orders_dev", connectionRevision: 5, fingerprint: "a".repeat(64) });
  const receipts = [reference, source("stage"), source("same", { fingerprint: reference.fingerprint, sequence: 1 }),
    source("restricted", { coverage: "limited", role: "limited" }), source("billing", { schema: "Billing" }), source("future", { formatVersion: 2 }), source("generated", { sequence: 7 })];
  state.receipts = receipts;
  const object = (table, kind, name) => ({ table, kind, name });
  const qty = object("Order Lines", "column", "quantity"), ix = object("Order Lines", "index", "Line price lookup");
  const one = object("package_tags", "table", "package_tags"), fk = object("shipments", "key", "Order Lines FK");
  const column = (name, defaultExpression) => ({ name, defaultExpression, nullable: false, nativeType: "integer" });
  const hostile = '<img src=x onerror="throw 1">';
  const indexes = ['CREATE INDEX "Line price lookup" ON dispatch."Order Lines" USING btree ("Unit Price" DESC)',
    'CREATE INDEX "Line price lookup" ON dispatch."Order Lines" USING btree ("Unit Price")'];
  const observations = args => {
    const reverse = args.referenceId === "stage";
    if (args.targetId === "generated") return [
      { object: object("items", "column", "shared"), classification: "changed" },
      { object: object("items", "column", "id"), classification: "reference_only" },
      { object: object("items", "column", "calc"), classification: "target_only" },
    ];
    if ([args.referenceId, args.targetId].includes("same")) return [];
    if ([args.referenceId, args.targetId].includes("restricted")) return [
      { object: one, classification: "uncertain" }, { object: fk, classification: "uncertain" }];
    return [{ object: qty, classification: "changed" }, { object: one, classification: reverse ? "target_only" : "reference_only" },
      { object: ix, classification: "changed" }];
  };
  window.__TAURI_INTERNALS__ = { async invoke(cmd, args = {}) {
    state.calls.push({ cmd, args });
    if (cmd === "profiles_list" || cmd === "export_jobs_list" || cmd === "shell_ready") return [];
    if (cmd === "workbench_context") return { state: "disconnected" };
    if (cmd === "snapshot_list") {
      const start = args.offset === 0 ? 0 : 2;
      return { offset: args.offset, items: receipts.slice(start, start === 0 ? 2 : undefined), nextOffset: start === 0 ? 80 : null };
    }
    if (cmd === "snapshot_tables") return { ...args, items: [], nextOffset: null };
    if (cmd === "snapshot_definitions") {
      const reply = { ...args, columns: [], keys: [], indexes: [], nextOffset: null };
      if (args.section === "columns") {
        reply.columns = [column(args.offset ? "select" : "id", "3")]; reply.nextOffset = args.offset ? null : 1;
      }
      return reply;
    }
    if (cmd === "snapshot_compare_page") {
      if (state.fail) { state.fail = false; throw { kind: "storage", message: "The saved definitions could not be read.", sqlstate: null }; }
      const rows = observations(args), counts = { changed: 0, referenceOnly: 0, targetOnly: 0, uncertain: 0 };
      const countKey = { changed: "changed", reference_only: "referenceOnly", target_only: "targetOnly", uncertain: "uncertain" };
      rows.forEach(r => counts[countKey[r.classification]]++);
      const filtered = rows.filter(r => !args.filter || args.filter === r.classification);
      const items = filtered.slice(args.offset, args.offset + 2);
      return { ...args, counts, items, nextOffset: args.offset + items.length < filtered.length ? args.offset + items.length : null };
    }
    if (cmd === "snapshot_compare_detail") {
      const { referenceId, targetId, object: o } = args;
      const observation = observations(args).find(r => r.object.name === o.name && r.object.kind === o.kind);
      const side = id => {
        if (o.table === "items") {
          if ((o.name === "id" && id !== "dev") || (o.name === "calc" && id === "dev")) return null;
          const expression = o.name === "id" ? "GENERATED ALWAYS AS IDENTITY" :
            (o.name === "shared" && id === "dev") ? "0" : "GENERATED ALWAYS AS ((qty + 1)) STORED";
          return { kind: "column", column: { ...column(o.name, expression), nativeType: id === "dev" ? "bigint" : "integer" }, position: 2 };
        }
        if (o.kind === "column") return { kind: "column", column: column(o.name, id === "dev" ? "1" : "2"), position: 3 };
        if (o.kind === "index") return { kind: "index", index: { name: o.name, definition: indexes[id === "dev" ? 0 : 1] + " /* " + hostile + " */" } };
        if (o.kind === "key") return { kind: "key", key: { kind: "foreign", name: o.name, definition: id === "restricted" ? null : 'FOREIGN KEY ("Order ID") REFERENCES dispatch.orders(id)' } };
        return id === "dev" ? { kind: "table", table: { name: o.name, columnCount: 2, keyCount: 0, indexCount: 0 } } : null;
      };
      if (state.delay === o.kind) {
        state.delay = null;
        await new Promise(resolve => { state.release = resolve; });
      }
      return { referenceId, targetId, observation, reference: side(referenceId), target: side(targetId) };
    }
    throw Error("Unexpected command: " + cmd);
  } };
}

export async function verifySchemaComparison(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page); await page.addInitScript(savedComparison);
  const panel = page.getByRole("region", { name: "PostgreSQL schema comparison", exact: true });
  const dialog = page.getByRole("dialog", { name: "Compare saved captures" });
  const button = (name, root = page) => root.getByRole("button", { name, exact: true });
  const choose = (side, value) => dialog.getByRole("combobox", { name: side + " capture" }).selectOption(value);
  const note = (text, root = panel) => root.getByText(text, { exact: true }).first().waitFor();
  const side = name => panel.getByRole("region", { name: name + " evidence" });
  const filter = panel.getByRole("combobox", { name: "Filter differences" });
  const start = () => button("Compare captures", dialog).click();
  const change = () => button("Change captures…", panel).click();
  const nextChoices = () => button("Next", dialog.getByRole("navigation", { name: "Saved capture choices" })).click();
  const calls = () => page.evaluate(() => window.comparisonTest.calls);
  try {
    await page.goto(origin); await button("Saved schema snapshots").click();
    await button("Compare captures…").click();
    assert.equal(await dialog.getByRole("combobox", { name: "Target capture" }).evaluate(e => e === document.activeElement), true);
    await page.keyboard.press("Escape");
    assert.equal(await button("Compare captures…").evaluate(e => e === document.activeElement), true);
    await button("Compare captures…").click();
    await choose("Target", "dev"); assert.equal(await button("Compare captures", dialog).isDisabled(), true);
    await nextChoices(); await choose("Target", "billing"); await note("Choose captures with the same exact schema name.", dialog);
    await choose("Target", "future"); await note("Choose two PostgreSQL format v1 captures.", dialog);
    assert.equal((await calls()).some(c => c.cmd === "snapshot_compare_page"), false);
    await button("Previous", dialog.getByRole("navigation", { name: "Saved capture choices" })).click();
    await choose("Target", "stage"); await start();
    await note("1", side("Reference")); await note("2", side("Target")); await note("3 differences");
    const reference = panel.getByRole("region", { name: "Reference capture" });
    await reference.getByText("Capture details").click(); await note("a".repeat(64), reference);
    await button("package_tags · Reference only", panel).click(); await note("Absent from captured scope", side("Target"));
    await button("Next", side("Reference").getByRole("navigation", { name: "Columns pages" })).click();
    await note('"select"', side("Reference"));
    const children = (await calls()).filter(c => c.cmd === "snapshot_definitions" && c.args.table === "package_tags");
    assert.ok(children.length >= 2 && children.every(c => c.args.comparisonReferenceId === "dev" && c.args.comparisonTargetId === "stage"));
    await button("Next", panel.getByRole("navigation", { name: "Difference pages" })).click();
    await note('CREATE INDEX "Line price lookup" ON dispatch."Order Lines" USING btree ("Unit Price" DESC) /* <img src=x onerror="throw 1"> */');
    assert.equal(await panel.locator("img").count(), 0);
    await filter.focus(); await filter.selectOption("changed"); await note("1", side("Reference"));
    assert.equal(await filter.evaluate(e => e === document.activeElement), true);
    await page.evaluate(() => { window.comparisonTest.delay = "index"; });
    await button('"Order Lines"."Line price lookup" · Changed', panel).click();
    await page.waitForFunction(() => typeof window.comparisonTest.release === "function");
    await change(); await button("Swap reference and target", dialog).click(); await start();
    await note("2", side("Reference")); await note("1", side("Target"));
    await page.evaluate(() => window.comparisonTest.release()); await note("2", side("Reference"));
    assert.equal(await panel.getByText("CREATE INDEX", { exact: false }).count(), 0);
    for (const [width, height] of [[360,640],[390,700],[620,720],[760,500],[820,680],[1050,760],[1440,900]]) {
      await page.setViewportSize({ width, height });
      const [a,b] = await Promise.all([side("Reference").boundingBox(), side("Target").boundingBox()]);
      assert.ok(a && b && a.x >= 0 && a.x+a.width <= b.x+1 && b.x+b.width <= width+1);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      if (width <= 620) {
        const select = panel.getByRole("combobox", { name: "Select difference" });
        await select.selectOption({ label: "package_tags · Target only" }); await note("Absent from captured scope", side("Reference"));
        await select.selectOption({ label: '"Order Lines".quantity · Changed' }); await note("2", side("Reference"));
      }
    }
    await change(); await button("Swap reference and target", dialog).click(); await nextChoices(); await choose("Target", "restricted"); await start();
    await note("0 differences · 2 uncertain"); await note("Incomplete visibility"); await note("Definition unavailable for this login", side("Target"));
    await button("package_tags · Uncertain", panel).click(); await note("Visibility unavailable", side("Target"));
    await change(); await nextChoices(); await choose("Target", "generated"); await start();
    await note("GENERATED ALWAYS AS ((qty + 1)) STORED", side("Target"));
    await button("items.id · Reference only", panel).click(); await note("GENERATED ALWAYS AS IDENTITY", side("Reference"));
    await note("bigint", side("Reference")); await note("Position", side("Reference"));
    await button("Next", panel.getByRole("navigation", { name: "Difference pages" })).click();
    await button("items.calc · Target only", panel).click(); await note("GENERATED ALWAYS AS ((qty + 1)) STORED", side("Target"));
    assert.equal((await panel.innerText()).includes("DEFAULT GENERATED"), false);
    await change(); await nextChoices(); await choose("Target", "same");
    await page.evaluate(() => { window.comparisonTest.fail = true; }); await start();
    await note("Comparison unavailable"); await note("orders_staging.dispatch");
    await button("Try again", panel).click(); await note("Captured definitions match");
    await page.getByRole("tab", { name: "Schema snapshots", exact: true }).click(); await button("Compare captures…").waitFor();
    await page.getByRole("tab", { name: "Schema comparison", exact: true }).click(); await note("Captured definitions match");
    await button("Close schema comparison").click(); await button("Compare captures…").waitFor();
    assert.equal((await calls()).some(c => c.cmd === "snapshot_start" || c.cmd.includes("editor") || c.cmd.includes("connect")), false);
    console.log("PostgreSQL saved comparison passed · offline capture selection and paging, native evidence and filters, seven widths, reversal, delayed pair replies, restricted visibility, unreadable and identical captures.");
  } finally { await page.close(); }
}
