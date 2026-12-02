import assert from "node:assert/strict";
import { fileURLToPath, pathToFileURL } from "node:url";
import { installSqlFixture } from "./sql-workspace-browser.mjs";

// Explicit baseline descriptions for these synthetic statements. The native
// PostgreSQL planner is exercised separately; this bridge never parses user SQL.
function statement(text, ...sites) {
  const keys = [];
  let cursor = 0;
  const occurrences = sites.map(([key, cast]) => {
    const from = text.indexOf(key, cursor);
    assert.ok(from >= cursor, "authored parameter occurrence missing");
    cursor = from + key.length;
    if (!keys.includes(key)) keys.push(key);
    return { keyIndex: keys.indexOf(key), from, to: cursor, cast };
  });
  return { text, keys, occurrences };
}

const mixed = statement("SELECT ':ignored 🌊', :state::text, :amount::numeric, $8::bigint, :state::text, :empty::text, :nil::text;",
  [":state", "text"], [":amount", "numeric"], ["$8", "bigint"], [":state", "text"], [":empty", "text"], [":nil", "text"]);
const repeat = statement("SELECT $8::bigint, :state::text, :amount::numeric;",
  ["$8", "bigint"], [":state", "text"], [":amount", "numeric"]);
const outside = statement("SELECT '🌊', :outside::int;", [":outside", "int"]);
const here = statement("SELECT :here::text, $3::bigint;", [":here", "text"], ["$3", "bigint"]);
const also = statement("SELECT $3::bigint, :also::text;", ["$3", "bigint"], [":also", "text"]);
const simple = statement("SELECT :value::text;", [":value", "text"]);
const changed = statement("SELECT :value::text, :updated::int;", [":value", "text"], [":updated", "int"]);
const ambiguous = statement("SELECT :value IS NULL;", [":value", null]);
const sizes = statement("SELECT :a::text, :b::text, :c::text, :d::text;", ...[":a", ":b", ":c", ":d"].map(k => [k, "text"]));
const cases = [mixed, repeat, outside, here, also, simple, changed, ambiguous, sizes];

const inspector = page => page.getByRole("complementary", { name: "Parameters", exact: true });
const button = (root, name) => root.getByRole("button", { name, exact: true });
const editor = (page, n = 1) => page.getByRole("textbox", { name: "SQL editor query-" + n + ".sql", exact: true });
const documentTab = (page, n) => page.getByRole("tab", { name: "query-" + n + ".sql", exact: true });
const scope = panel => panel.getByRole("combobox", { name: "Execution scope" });
const kind = (panel, key) => panel.getByRole("combobox", { name: "Value kind for " + key, exact: true });
const value = (panel, key) => panel.getByRole("textbox", { name: "Value for " + key, exact: true });
const calls = (page, name) => page.evaluate(key => window.sqlCalls.filter(f => f.command === key).map(f => f.args), name);
const starts = page => calls(page, "editor_start");

