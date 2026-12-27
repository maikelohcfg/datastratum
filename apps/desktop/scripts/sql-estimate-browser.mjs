import assert from "node:assert/strict";
import { fileURLToPath, pathToFileURL } from "node:url";
import { installSqlFixture } from "./sql-workspace-browser.mjs";
import { button, calls, documentTab, editor, enabled, enter, focused, inspector, kind, openTab,
  selectLines, statement, value, write } from "./sql-parameters-browser.mjs";

const outside = statement("SELECT '📦', :outside::integer;", [":outside", "integer"]);
const report = statement("SELECT o.id,o.total,c.name FROM public.orders o JOIN public.customers c ON c.id=o.customer_id WHERE o.customer_id=:customer_id::bigint AND $8::text IS DISTINCT FROM :memo::text AND :customer_id::bigint > 0 ORDER BY o.placed_at DESC LIMIT 5;",
  [":customer_id", "bigint"], ["$8", "text"], [":memo", "text"], [":customer_id", "bigint"]);
const simple = "SELECT o.id,o.total,c.name FROM public.orders o JOIN public.customers c ON c.id=o.customer_id WHERE o.customer_id=16 ORDER BY o.placed_at DESC LIMIT 5;";
const tree = page => page.getByRole("tree", { name: "Estimated plan nodes" });
const planPanel = page => page.getByRole("tabpanel", { name: "Plan", exact: true });
const tab = (page, name) => page.getByRole("tab", { name, exact: true });
const estimate = page => button(page, "Estimate");
const submitted = page => calls(page, "editor_estimate");
const runs = page => calls(page, "editor_start");

// The worker, wire protocol and real planner have separate PostgreSQL tests.
// This bridge controls arrival order and uses exact structural wire values.
export function installEstimateFixture() {
  const plans = new Map();
  const node = (nodeType, startupCost, totalCost, rows, width, children = [], extra = {}) =>
    ({ nodeType, startupCost, totalCost, rows, width, operation: null, relation: null, index: null, children, ...extra });
  const customerScan = node("Index Scan", "0.28", "32.45", "10", "31", [], { relation: "orders", index: "orders_customer_lookup" });
  const customerPlan = node("Limit", "0.28", "18.05", "5", "34", [
    node("Nested Loop", "0.28", "35.83", "10", "34", [customerScan,
      node("Materialize", "0.00", "3.25", "1", "19", [
        node("Seq Scan", "0.00", "3.25", "1", "19", [], { relation: "customers" }),
      ])]),
  ]);
  const large = node("Seq Scan", "0.00", "30000000000000000.21", "9007199254740993", "8", [], { relation: "orders" });
  window.settleEstimate = (editorId, ending) => {
    const receipt = plans.get(editorId);
    if (!receipt) throw Error("Missing test estimate");
    Object.assign(receipt, { state: ending === "large" ? "completed" : ending,
      root: ending === "completed" ? customerPlan : ending === "large" ? large : null,
      sqlstate: ending === "failed" ? "22P02" : null,
      message: ending === "failed" ? "A supplied value is invalid for its PostgreSQL type." :
        ending === "cancelled" ? "The estimate was cancelled." : ending === "unavailable" ? "The original session could not be recovered." : null });
    if (ending === "unavailable") receipt.transaction = "unknown";
  };
  window.estimateBridge = async (command, args, editor, describe) => {
    const current = plans.get(editor.editorId);
    if (command === "editor_estimate_status") {
      if (window.planStatusOffline) throw "Fixture status transport unavailable.";
      const snapshot = structuredClone(current ?? null);
      if (window.planStatusOverride === "missing") return null;
      if (snapshot && window.planStatusOverride === "older") snapshot.id = "older-unrelated-estimate";
      if (snapshot && window.planStatusOverride === "foreign") snapshot.editorId = "another-editor";
      if (window.holdPlanPoll) {
        window.holdPlanPoll = false;
        await new Promise(resolve => { window.releasePlanPoll = resolve; });
      }
      return snapshot;
    }
    if (command === "editor_cancel_estimate") {
      if (current?.id !== args.estimateId) throw "Wrong estimate cancellation";
      current.state = "cancelling";
      return structuredClone(current);
    }
    if ((current?.id ?? null) !== args.previousEstimateId || editor.batch?.active) throw { kind: "rejected", message: "Stale owner." };
    if (window.nextPlanState === "reject") {
      window.nextPlanState = undefined;
      throw { kind: "rejected", message: "The fixture could not accept this estimate." };
    }
    const [description] = describe(args);
    const receipt = { id: args.requestId, editorId: editor.editorId, connectionId: editor.connectionId,
      connectionRevision: editor.connectionRevision, scope: args.scope, range: description.range,
      transaction: editor.transaction, state: "planning", root: null, sqlstate: null, message: null };
    plans.set(editor.editorId, receipt);
    const next = window.nextPlanState ?? "completed";
    window.nextPlanState = undefined;
    if (next !== "hold") window.settleEstimate(editor.editorId, next === "lost" ? "completed" : next);
    if (next === "unavailable") editor.transaction = "unknown";
    if (next === "lost") throw { kind: "unconfirmed", message: "The estimate start acknowledgement was lost." };
    return structuredClone(plans.get(editor.editorId));
  };
}

