import assert from "node:assert/strict";

function bridge() {
  window.isTauri = true;
  const saved = () => JSON.parse(sessionStorage.getItem("snapshot-test-receipts") ?? "[]");
  const state = window.snapshotFixture = { phase: "capturing", mode: "", calls: [], revision: 3, offline: false };
  const target = { connectionId: "saved-pg", connectionRevision: 3, sessionId: "catalog-session", connectionName: "Fixture staging", database: "fixture_db", schema: "public",
    host: "127.0.0.1", port: 15432, engine: "PostgreSQL 16.16", transaction: "Idle", environment: "Staging", environmentLaunched: false };
  const readJobs = () => JSON.parse(sessionStorage.getItem("snapshot-test-jobs") ?? "{}");
  const writeJobs = j => sessionStorage.setItem("snapshot-test-jobs", JSON.stringify(j));
  const error = kind => ({ kind, message: "Native snapshot " + kind, sqlstate: kind === "denied" ? "42501" : null });
  const table = name => ({ name, columnCount: 2, keyCount: 1, indexCount: 1 });
  window.__TAURI_INTERNALS__ = {
    async invoke(command, args = {}) {
      state.calls.push({ command, args: structuredClone(args) });
      if (command === "workbench_context") {
        state.revision = Number(sessionStorage.getItem("snapshot-test-revision") || 3);
        state.offline = sessionStorage.getItem("snapshot-test-offline") === "yes";
        return state.offline ? { state: "disconnected" } : { state: "connected", target: { ...target, connectionRevision: state.revision } };
      }
      if (command === "profiles_list") return [];
      if (command === "export_jobs_list" || command === "shell_ready") return [];
      if (command === "schema_objects") return { context: { ...target, connectionRevision: state.revision, operationId: "schema-read" }, schema: "public", objects: [], nextAfter: null };
      if (command === "snapshot_schemas") return { ...args, names: args.after ? ["dispatch"] : ["audit", "public"], nextAfter: args.after ? null : "public" };
      if (command === "snapshot_start") {
        const jobs = readJobs();
        jobs[args.requestId] ??= { requestId: args.requestId, sessionId: args.sessionId, schema: args.schema, phase: "capturing", receipt: null, error: null };
        writeJobs(jobs);
        if (state.mode === "lost") { state.mode = ""; throw Error("reply lost"); }
        return jobs[args.requestId];
      }
      if (command === "snapshot_status" || command === "snapshot_cancel") {
        const jobs = readJobs(), j = jobs[args.requestId];
        if (!j || j.sessionId !== args.sessionId) throw error("invalid");
        if (j.phase === "capturing") {
          if (command === "snapshot_cancel") j.phase = "cancelled";
          else if (["denied", "interrupted", "limit"].includes(state.phase)) {
            j.phase = "failed"; j.error = error(state.phase);
          } else if (state.phase !== "capturing") {
            const previous = saved().find(r => r.schema === j.schema && r.connectionRevision === state.revision);
            const r = { id: crypto.randomUUID(), sequence: (previous?.sequence ?? 0) + 1, previousSequence: previous?.sequence ?? null,
              previousFingerprint: previous?.fingerprint ?? null, connectionId: target.connectionId, connectionRevision: state.revision, connectionName: target.connectionName,
              database: target.database, schema: j.schema, role: "reader", server: "PostgreSQL 16.16", capturedAt: new Date().toISOString(),
              formatVersion: 1, fingerprint: (state.phase === "changed" ? "b" : "a").repeat(64),
              coverage: state.phase === "limited" ? "limited" : "captured_scope", tableCount: 3, definitionCount: 12 };
            j.phase = "completed"; j.receipt = r;
            sessionStorage.setItem("snapshot-test-receipts", JSON.stringify([r, ...saved()]));
          }
        }
        writeJobs(jobs); return j;
      }
      if (command === "snapshot_list") {
        const rows = saved().filter(r => (!args.connectionId || args.connectionId === r.connectionId) && (!args.schema || args.schema === r.schema));
        const index = args.offset ? 2 : 0;
        return { offset: args.offset, items: rows.slice(index, index + 2), nextOffset: rows.length > 2 && !index ? 90 : null };
      }
      if (command === "snapshot_tables") return { ...args, items: args.offset ? [table("select")] : [table("Order Lines"), table("shipments")], nextOffset: args.offset ? null : 2 };
      if (command === "snapshot_definitions") {
        const r = saved().find(r => r.id === args.snapshotId);
        const ret = { ...args, columns: [], keys: [], indexes: [], nextOffset: null };
        if (args.section === "columns") {
          ret.columns = args.offset ? [{ name: "lower value", nativeType: "numeric(18,2)", nullable: true, defaultExpression: null }]
            : [{ name: "quantity", nativeType: "integer", nullable: false, defaultExpression: r.fingerprint[0] === "b" ? "2" : "1" }];
          ret.nextOffset = args.offset ? null : 1;
        } else if (args.section === "keys") ret.keys = [{ name: "FK pair", kind: "foreign", definition: r.coverage === "limited" ? null : 'FOREIGN KEY ("Order ID", "Line No") REFERENCES dispatch."Order Lines"("Order ID", "Line No")' }];
        else ret.indexes = [{ name: "priority index", definition: 'CREATE INDEX "priority index" ON dispatch.shipments USING btree (quantity DESC)' }];
        if (state.mode === "delayed" && args.table === "shipments" && args.section === "indexes") {
          state.mode = ""; await new Promise(resolve => setTimeout(resolve, 450));
        }
        return ret;
      }
      throw Error("Unknown command " + command);
    },
  };
}