async function until(page, check, arg) {
  await page.waitForFunction(check, arg, { timeout: 7000 });
}
async function focused(page, locator) {
  await locator.waitFor();
  await until(page, element => element === document.activeElement, await locator.elementHandle());
}
async function openTab(page, number = 1) {
  await button(page, "New SQL editor").click();
  await editor(page, number).waitFor();
}
async function write(page, text, number = 1) {
  await editor(page, number).focus();
  await page.keyboard.press("ControlOrMeta+a");
  if (/[\r\n]/.test(text)) {
    await editor(page, number).evaluate((element, source) => {
      const data = new DataTransfer();
      data.setData("text/plain", source);
      element.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));
    }, text);
  } else {
    await page.keyboard.insertText(text);
  }
  await until(page, source => window.sqlCalls.some(c => c.command === "editor_describe_parameters" && c.args.source === source), text);
}
async function selectLines(page, first, count = 0) {
  await editor(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.press("ArrowLeft");
  for (let i = 1; i < first; i++) await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Home");
  if (count) {
    for (let i = 1; i < count; i++) await page.keyboard.press("Shift+ArrowDown");
    await page.keyboard.press("Shift+End");
  }
}
async function enter(panel, key, exact) {
  const selector = kind(panel, key);
  await selector.focus();
  await selector.selectOption({ label: "Text value" });
  await focused(panel.page(), value(panel, key));
  await value(panel, key).fill(exact);
}
async function enabled(page, locator, yes) {
  await locator.waitFor();
  await until(page, ({ element, yes }) => element.disabled === !yes, { element: await locator.elementHandle(), yes });
}
// The estimate review uses the same real Monaco surface and Parameters controls.
export { button, calls, documentTab, editor, enabled, enter, focused, inspector, kind, openTab, selectLines, statement, value, write };
async function submitted(page, expected) {
  await until(page, n => window.sqlCalls.filter(c => c.command === "editor_start").length === n, expected);
  return (await starts(page)).at(-1);
}
function checkBindings(args, pairs) {
  assert.ok(args, "missing native start");
  assert.equal(args.bindings.length, pairs.length);
  assert.deepEqual(Object.fromEntries(args.bindings.map(v => [v.key, v.value])), Object.fromEntries(pairs));
}

async function mixedAndSetup(page) {
  await openTab(page);
  const source = mixed.text + "\n" + repeat.text;
  await write(page, source);
  const panel = inspector(page);
  await button(page, /^Parameters(?:\s*\d+)?$/).click();
  await scope(panel).selectOption({ label: "Entire tab" });
  await kind(panel, ":empty").waitFor();
  assert.equal(await panel.getByRole("combobox", { name: /^Value kind for/ }).count(), 5);
  assert.equal(await panel.getByRole("button", { name: /^Run (statement|\d+ statements)$/ }).count(), 0);
  assert.equal((await starts(page)).length, 0);
  await button(panel, "Review run").click();
  const final = button(panel, "Run 2 statements");
  await enabled(page, final, false);
  await focused(page, value(panel, ":state"));
  const state = "  paid's fixture $8 :state\r\nsecond line  ";
  const amount = "9007199254740993.0012300";
  const big = "9223372036854775807";
  const stateField = value(panel, ":state");
  await stateField.focus();
  await stateField.evaluate((field, text) => {
    const data = new DataTransfer();
    data.setData("text/plain", text);
    field.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));
  }, state);
  await value(panel, ":state").press("Enter");
  assert.equal(await value(panel, ":state").inputValue(), state.replace("\r\n", "\n"));
  await enter(panel, ":amount", amount);
  await enter(panel, "$8", big);
  await kind(panel, ":empty").selectOption({ label: "Empty text" });
  await kind(panel, ":nil").selectOption({ label: "SQL NULL" });
  await enabled(page, final, true);
  const usage = panel.getByRole("region", { name: "Statement bindings" });
  assert.equal(await usage.getByRole("listitem").count(), 2);
  assert.ok((await usage.getByRole("listitem").nth(0).textContent()).includes(":state"));
  assert.ok((await usage.getByRole("listitem").nth(1).textContent()).includes("$8"));
  await panel.getByText("::numeric", { exact: true }).waitFor();
  assert.equal((await starts(page)).length, 0);
  await button(panel, "Keep editing").click();
  await panel.waitFor({ state: "hidden" });
  assert.equal((await starts(page)).length, 0);
  await button(page, "Run all").click();
  await enabled(page, final, true);
  assert.equal(await value(panel, ":amount").inputValue(), amount);
  // A repeated click in the same frame still represents one reviewed submission.
  await final.evaluate(b => { b.click(); b.click(); });
  const run = await submitted(page, 1);
  checkBindings(run, [[":state", state], [":amount", amount], ["$8", big], [":empty", ""], [":nil", null]]);
  assert.equal(run.source, source);
  assert.equal(run.scope, "all");
  assert.equal(run.editorId, "editor-1");
  assert.equal(run.sessionId, "catalog-sql");
  assert.equal(run.previousRunId, null);
  assert.ok(run.requestId);
  await page.getByRole("tab", { name: "Statement 2, Completed" }).waitFor();
  await button(page, "Run all").click();
  await enabled(page, final, true);
  assert.equal((await starts(page)).length, 1);
  await final.focus();
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  await focused(page, button(page, "Run all"));
  assert.equal((await starts(page)).length, 1);
  const persisted = await page.evaluate(() => [...Object.values(localStorage), ...Object.values(sessionStorage)].join(" "));
  for (const privateInput of [state, amount, big]) assert.ok(!persisted.includes(privateInput));
}