async function originalSql(page, exact) {
  await button(planPanel(page), "Estimated statement").click();
  const dialog = page.getByRole("dialog", { name: "Estimated statement", exact: true });
  const source = dialog.getByLabel("Original estimated SQL", { exact: true });
  assert.equal((await source.textContent()).trim(), exact);
  await page.keyboard.press("Escape");
  await dialog.waitFor({ state: "hidden" });
}

async function selectedReviewAndStaleness(page) {
  await openTab(page);
  await write(page, "SELECT 73;");
  await button(page, "Run all").click();
  const result = page.getByRole("gridcell", { name: "9007199254740993", exact: true });
  await result.waitFor();
  const sql = outside.text + "\n" + report.text;
  await write(page, sql);
  await selectLines(page, 2, 1);
  await estimate(page).click();
  const panel = inspector(page);
  const confirm = button(panel, "Estimate statement");
  await enabled(page, confirm, false);
  assert.equal(await kind(panel, ":outside").count(), 0);
  assert.equal(await button(panel, "Run statement").count(), 0);
  await enter(panel, ":customer_id", "9007199254740993");
  await kind(panel, "$8").selectOption({ label: "SQL NULL" });
  await enter(panel, ":memo", " Montréal / QA ");
  await value(panel, ":memo").press("Enter");
  assert.equal((await submitted(page)).length, 0);
  assert.equal((await runs(page)).length, 1);
  await button(panel, "Keep editing").click();
  await estimate(page).click();
  await enabled(page, confirm, true);
  await confirm.evaluate(el => { el.click(); el.click(); });
  await tree(page).waitFor();
  const requests = await submitted(page);
  assert.equal(requests.length, 1);
  const [request] = requests;
  assert.deepEqual([request.source, request.start, request.end, request.scope],
    [sql, outside.text.length + 1, sql.length, "selection"]);
  assert.deepEqual([request.editorId, request.sessionId, request.previousEstimateId], ["editor-1", "catalog-sql", null]);
  assert.ok(request.requestId);
  assert.deepEqual(request.bindings, [{ key: ":customer_id", value: "9007199254740993" },
    { key: "$8", value: null }, { key: ":memo", value: " Montréal / QA " }]);
  await originalSql(page, report.text);
  assert.equal(await tree(page).getByRole("treeitem").count(), 5);
  await tab(page, "Results").click();
  await result.waitFor();
  await tab(page, "Plan").click();
  await button(page, /^Parameters(?:\s*\d+)?$/).click();
  await value(panel, ":memo").fill("changed in this tab");
  await button(panel, "Close Parameters").click();
  await planPanel(page).getByText(/earlier estimate|earlier plan|input parameters have changed/i).first().waitFor();
  await originalSql(page, report.text);
  await write(page, "SELECT 74;");
  await originalSql(page, report.text);
  assert.equal((await submitted(page)).length, 1);
  assert.equal((await runs(page)).length, 1);
  assert.equal((await calls(page, "editor_estimate_json")).length, 0);
  assert.equal(await page.evaluate(() => JSON.stringify(localStorage).includes("Montréal")), false);
}

