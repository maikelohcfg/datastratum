import assert from "node:assert/strict";
import { savedComparison } from "./schema-comparison-browser.mjs";

export function migrationFixture() {
  const base = window.__TAURI_INTERNALS__.invoke;
  const state = window.comparisonTest;
  const target = state.receipts.find(r => r.id === "stage");
  const newer = { ...target, id: "newer", sequence: 6, capturedAt: "2026-11-28T10:00:00Z", fingerprint: "c".repeat(64) };
  state.receipts.push(newer);
  const fixture = window.migrationTest = { stale: false, pageSize: 2, corrupt: false, corruptRisk: false, drift: false, delay: null, calls: [] };
  const column = name => ({ table: "Order Línés", kind: "column", name });
  const risk = (blocking, data = "none", destructive = false) => ({ blocking, data, destructive });
  const steps = [
    { number: 1, kind: "add_column", object: column("packing_slot"), dependsOn: [], sql: 'ALTER TABLE ONLY "dispatch"."Order Línés" ADD COLUMN "packing_slot" smallint;',
      effect: "Existing rows read NULL.", lock: "ACCESS EXCLUSIVE", preconditions: ["Confirm a free column name."], risk: risk("reads_and_writes"), transaction: 1 },
    { number: 2, kind: "create_index", object: { ...column("Packing slot lookup"), kind: "index" }, dependsOn: [1],
      sql: 'CREATE INDEX "Packing slot lookup" ON "dispatch"."Order Línés" USING btree ("packing_slot");',
      effect: "Scans the table.", lock: "SHARE through commit.", preconditions: ["Confirm the index name is free."], risk: risk("reads_and_writes", "scans"), transaction: 1 },
    { number: 3, kind: "set_default", object: column("quantity"), dependsOn: [], sql: 'ALTER TABLE ONLY "dispatch"."Order Línés" ALTER COLUMN "quantity" SET DEFAULT 1;',
      effect: "Future inserts default to 1.", lock: "ACCESS EXCLUSIVE", preconditions: ["Confirm target default 2."], risk: risk("reads_and_writes"), transaction: 1 },
  ];
  // The seeded development to staging drift, in the planner's order.
  const orders = (kind, name) => ({ table: "orders", kind, name });
  const drift = [
    ["drop_check", orders("key", "orders_status_check"), [], 'ALTER TABLE ONLY "public"."orders"\n  DROP CONSTRAINT "orders_status_check";', "Removes the target CHECK constraint.", risk("reads_and_writes", "none", true)],
    ["add_column", { table: "customers", kind: "column", name: "phone" }, [], 'ALTER TABLE ONLY "public"."customers"\n  ADD COLUMN "phone" pg_catalog.text;', "Adds a nullable text column.", risk("reads_and_writes")],
    ["build_replacement_index", orders("index", "orders_customer_lookup"), [], 'CREATE INDEX "orders_customer_lookup_ds_replacement" ON "public"."orders" USING btree ("customer_id", "placed_at" DESC);', "Builds the new definition.", risk("reads_and_writes", "scans")],
    ["drop_index", orders("index", "orders_customer_lookup"), [3], 'DROP INDEX "public"."orders_customer_lookup";', "Removes the index with the old definition.", risk("reads_and_writes", "none", true)],
    ["rename_index", orders("index", "orders_customer_lookup"), [3, 4], 'ALTER INDEX "public"."orders_customer_lookup_ds_replacement"\n  RENAME TO "orders_customer_lookup";', "Gives the replacement the reviewed name.", risk("reads_and_writes")],
    ["add_check", orders("key", "orders_status_check"), [1], 'ALTER TABLE ONLY "public"."orders"\n  ADD CONSTRAINT "orders_status_check" CHECK (("status" = ANY (ARRAY[\'open\'::pg_catalog.text, \'paid\'::pg_catalog.text]))) NOT VALID;', "Adds the CHECK constraint as NOT VALID.", risk("reads_and_writes")],
    ["validate_check", orders("key", "orders_status_check"), [6], 'ALTER TABLE ONLY "public"."orders"\n  VALIDATE CONSTRAINT "orders_status_check";', "Reads every existing row in a separate transaction.", risk("schema_changes", "validates")],
  ].map(([kind, object, dependsOn, sql, effect, r], i) => ({ number: i + 1, kind, object, dependsOn, sql, effect, risk: r,
    lock: r.blocking === "schema_changes" ? "SHARE UPDATE EXCLUSIVE · Reads and writes continue." : "ACCESS EXCLUSIVE · Concurrent reads and writes wait.",
    preconditions: ["Its definition matches the target capture."], transaction: kind === "validate_check" ? 2 : 1 }));
  const omit = (table, kind, name, classification, reason, keyKind = null) => ({ observation: { object: { table, kind, name }, classification }, reason, keyKind });
  const driftOmissions = [omit("orders", "key", "orders_number_key", "changed", "Changing a UNIQUE constraint needs a separate decision.", "unique")];
  const omissions = [omit("Order Lines", "index", "Line price lookup", "changed", "Review index replacement."),
    omit("package_tags", "table", "package_tags", "reference_only", "Evidence for recreation is incomplete.")];
  const generated = [omit("items", "column", "calc", "target_only", "Review the generation expression.")];
  fixture.sql = ["BEGIN;", ...steps.map(s => s.sql), "COMMIT;"].join("\n\n") + "\n";
  fixture.driftSql = ["BEGIN;", ...drift.slice(0, 6).map(s => s.sql), "COMMIT;"].join("\n\n") +
    "\n\n-- Runs after the first transaction commits. A failed validation leaves the constraint NOT VALID.\nBEGIN;\n\n" + drift[6].sql + "\n\nCOMMIT;";
  async function hold(which) {
    if (fixture.delay === which) {
      fixture.delay = null;
      await new Promise(resolve => { fixture.release = resolve; });
      fixture.release = null;
    }
  }
  window.__TAURI_INTERNALS__.invoke = async (cmd, args) => {
    if (!["migration_plan_page", "migration_plan_sql"].includes(cmd)) return base(cmd, args);
    fixture.calls.push({ cmd, args });
    const { referenceId, targetId, offset } = args;
    const ref = state.receipts.find(r => r.id === referenceId), dst = state.receipts.find(r => r.id === targetId);
    const mode = targetId === "stage" && fixture.stale ? "stale" : targetId === "same" ? "matching" : targetId === "restricted" ? "limited" : "ready";
    const ready = mode === "ready", deferred = targetId === "generated";
    const fingerprint = ready && !deferred ? (targetId === "newer" ? "e" : "d").repeat(64) : null;
    if (cmd === "migration_plan_sql") {
      if (!fingerprint || args.planFingerprint !== fingerprint) throw { kind: "stale", message: "Plan changed." };
      const split = fixture.sql.indexOf("CREATE INDEX");
      const boundary = new TextEncoder().encode(fixture.sql.slice(0, split)).length;
      if (offset !== 0 && offset !== boundary) throw Error("Unexpected SQL byte offset.");
      await hold(offset ? "lateSQL" : "firstSQL");
      return { ...args, text: offset ? fixture.sql.slice(split) : fixture.sql.slice(0, split), nextOffset: offset ? null : boundary };
    }
    const changes = ready && !deferred ? fixture.drift ? drift : steps : [], omitted = ready ? deferred ? generated : fixture.drift ? driftOmissions : omissions : [];
    const page = { ...args, state: mode, newerTarget: mode === "stale" ? newer : null, referenceFingerprint: ref.fingerprint, targetFingerprint: dst.fingerprint,
      planFingerprint: fingerprint, stepCount: changes.length, omissionCount: omitted.length, uncertainCount: mode === "limited" ? 2 : 0,
      destructiveSteps: changes.filter(s => s.risk.destructive).map(s => s.number), transactionCount: Math.max(0, ...changes.map(s => s.transaction)) };
    // A destructive step the page does not list must never reach review.
    if (fixture.corruptRisk) { fixture.corruptRisk = false; page.destructiveSteps = []; }
    const list = args.section === "steps" ? changes : omitted;
    const items = list.slice(offset, offset + fixture.pageSize);
    await hold("page");
    if (fixture.corrupt) { fixture.corrupt = false; page.referenceId = "wrong-pair"; }
    return { ...page, steps: args.section === "steps" ? items : [], omissions: args.section === "omissions" ? items : [],
      nextOffset: offset + items.length < list.length ? offset + items.length : null };
  };
}