async function currentAndSelection(page) {
  await openTab(page);
  const source = [outside, here, also].map(x => x.text).join("\r\n");
  await write(page, source);
  const panel = inspector(page);
  await selectLines(page, 2);
  await page.keyboard.press("ControlOrMeta+Enter");
  await kind(panel, ":here").waitFor();
  assert.equal(await kind(panel, ":outside").count(), 0);
  assert.equal(await kind(panel, ":also").count(), 0);
  await enter(panel, ":here", "here");
  await enter(panel, "$3", "9007199254740993");
  assert.equal((await starts(page)).length, 0);
  await button(panel, "Run statement").click();
  const first = await submitted(page, 1);
  assert.equal(first.scope, "statement");
  assert.equal(first.source, source);
  assert.equal(first.start, source.indexOf(here.text));
  checkBindings(first, [[":here", "here"], ["$3", "9007199254740993"]]);
  await page.getByRole("tab", { name: "Statement 1, Completed" }).waitFor();
  await selectLines(page, 2, 2);
  await page.getByRole("button", { name: /^Run selection/ }).click();
  await kind(panel, ":also").waitFor();
  assert.equal(await kind(panel, ":outside").count(), 0);
  assert.equal(await value(panel, ":here").inputValue(), "here");
  await kind(panel, ":also").selectOption({ label: "SQL NULL" });
  const final = button(panel, "Run 2 statements");
  await enabled(page, final, true);
  assert.equal((await starts(page)).length, 1);
  // Moving the actual Monaco range invalidates the already complete selection.
  await selectLines(page, 2, 1);
  await button(panel, "Review again").waitFor();
  assert.equal(await final.count(), 0);
  await selectLines(page, 2, 2);
  await button(panel, "Review again").click();
  await enabled(page, final, true);
  await final.click();
  const second = await submitted(page, 2);
  assert.deepEqual([second.start, second.end], [source.indexOf(here.text), source.length]);
  assert.equal(second.scope, "selection");
  assert.equal(second.previousRunId, first.requestId);
  assert.notEqual(second.requestId, first.requestId);
  checkBindings(second, [[":here", "here"], ["$3", "9007199254740993"], [":also", null]]);
  await page.getByRole("tab", { name: "Statement 2, Completed" }).waitFor();
  await selectLines(page, 2);
  await page.keyboard.press("ArrowRight");
  await page.keyboard.press("Shift+End");
  await until(page, start => window.sqlCalls.some(c => c.command === "editor_describe_parameters" &&
    c.args.scope === "selection" && c.args.start === start), source.indexOf(here.text) + 1);
  await enabled(page, page.getByRole("button", { name: /^Run selection/ }), false);
  assert.equal((await starts(page)).length, 2);
}