async function treeNavigationAndNarrow(page) {
  await openTab(page);
  await write(page, simple);
  await estimate(page).click();
  const nodes = tree(page).getByRole("treeitem");
  await nodes.first().waitFor();
  await nodes.first().focus();
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("ArrowRight");
  const scan = nodes.filter({ hasText: "Index Scan" });
  await focused(page, scan);
  assert.match(await scan.getAttribute("aria-label"), /32\.45/);
  const details = page.getByRole("region", { name: "Node details", exact: true });
  await details.getByText("orders_customer_lookup", { exact: true }).waitFor();
  await details.getByText("0.28", { exact: true }).waitFor();
  await button(page, "Collapse all").click();
  assert.equal(await nodes.count(), 1);
  await button(page, "Expand all").click();
  assert.equal(await nodes.count(), 5);
  // A wider fallback font on Debian exposed clipped metric names in the packaged workbench.
  const fallback = await page.addStyleTag({ content: ".sql-plan-grid-head { font: 600 13px monospace; }" });
  for (const width of [1280, 1010, 390]) {
    await page.setViewportSize({ width, height: 700 });
    const clipped = await page.locator(".sql-plan-grid-head > span:visible").evaluateAll(headings =>
      headings.filter(heading => heading.scrollWidth > heading.clientWidth + 1).map(heading => heading.textContent));
    assert.deepEqual(clipped, [], `Plan column names must fit at ${width}px`);
  }
  await fallback.evaluate(style => style.remove());
  await button(page, "View node details").waitFor();
  await scan.focus();
  await page.keyboard.press("Enter");
  await details.getByText("orders_customer_lookup", { exact: true }).waitFor();
  await button(page, "Back to tree").waitFor();
  await page.keyboard.press("Escape");
  await focused(page, scan);
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  assert.equal((await runs(page)).length, 0);
  const first = (await submitted(page))[0];
  assert.equal(first.scope, "statement");
  await page.evaluate(() => { window.nextPlanState = "large"; });
  await estimate(page).click();
  await nodes.filter({ hasText: "Seq Scan" }).waitFor();
  await button(page, "View node details").click();
  const normalized = (await details.textContent()).replaceAll(",", "");
  assert.ok(normalized.includes("30000000000000000.21") && normalized.includes("9007199254740993"), "Native numeric precision changed in detail");
  assert.equal((await submitted(page))[1].previousEstimateId, first.requestId);
  await button(page, "Back to tree").click();
  await write(page, report.text);
  await estimate(page).click();
  const panel = inspector(page);
  await enabled(page, button(panel, "Estimate statement"), false);
  const bounds = await panel.boundingBox();
  assert.ok(bounds && bounds.x >= 0 && bounds.x + bounds.width <= 391 && bounds.y + bounds.height <= 701);
  await button(panel, "Keep editing").focus();
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  await focused(page, estimate(page));
  assert.equal((await submitted(page)).length, 2);
}

async function unavailableRetainsOrdinaryResults(page) {
  await openTab(page);
  await write(page, "SELECT 81;");
  await button(page, "Run all").click();
  const cell = page.getByRole("gridcell", { name: "9007199254740993", exact: true });
  await cell.waitFor();
  await write(page, simple);
  await page.evaluate(() => { window.nextPlanState="unavailable"; });
  await estimate(page).click();
  await planPanel(page).getByRole("heading", { name: "Estimate unavailable", exact: true }).waitFor();
  await enabled(page, estimate(page), false);
  await enabled(page, button(page, "Run all"), false);
  await tab(page, "Results").click();
  await cell.waitFor();
  assert.equal((await calls(page, "editor_open")).length, 1);
  await button(page, "Open verification editor").click();
  await editor(page, 2).waitFor();
  assert.equal((await calls(page, "editor_open")).length, 2);
  assert.equal((await submitted(page)).length, 1);
  assert.equal((await runs(page)).length, 1);
}