// The seeded drift plan: replacement, destructive steps, risk text, two transactions and constraint omissions.
async function verifyDriftPlan(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript({ content: "(" + savedComparison.toString() + ")();(" + migrationFixture.toString() + ")();window.migrationTest.drift=true;window.migrationTest.pageSize=32;window.migrationTest.sql=window.migrationTest.driftSql;" });
  const region = (name, root = page) => root.getByRole("region", { name, exact: true });
  const button = (name, root = page) => root.getByRole("button", { name, exact: true });
  const plan = region("PostgreSQL migration plan"), compare = region("PostgreSQL schema comparison");
  const chooser = page.getByRole("dialog", { name: "Compare saved captures" });
  const note = (text, root = plan) => root.getByText(text, { exact: true }).first().waitFor();
  try {
    await page.goto(origin); await button("Saved schema snapshots").click(); await button("Compare captures…").click();
    await chooser.getByLabel("Target capture").selectOption("stage"); await button("Compare captures", chooser).click();
    await page.evaluate(() => { window.migrationTest.corruptRisk = true; });
    await button("Review migration plan", compare).click();
    await plan.getByRole("status").filter({ hasText: "Couldn’t verify this migration plan against its saved captures." }).waitFor();
    await button("Try again", plan).click();
    await plan.getByText(/^Direction · Changes the target, .+, to match the reference, .+\. The reference is only read\.$/).waitFor();
    await note("Two PostgreSQL transactions · Validation after commit");
    await note("2 steps remove target objects");
    await plan.getByText(/^Steps 1 and 4 drop a column, index or constraint on .+\. Applying this plan requires confirming these removals explicitly\.$/).waitFor();
    const list = plan.getByRole("navigation", { name: "Execution order" });
    for (const name of ["Step 1 · Drop CHECK constraint · orders_status_check · Destructive", "Step 2 · Add column · phone",
      "Step 3 · Build replacement index · orders_customer_lookup", "Step 4 · Drop index · orders_customer_lookup · Destructive",
      "Step 5 · Rename replacement index · orders_customer_lookup", "Step 6 · Add CHECK constraint · orders_status_check",
      "Step 7 · Validate CHECK constraint · orders_status_check"]) await button(name, list).waitFor();
    await button("Step 3 · Build replacement index · orders_customer_lookup", list).click();
    const detail = page.getByRole("article", { name: "Selected step" });
    for (const label of ["Blocks reads and writes", "Scans table data"]) await note(label, detail);
    assert.equal(await detail.getByText("Destructive", { exact: true }).count(), 0);
    await note("First transaction", detail);
    await button("Step 4 · Drop index · orders_customer_lookup · Destructive", list).click();
    await note("Destructive", detail); await detail.getByText(/^Applying this plan requires confirming this removal\./).waitFor();
    await button("Step 3 · Build replacement index · orders_customer_lookup", detail).waitFor();
    await button("Step 7 · Validate CHECK constraint · orders_status_check", list).click();
    for (const label of ["Blocks schema changes", "Validates existing rows", "Second transaction · Runs only after the first transaction commits"]) await note(label, detail);
    await plan.getByText(/A second transaction then validates the added CHECK constraints\./).waitFor();
    await button("Omitted 1", plan).click(); await button("Changed UNIQUE constraint · orders_number_key", plan).waitFor();
    await note("Changing a UNIQUE constraint needs a separate decision.");
    for (const [width, height] of [[360,640],[620,720],[1050,760]]) {
      await page.setViewportSize({ width, height });
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
    }
  } finally { await page.close(); }
}