async function expiresReviews(page) {
  await openTab(page);
  await write(page, simple.text);
  const panel = inspector(page);
  await button(page, "Run all").click();
  await enter(panel, ":value", "retained only in query one");
  await write(page, changed.text);
  await button(panel, "Review again").waitFor();
  assert.equal(await button(panel, "Run statement").count(), 0);
  await button(panel, "Review again").click();
  await kind(panel, ":updated").waitFor();
  assert.equal(await value(panel, ":value").inputValue(), "retained only in query one");
  await enter(panel, ":updated", "27");
  await enabled(page, button(panel, "Run statement"), true);
  await scope(panel).selectOption({ label: "Current statement" });
  await button(panel, "Review again").waitFor();
  await button(panel, "Review again").click();
  await enabled(page, button(panel, "Run statement"), true);
  await openTab(page, 2);
  await write(page, simple.text, 2);
  await button(page, "Run all").click();
  await kind(panel, ":value").waitFor();
  assert.equal(await kind(panel, ":value").locator("option:checked").textContent(), "Not supplied");
  await documentTab(page, 1).click();
  await button(panel, "Review again").waitFor();
  await button(panel, "Review again").click();
  assert.equal(await value(panel, ":value").inputValue(), "retained only in query one");
  assert.equal((await starts(page)).length, 0);
  await page.evaluate(() => { window.replaceSqlFixtureSession(); window.dispatchEvent(new Event("focus")); });
  await documentTab(page, 1).waitFor({ state: "detached" });
  await button(page, "New SQL editor").click();
  const freshName = await page.getByRole("textbox", { name: /^SQL editor query-/ }).getAttribute("aria-label");
  const number = Number(freshName.match(/query-(\d+)/)[1]);
  await write(page, simple.text, number);
  await button(page, "Run all").click();
  await kind(panel, ":value").waitFor();
  assert.equal(await kind(panel, ":value").locator("option:checked").textContent(), "Not supplied");
  assert.equal((await starts(page)).length, 0);
}