export async function verifySchemaSnapshots(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(bridge);
  const b = (name, parent = page) => parent.getByRole("button", { name, exact: true });
  const panel = page.getByRole("region", { name: "PostgreSQL schema snapshots" });
  const state = (key, value) => page.evaluate(([k, v]) => { window.snapshotFixture[k] = v; }, [key, value]);
  const calls = cmd => page.evaluate(c => window.snapshotFixture.calls.filter(r => r.command === c).map(r => r.args), cmd);
  const note = s => panel.getByText(s, { exact: true }).first().waitFor();
  const start = async (action = "Capture again…") => {
    await b(action, panel).click();
    const d = page.getByRole("dialog", { name: "Capture schema snapshot" });
    await b("Capture snapshot", d).click();
  };
  async function schema(name = "dispatch") {
    if (name !== "public") {
      await b("Browse schemas").click();
      await b("Next", page.getByRole("navigation", { name: "Schema pages" })).click();
    }
    await b(name, page.getByRole("complementary", { name: "Workspace navigation" })).click();
  }
  function pageNav(name, label) { return b(label, panel.getByRole("navigation", { name })); }
  try {
    await page.goto(origin);
    await schema();
    assert.equal((await calls("snapshot_start")).length, 0);
    await b("Capture snapshot…", panel).click();
    await b("Cancel", page.getByRole("dialog")).click();
    assert.equal((await calls("snapshot_start")).length, 0);
    await start("Capture snapshot…");
    await note("Capturing schema…");
    await state("phase", "baseline");
    await panel.getByRole("heading", { name: 'dispatch."Order Lines"' }).waitFor();
    const selects = panel.getByRole("combobox", { name: "Saved captures" });
    const baseline = await selects.inputValue();
    assert.equal((await calls("snapshot_start"))[0].schema, "dispatch");
    await note("quantity");
    await pageNav("Columns pages", "Next").click();
    await note('"lower value"');
    await b("Keys", panel).click();
    await note('"FK pair"');
    await b("shipments", panel).click();
    await state("mode", "delayed");
    await b("Indexes", panel).click();
    await b("Columns", panel).click();
    await note("quantity");
    await pageNav("Captured table pages", "Next").click();
    await b('"select"', panel).waitFor();
    await pageNav("Captured table pages", "Previous").click();
    await b("Indexes", panel).click();
    await note('CREATE INDEX "priority index" ON dispatch.shipments USING btree (quantity DESC)');
    await b("SHA-256 " + "a".repeat(12) + "…", panel).click();
    await note("a".repeat(64));
    for (const [width, height] of [[360,640],[390,700],[620,720],[760,500],[820,680],[1050,760],[1440,900]]) {
      await page.setViewportSize({ width, height });
      const action = await b("Capture again…", panel).boundingBox();
      assert.ok(action && action.x >= 0 && action.x + action.width <= width + 1 && action.y >= 0);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    }
    await state("phase", "baseline"); await start();
    await note("Same captured metadata as snapshot 01");
    await state("phase", "changed"); await start();
    await note("Metadata changed since snapshot 02");
    await note("2");
    await pageNav("Saved capture pages", "Next").click();
    assert.equal(await selects.inputValue(), baseline);
    await note("1");
    await pageNav("Saved capture pages", "Previous").click();
    await state("phase", "capturing"); await start();
    await b("Cancel capture", panel).click();
    await note("Capture cancelled");
    for (const [phase, title] of [["denied","Schema access denied"],["limit","Capture exceeded its limit"],["interrupted","Capture interrupted"]]) {
      await state("phase", phase); await start(); await note(title);
    }
    await state("mode","lost"); await state("phase","limited"); await start();
    await note("Capture status unconfirmed");
    const count = (await calls("snapshot_start")).length;
    await b("Check capture status").click();
    await note("Definition unavailable for this login");
    assert.equal((await calls("snapshot_start")).length, count);
    await state("phase","capturing"); await start(); await note("Capturing schema…");
    await page.reload(); await schema(); await state("phase","baseline");
    await b("Saved captures", panel).click();
    await note("Same captured metadata as snapshot 04");
    assert.equal((await calls("snapshot_start")).length, 0);
    await page.evaluate(() => sessionStorage.setItem("snapshot-test-revision","4"));
    await page.reload(); await schema(); await b("Saved captures", panel).click();
    await note("Earlier connection revision");
    await b("Open current profile", panel).click();
    await b("Capture snapshot…", panel).waitFor();
    await schema("public"); await state("phase", "baseline"); await start("Capture snapshot…");
    await panel.getByRole("heading", { name: 'public."Order Lines"' }).waitFor();
    assert.equal((await calls("snapshot_start")).at(-1).schema, "public");
    await page.evaluate(() => sessionStorage.setItem("snapshot-test-offline","yes"));
    await page.reload(); await b("Saved schema snapshots").click();
    await note("Saved observation"); await note("quantity");
    assert.equal((await calls("snapshot_start")).length, 0);
    assert.equal((await calls("snapshot_list")).at(-1).connectionId, null);
    assert.equal(await b("Capture again…").count(), 0);
    console.log("PostgreSQL schema snapshots passed · two live schemas, native definition paging, drift, exact keywords, restricted visibility, cancellation, recovered replies, offline and earlier revisions at seven viewport sizes.");
  } finally { await page.close(); }
}