export async function verifyMigrationPlan(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript({ content: "(" + savedComparison.toString() + ")();(" + migrationFixture.toString() + ")();" });
  const region = (name, root = page) => root.getByRole("region", { name, exact: true });
  const button = (name, root = page) => root.getByRole("button", { name, exact: true });
  const tab = name => page.getByRole("tab", { name, exact: true });
  const plan = region("PostgreSQL migration plan"), compare = region("PostgreSQL schema comparison");
  const chooser = page.getByRole("dialog", { name: "Compare saved captures" });
  const sql = page.getByRole("dialog", { name: "Full SQL" });
  const note = (text, root = plan) => root.getByText(text, { exact: true }).first().waitFor();
  const review = () => button("Review migration plan", compare).click();
  const change = async id => {
    await button("Change captures…", compare).click();
    if (!(await chooser.locator('option[value="' + id + '"]').count())) await button("Next", chooser).click();
    await chooser.getByLabel("Target capture").selectOption(id); await button("Compare captures", chooser).click();
  };
  try {
    await page.goto(origin); await button("Saved schema snapshots").click(); await button("Compare captures…").click();
    await chooser.getByLabel("Target capture").selectOption("stage"); await button("Compare captures", chooser).click();
    await page.evaluate(() => { window.migrationTest.corrupt = true; }); await review();
    await plan.getByRole("status").filter({ hasText: "Couldn’t verify this migration plan against its saved captures." }).waitFor();
    assert.equal(await button("View full SQL", plan).count(), 0);
    await button("Try again", plan).click(); await note("SHARE through commit.");
    await plan.getByText("Capture details and fingerprints", { exact: true }).click(); await note("a".repeat(64)); await note("b".repeat(64));
    await plan.getByText("Capture details and fingerprints", { exact: true }).click();
    await plan.getByText("Preconditions to recheck", { exact: true }).click(); await note("Confirm the index name is free.");
    await button("Step 1 · Add packing_slot", plan).click(); await note("Existing rows read NULL.");
    assert.equal(await button("Step 1 · Add column · packing_slot", plan).evaluate(e => e === document.activeElement), true);
    await button("Next", plan.getByRole("navigation", { name: "Step pages" })).click(); await note("Future inserts default to 1.");
    await button("Previous", plan.getByRole("navigation", { name: "Step pages" })).click();
    await button("Omitted 2", plan).click(); await note("Review index replacement."); await region("Target evidence", plan).getByText(/CREATE INDEX/).waitFor();
    assert.equal(await plan.locator("img").count(), 0);
    await button("Reference-only table · package_tags", plan).click(); await note("Absent from captured scope", region("Target evidence", plan));
    await button("Next", region("Reference evidence", plan)).click(); await note('"select"', region("Reference evidence", plan));
    await button("Planned steps 3", plan).click(); await button("Step 2 · Create index · Packing slot lookup", plan).click();
    for (const [width, height] of [[360,640],[390,700],[620,720],[760,500],[820,680],[1050,760],[1440,900]]) {
      await page.setViewportSize({ width, height });
      const [a,b] = await Promise.all([region("Reference capture", plan).boundingBox(), region("Target capture", plan).boundingBox()]);
      assert.ok(a && b && a.x >= 0 && a.x + a.width <= b.x + 1 && b.x + b.width <= width + 1);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), true);
      if (width <= 620) {
        const picker = plan.getByRole("combobox", { name: "Select step" });
        await picker.selectOption("2"); await button("Step 1 · Add packing_slot", plan).click(); await note("Existing rows read NULL.");
        assert.equal(await picker.evaluate(e => e === document.activeElement), true);
      }
    }
    const script = region("Complete SQL script", sql);
    await button("View full SQL", plan).click(); await script.waitFor();
    assert.equal(await script.textContent(), await page.evaluate(() => window.migrationTest.sql));
    assert.equal(await script.evaluate(e => e.childNodes.length === 1 && e.firstChild.nodeType === Node.TEXT_NODE), true);
    await page.keyboard.press("Escape"); assert.equal(await button("View full SQL", plan).evaluate(e => e === document.activeElement), true);
    await page.evaluate(() => { window.migrationTest.delay = "lateSQL"; });
    await button("View full SQL", plan).click(); await page.waitForFunction(() => !!window.migrationTest.release);
    assert.equal(await script.count(), 0);
    await page.evaluate(() => { window.migrationTest.stale = true; window.dispatchEvent(new Event("focus")); });
    await note("A newer target capture differs"); assert.equal(await sql.count(), 0);
    await page.evaluate(() => window.migrationTest.release()); assert.equal(await script.count(), 0);
    await page.evaluate(() => { window.migrationTest.stale = false; window.dispatchEvent(new Event("focus")); });
    await button("View full SQL", plan).click(); await script.waitFor();
    await page.evaluate(() => { window.migrationTest.stale = true; });
    await note("A newer target capture differs"); assert.equal(await script.count(), 0);
    assert.equal(await plan.getByRole("heading", { name: "Migration plan", exact: true }).evaluate(e => e === document.activeElement), true);
    await button("Review newer comparison", plan).click(); await button("Review migration plan", compare).waitFor();
    assert.equal(await page.evaluate(() => window.migrationTest.calls.some(c => c.args.targetId === "newer")), false);
    await page.evaluate(() => { window.migrationTest.pageSize = 1; }); await review();
    await button("Next", plan.getByRole("navigation", { name: "Step pages" })).click(); await note("SHARE through commit.");
    await button("Step 1", plan).click(); await note("Existing rows read NULL.");
    await tab("Schema comparison").click(); await change("same"); await review(); await note("No changes to plan");
    assert.equal(await button("View full SQL", plan).count(), 0); await button("Back to comparison", plan).click();
    await change("restricted"); await review(); await note("Planning needs fuller visibility"); await plan.getByText(/2 observations are uncertain/).waitFor();
    await button("Back to comparison", plan).click(); await change("generated"); await review(); await note("No supported steps");
    await note("GENERATED ALWAYS AS ((qty + 1)) STORED", region("Target evidence", plan));
    assert.equal(await button("View full SQL", plan).count(), 0);
    await tab("Schema comparison").click(); await change("stage"); await page.evaluate(() => { window.migrationTest.stale = false; window.migrationTest.delay = "page"; });
    await review(); await page.waitForFunction(() => !!window.migrationTest.release);
    await tab("Schema comparison").click(); await change("same"); await review(); await note("No changes to plan");
    await page.evaluate(() => window.migrationTest.release()); await note("No changes to plan");
    assert.equal(await button("View full SQL", plan).count(), 0);
    await button("Back to comparison", plan).click(); await button("Change captures…", compare).click();
    await button("Next", chooser).click(); await chooser.getByLabel("Reference capture").selectOption("newer");
    await button("Previous", chooser).click(); await chooser.getByLabel("Target capture").selectOption("stage");
    await button("Compare captures", chooser).click();
    await page.evaluate(() => { window.migrationTest.stale = true; }); await review();
    await plan.getByText(/The latest target is the selected reference capture/).waitFor();
    assert.equal(await button("Review newer comparison", plan).count(), 0);
    await button("Back to comparison", plan).click(); await button("Review migration plan", compare).waitFor();
    assert.equal(await page.evaluate(() => window.comparisonTest.calls.some(c => c.cmd === "snapshot_compare_page" && c.args.referenceId === c.args.targetId)), false);
    assert.equal(await page.evaluate(() => window.comparisonTest.calls.some(c => c.cmd.includes("connect") || c.cmd.includes("editor") || c.cmd === "snapshot_start")), false);
    await verifyDriftPlan(browser, origin, watch);
    console.log("PostgreSQL migration plan passed · verified pair, dependencies across pages, risk, omitted native evidence, seven widths, full UTF-8 SQL, stale draft invalidation, newer comparison, matching, limited and omission-only states.");
  } finally { await page.close(); }
}