async function unsupportedRecoveryAndCancellation(page) {
  await openTab(page);
  await write(page, "SELECT 1;\nSELECT 2;");
  await selectLines(page, 1, 2);
  await estimate(page).click();
  await planPanel(page).getByText(/one complete|one statement at a time/i).first().waitFor();
  assert.equal((await submitted(page)).length, 0);
  await write(page, "EXPLAIN ANALYZE SELECT 1;");
  await estimate(page).click();
  await planPanel(page).getByText(/one complete|choose the underlying|cannot be estimated/i).first().waitFor();
  assert.equal((await submitted(page)).length, 0);
  await write(page, simple);
  await page.evaluate(() => { window.nextPlanState="lost"; window.planStatusOffline=true; });
  await estimate(page).click();
  const check = button(page, "Check status");
  await check.waitFor();
  assert.equal((await submitted(page)).length, 1);
  await page.evaluate(() => { window.planStatusOffline=false; });
  for (const incorrect of ["missing", "older", "foreign"]) {
    const reads = (await calls(page, "editor_estimate_status")).length;
    await page.evaluate(wrong => { window.planStatusOverride = wrong; }, incorrect);
    await check.click();
    await page.waitForFunction(n => window.sqlCalls.filter(c => c.command === "editor_estimate_status").length > n, reads);
    assert.equal((await submitted(page)).length, 1);
    assert.equal(await tree(page).count(), 0);
    await enabled(page, estimate(page), false);
  }
  await page.evaluate(() => { window.planStatusOverride=null; });
  await check.click();
  await tree(page).waitFor();
  assert.equal((await submitted(page)).length, 1);
  await page.evaluate(() => { window.nextPlanState="hold"; });
  await estimate(page).click();
  const cancel = button(planPanel(page), "Cancel estimate");
  await enabled(page, button(page, "Run all"), false);
  await editor(page).focus();
  await page.keyboard.press("ControlOrMeta+Enter");
  assert.equal((await runs(page)).length, 0);
  await cancel.click();
  await page.waitForFunction(() => window.sqlCalls.some(e => e.command === "editor_cancel_estimate"));
  const requests = await submitted(page);
  assert.equal(requests.length, 2);
  assert.deepEqual((await calls(page, "editor_cancel_estimate"))[0],
    { sessionId: "catalog-sql", editorId: "editor-1", estimateId: requests[1].requestId });
  await page.evaluate(() => window.settleEstimate("editor-1", "cancelled"));
  await planPanel(page).getByText(/estimate cancelled|estimate was cancelled/i).first().waitFor();
  await page.evaluate(() => { window.nextPlanState="hold"; });
  await estimate(page).click();
  await cancel.click();
  await page.waitForFunction(() => window.sqlCalls.filter(c => c.command === "editor_cancel_estimate").length === 2);
  await page.evaluate(() => window.settleEstimate("editor-1", "completed"));
  await tree(page).waitFor();
  await page.evaluate(() => { window.nextPlanState="failed"; });
  await estimate(page).click();
  await planPanel(page).getByText(/22P02/).first().waitFor();
  assert.equal((await submitted(page)).length, 4);
  assert.equal((await runs(page)).length, 0);
  await page.evaluate(() => { window.nextSqlState="busy"; });
  await button(page, "Run all").click();
  await enabled(page, estimate(page), false);
  assert.equal((await submitted(page)).length, 4);
}

async function statementBoundariesAndKnownRejection(page) {
  await openTab(page);
  const source = "SELECT 41;\nSELECT 42;";
  await write(page, source);
  await selectLines(page, 1);
  await page.keyboard.press("ArrowRight");
  await estimate(page).click();
  await tree(page).waitFor();
  const earlier = planPanel(page).getByText("Earlier estimate.", { exact: true });
  await editor(page).focus();
  await page.keyboard.press("End");
  await earlier.waitFor();
  await originalSql(page, "SELECT 41;");
  await selectLines(page, 2);
  await page.keyboard.press("ArrowRight");
  await estimate(page).click();
  await earlier.waitFor({ state: "hidden" });
  await editor(page).focus();
  await page.keyboard.press("End");
  await page.waitForFunction(text => window.sqlCalls.some(c => c.command === "editor_describe_parameters" &&
    c.args.source === text && c.args.start === text.length && c.args.end === text.length), source);
  assert.equal(await earlier.count(), 0);
  await originalSql(page, "SELECT 42;");
  const before = (await submitted(page)).at(-1);
  await page.evaluate(() => { window.nextPlanState="reject"; });
  await estimate(page).click();
  await planPanel(page).getByText("Estimate request rejected", { exact: true }).waitFor();
  const rejected = (await submitted(page)).at(-1);
  assert.equal(rejected.previousEstimateId, before.requestId);
  await estimate(page).click();
  await tree(page).waitFor();
  const recovered = (await submitted(page)).at(-1);
  assert.equal(recovered.previousEstimateId, before.requestId);
  assert.notEqual(recovered.requestId, rejected.requestId);
  assert.equal((await submitted(page)).length, 4);
  assert.equal((await runs(page)).length, 0);
}