async function abandonHiddenRead(page) {
  await openTab(page);
  await write(page, simple.text);
  const panel = inspector(page);
  await page.evaluate(() => { window.holdParameterScope = "all"; });
  await button(page, "Run all").click();
  await until(page, () => typeof window.releaseParameterDescription === "function");
  await editor(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await until(page, text => window.sqlCalls.some(c => c.command === "editor_describe_parameters" &&
    c.args.source === text && c.args.scope === "selection" && c.args.start === 0 && c.args.end === text.length), simple.text);
  await focused(page, editor(page));
  assert.ok(await editor(page).isVisible());
  assert.equal(await panel.count(), 0);
  await page.keyboard.insertText(changed.text);
  await until(page, source => window.sqlCalls.some(c => c.command === "editor_describe_parameters" && c.args.source === source), changed.text);
  await page.evaluate(() => window.releaseParameterDescription());
  await focused(page, editor(page));
  assert.equal(await panel.count(), 0);
  assert.equal((await starts(page)).length, 0);
}

async function staleReadAndFailure(page) {
  await abandonHiddenRead(page);
  const panel = inspector(page);
  await write(page, ambiguous.text);
  await page.evaluate(() => { window.rejectParameterScope = "all"; });
  await button(page, "Run all").click();
  await panel.getByText(/native parameter description was unavailable/i).first().waitFor();
  assert.equal(await button(panel, "Run statement").count(), 0);
  assert.equal((await starts(page)).length, 0);
  await button(panel, "Review again").click();
  await kind(panel, ":value").selectOption({ label: "SQL NULL" });
  await page.evaluate(() => { window.nextSqlState = "parameter_type_error"; });
  await button(panel, "Run statement").click();
  await submitted(page, 1);
  await page.getByRole("tab", { name: "Statement 1, Failed" }).waitFor();
  await page.getByRole("tab", { name: "Messages", exact: true }).click();
  await page.getByText("42P18", { exact: true }).waitFor();
  await write(page, simple.text);
  await button(page, "Run all").click();
  await enabled(page, button(panel, "Run statement"), true);
  assert.equal((await starts(page)).length, 1);
  await page.evaluate(() => { window.nextSqlState = "lost"; });
  await button(panel, "Run statement").click();
  const recovered = await submitted(page, 2);
  await page.getByRole("tab", { name: "Statement 1, Completed" }).waitFor();
  checkBindings(recovered, [[":value", null]]);
  assert.equal((await starts(page)).length, 2);
}

async function limitsAndNarrow(page) {
  await page.setViewportSize({ width: 390, height: 700 });
  await abandonHiddenRead(page);
  await write(page, sizes.text);
  await button(page, "Run all").click();
  const panel = inspector(page);
  const final = button(panel, "Run statement");
  await enabled(page, final, false);
  const atLimit = "🌊".repeat(16384);
  await enter(panel, ":a", atLimit + "x");
  await until(page, () => document.querySelector('[aria-label="Value for :a"]')?.getAttribute("aria-invalid") === "true");
  await value(panel, ":a").fill(atLimit);
  for (const key of [":b", ":c", ":d"]) await enter(panel, key, atLimit);
  await enabled(page, final, false);
  assert.equal((await starts(page)).length, 0);
  await value(panel, ":d").fill("🌊");
  await enabled(page, final, true);
  for (const element of [panel, final, button(panel, "Keep editing")]) {
    const box = await element.boundingBox();
    assert.ok(box && box.x >= 0 && box.x + box.width <= 391 && box.y + box.height <= 701, "narrow inspector/action outside viewport");
  }
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await final.focus();
  await page.keyboard.press("Escape");
  await panel.waitFor({ state: "hidden" });
  await focused(page, button(page, "Run all"));
  assert.equal((await starts(page)).length, 0);
}

async function switchDuringFinalPreflight(page) {
  await openTab(page);
  await write(page, simple.text);
  const panel = inspector(page);
  await button(page, "Run all").click();
  await enter(panel, ":value", "first tab only");
  await page.evaluate(() => { window.holdParameterScope = "all"; });
  await button(panel, "Run statement").click();
  await until(page, () => typeof window.releaseParameterDescription === "function");
  await openTab(page, 2);
  await write(page, simple.text, 2);
  await page.evaluate(() => window.releaseParameterDescription());
  await button(page, "Run all").click();
  await kind(panel, ":value").waitFor();
  assert.equal(await kind(panel, ":value").locator("option:checked").textContent(), "Not supplied");
  assert.equal((await starts(page)).length, 0);
  await enter(panel, ":value", "second tab only");
  await button(panel, "Run statement").click();
  const second = await submitted(page, 1);
  assert.equal(second.editorId, "editor-1");
  checkBindings(second, [[":value", "second tab only"]]);
  await page.getByRole("tab", { name: "Statement 1, Completed" }).waitFor();
  await documentTab(page, 1).click();
  await button(page, "Run all").click();
  await enabled(page, button(panel, "Run statement"), true);
  assert.equal(await value(panel, ":value").inputValue(), "first tab only");
  assert.equal((await starts(page)).length, 1);
}

export async function verifySqlParameters(browser, origin, watch) {
  for (const [name, check] of [
    ["review exact mixed bindings and explicitly submit once", mixedAndSetup],
    ["bind only the selected or current UTF-16 statements", currentAndSelection],
    ["expire source/scope/tab reviews and clear replaced sessions", expiresReviews],
    ["discard late reads, surface SQLSTATE and recover a lost start", staleReadAndFailure],
    ["cancel final preflight when the user switches to another editor", switchDuringFinalPreflight],
    ["enforce UTF-8 limits and restore keyboard focus at 390 px", limitsAndNarrow],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    watch(page);
    try {
      await page.addInitScript(installSqlFixture);
      await page.goto(origin);
      await page.evaluate(descriptions => { window.sqlBindingCases = descriptions; }, cases);
      await check(page);
      console.log("SQL parameters passed · " + name);
    } catch (error) {
      const controls = await inspector(page).getByRole("button").allTextContents().catch(() => []);
      const recent = await page.evaluate(() => window.sqlCalls?.slice(-8).map(c => c.command +
        (c.args?.scope ? "[" + c.args.scope + "," + c.args.source.length + "]" : "")));
      throw new Error(name + " · " + error.message.slice(0, 1100) + "\n" +
        error.stack?.split("\n").filter(line => line.includes("sql-parameters-browser.mjs")).slice(0, 4).join("\n") +
        "\nInspector actions: " + controls.join(", ") + "\nRecent commands: " + recent?.join(", "));
    } finally {
      await page.close();
    }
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
    await verifySqlParameters(browser, origin, page => {
      page.setDefaultTimeout(6500);
      page.on("pageerror", e => errors.push(e.message));
      page.on("request", r => { if (!r.url().startsWith(origin + "/")) errors.push("Unexpected external request"); });
    });
    assert.deepEqual(errors, []);
    console.log("SQL parameters passed on " + process.platform + "/" + process.arch + ", Chromium " + browser.version() + ".");
  } finally {
    await browser?.close();
    await server.close();
  }
}