async function lateReplyAndReplacement(page) {
  await openTab(page);
  await write(page, report.text);
  await estimate(page).click();
  const panel = inspector(page);
  await enter(panel, ":customer_id", "17");
  await kind(panel, "$8").selectOption({ label: "Empty text" });
  await enter(panel, ":memo", "first editor only");
  await page.evaluate(() => { window.holdEstimateDescription = true; });
  await button(panel, "Estimate statement").click();
  await page.waitForFunction(() => typeof window.releaseEstimateDescription === "function");
  await openTab(page, 2);
  await page.evaluate(() => window.releaseEstimateDescription());
  await write(page, simple, 2);
  assert.equal((await submitted(page)).length, 0);
  await page.evaluate(() => { window.nextPlanState="hold"; window.holdPlanPoll=true; });
  await estimate(page).click();
  await page.waitForFunction(() => typeof window.releasePlanPoll === "function");
  await documentTab(page, 1).click();
  await page.evaluate(() => { window.settleEstimate("editor-1","completed"); window.releasePlanPoll(); });
  await tab(page, "Plan").click();
  assert.equal(await tree(page).count(), 0);
  await documentTab(page, 2).click();
  await tab(page, "Plan").click();
  await tree(page).waitFor();
  assert.equal((await submitted(page))[0].editorId, "editor-1");
  await page.evaluate(() => { window.replaceSqlFixtureSession(); window.dispatchEvent(new Event("focus")); });
  await documentTab(page, 2).waitFor({ state:"detached" });
  await button(page, "New SQL editor").click();
  const fresh = page.getByRole("textbox", { name: /^SQL editor query-/ });
  const number = Number((await fresh.getAttribute("aria-label")).match(/query-(\d+)/)[1]);
  await write(page, report.text, number);
  await tab(page, "Plan").click();
  assert.equal(await tree(page).count(), 0);
  await estimate(page).click();
  await kind(panel, ":memo").waitFor();
  assert.equal(await kind(panel, ":memo").locator("option:checked").textContent(), "Not supplied");
  assert.equal((await submitted(page)).length, 1);
  assert.equal((await runs(page)).length, 0);
}

export async function verifySqlEstimate(browser, origin, watch) {
  for (const [name, check] of [
    ["review one UTF-16 selection, preserve results and expire changed captures", selectedReviewAndStaleness],
    ["navigate the plan tree and retain exact metrics at 390 px", treeNavigationAndNarrow],
    ["decline unsupported scopes, recover a lost receipt and cancel by estimate ID", unsupportedRecoveryAndCancellation],
    ["distinguish EOF from a following statement and retry a known rejection explicitly", statementBoundariesAndKnownRejection],
    ["discard superseded preflight, isolate late receipts and clear replacement sessions", lateReplyAndReplacement],
    ["retain earlier rows after losing the native session and open verification explicitly", unavailableRetainsOrdinaryResults],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    watch(page);
    try {
      await page.addInitScript(installSqlFixture);
      await page.addInitScript(installEstimateFixture);
      await page.goto(origin);
      await page.evaluate(cases => { window.sqlBindingCases = cases; }, [outside, report]);
      await check(page);
      console.log("SQL estimate passed · " + name);
    } catch (error) {
      const recent = await page.evaluate(() => window.sqlCalls?.slice(-9).map(c => c.command));
      throw new Error(name + " · " + error.message.slice(0, 1000) + "\n" +
        error.stack?.split("\n").filter(line => line.includes("sql-estimate-browser")).slice(0, 4).join("\n") +
        "\nRecent commands: " + recent?.join(", "));
    } finally { await page.close(); }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { chromium } = await import("playwright-core");
  const { preview } = await import("vite");
  const server = await preview({ root: fileURLToPath(new URL("../", import.meta.url)), logLevel: "silent",
    preview: { host: "127.0.0.1", port: 0, strictPort: true } });
  const origin = "http://127.0.0.1:" + server.httpServer.address().port;
  let browser;
  try {
    const errors = [];
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
    await verifySqlEstimate(browser, origin, page => {
      page.setDefaultTimeout(6500);
      page.on("pageerror", e => errors.push(e.message));
      page.on("request", r => { if (!r.url().startsWith(origin + "/")) errors.push("Unexpected external request"); });
    });
    assert.deepEqual(errors, []);
    console.log("SQL estimate passed on " + process.platform + "/" + process.arch + ", Chromium " + browser.version() + ".");
  } finally { await browser?.close(); await server.close(); }
}
