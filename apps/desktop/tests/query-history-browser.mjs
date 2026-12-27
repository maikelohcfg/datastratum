import assert from "node:assert/strict";
import { fileURLToPath, pathToFileURL } from "node:url";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";
import {
  button,
  calls,
  editor,
  focused,
  inspector,
  kind,
  statement,
  write,
} from "../scripts/sql-parameters-browser.mjs";

const source =
  "SELECT id\nFROM public.orders\nWHERE customer_id = :customer_id\n  AND status = :history_value_1\nORDER BY id\nLIMIT :history_value_2::pg_catalog.int4;";
const second = 'SELECT "<em>demo</em>" FROM public.orders WHERE id = $1::bigint;';
const descriptor = statement(
  source,
  [":customer_id", null],
  [":history_value_1", null],
  [":history_value_2", "pg_catalog.int4"],
);
const historyTab = page => page.getByRole("tab", { name: "Query history", exact: true });
const list = page => page.getByRole("listbox", { name: "History entries" });
const detail = page => page.getByRole("region", { name: "Statement details" });
const sql = page => detail(page).getByLabel("Saved SQL template", { exact: true });
const dialog = page => page.getByRole("dialog");

export function fixture({ source, second, initiallyEnabled }) {
  const base = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  let policy = { enabled: initiallyEnabled, retentionDays: 7 };
  const time = Date.now();
  const tickets = new Map();
  // Synthetic summaries deliberately contain no source text.
  const bodies = new Map([
    ["A", source],
    ["B", second],
    ["C", null],
    ["D", "UPDATE public.orders SET status = :history_value_1 WHERE id = :id;"],
  ]);
  const summaries = [
    { id: "A", kind: "select", state: "completed" },
    { id: "B", kind: "select", state: "failed" },
    { id: "C", kind: "other", state: "not_run", scope: "all", ordinal: 2, statementCount: 2 },
    { id: "D", kind: "update", state: "outcome_unknown" },
  ];
  const entries = summaries.map((summary, index) => {
    const startedAtMs = time - index * 120000;
    return {
      sessionId: "original-editor",
      scope: "statement",
      ordinal: 1,
      statementCount: 1,
      ...summary,
      startedAtMs,
      updatedAtMs: startedAtMs + 25,
      affectedRows: null,
      hasTemplate: bodies.get(summary.id) !== null,
    };
  });
  window.historyRecords = initiallyEnabled ? entries.slice() : [];
  window.historySeed = () => {
    window.historyRecords = entries.slice();
  };
  window.historyRequests = [];
  window.historyReleased = [];
  window.historyIssued = [];
  const hold = async spot => {
    if (window.holdHistory === spot) {
      window.holdHistory = null;
      await new Promise(resolve => {
        window.releaseHistory = resolve;
      });
      window.releaseHistory = null;
    }
  };
  window.__TAURI_INTERNALS__.invoke = async (command, args) => {
    if (!command.startsWith("query_history_") && command !== "editor_draft_ticket") {
      const result = await base(command, args);
      if (command === "editor_start" && window.warnHistory && result.batch) {
        result.batch.historyWarning = "Local query history could not record this run.";
      }
      return result;
    }
    window.historyRequests.push({ command, args: structuredClone(args) });
    if (args.sessionId !== "catalog-sql") {
      if (command === "query_history_policy") {
        return { enabled: false, retentionDays: 7 };
      }
      throw "Different fixture revision";
    }
    const row = window.historyRecords.find(entry => entry.id === args.entryId);
    if (command === "editor_draft_ticket") {
      if (args.kind !== "history") throw "Wrong fixture ticket kind";
      const id = crypto.randomUUID();
      window.historyIssued.push(id);
      tickets.set(id, { editor: null, adopted: false, released: false });
      await hold("ticket");
      if (window.loseTicket) {
        window.loseTicket = false;
        throw "Ticket reply unavailable";
      }
      return id;
    }
    if (command === "query_history_policy") {
      return structuredClone(policy);
    }
    if (command === "query_history_set_policy") {
      policy = structuredClone(args.policy);
      if (!policy.enabled) {
        window.historyRecords = [];
      }
      if (window.loseMutation) {
        window.loseMutation = false;
        throw "Reply unavailable";
      }
      return structuredClone(policy);
    }
    if (command === "query_history_list") {
      const offset = args.before === "older" ? 2 : 0;
      const rows = window.historyRecords;
      return {
        entries: structuredClone(rows.slice(offset, offset + 2)),
        next: offset === 0 && rows.length > 2 ? "older" : null,
      };
    }
    if (command === "query_history_detail") {
      const result = row ? { entry: structuredClone(row), template: bodies.get(row.id) } : null;
      await hold("detail:" + args.entryId);
      return result;
    }
    if (command === "query_history_delete") {
      window.historyRecords = window.historyRecords.filter(e => e.id !== args.entryId);
      return !!row;
    }
    if (command === "query_history_clear") {
      const count = window.historyRecords.length;
      window.historyRecords = [];
      return String(count);
    }
    if (command === "query_history_open_draft") {
      const ticket = tickets.get(args.requestId);
      if (window.expireTicket) {
        window.expireTicket = false;
        tickets.delete(args.requestId);
        throw "This SQL draft ticket expired. Request a new ticket.";
      }
      if (!ticket || ticket.released || !row) {
        throw "Released or erased";
      }
      if (!ticket.editor) {
        ticket.editor = await base("editor_open", { sessionId: args.sessionId });
        ticket.sql = bodies.get(row.id);
        ticket.id = row.id;
      }
      if (ticket.id !== args.entryId) {
        throw "Wrong receipt";
      }
      await hold("open");
      if (window.loseOpen) {
        window.loseOpen = false;
        throw "Open reply unavailable";
      }
      return { editor: structuredClone(ticket.editor), sql: ticket.sql };
    }
    if (command === "query_history_adopt_draft") {
      const ticket = tickets.get(args.requestId);
      if (!ticket || ticket.released || ticket.editor?.editorId !== args.editorId) {
        throw "Invalid adoption";
      }
      ticket.adopted = true;
      await hold("adopt");
      if (window.loseAdopt) {
        window.loseAdopt = false;
        throw "Adoption reply unavailable";
      }
      return;
    }
    if (command === "query_history_release_draft") {
      const ticket = tickets.get(args.requestId);
      if (ticket && !ticket.adopted && !ticket.released) {
        ticket.released = true;
        if (ticket.editor) {
          await base("editor_close", { sessionId: args.sessionId, editorId: ticket.editor.editorId });
        }
      }
      window.historyReleased.push(args.requestId);
      return null;
    }
    throw "Unexpected history command";
  };
}

const requests = (page, command) =>
  page.evaluate(
    name => window.historyRequests.filter(call => call.command === name).map(call => call.args),
    command,
  );

async function enterHistory(page) {
  await button(page, "SQL").click();
  await button(page, "Query history").click();
  await historyTab(page).waitFor();
}

async function setup(page) {
  await enterHistory(page);
  await page.getByRole("heading", { name: "Query history is off" }).waitFor();
  await button(page, "Set up recording…").click();
  const retention = dialog(page).getByRole("combobox", { name: "Keep history for" });
  assert.equal(await retention.inputValue(), "7");
  assert.deepEqual(await retention.locator("option").allTextContents(), ["1 day", "7 days", "30 days"]);
  await retention.selectOption("30");
  await button(dialog(page), "Turn on recording").evaluate(b => {
    b.click();
    b.click();
  });
  await page.getByRole("heading", { name: "No recorded statements" }).waitFor();
  assert.deepEqual(await requests(page, "query_history_set_policy"), [
    { sessionId: "catalog-sql", policy: { enabled: true, retentionDays: 30 } },
  ]);
  await page.evaluate(() => window.historySeed());
  await button(page, "Refresh history").click();
  await sql(page).waitFor();
  assert.equal(await sql(page).textContent(), source);
  assert.ok(!(await list(page).innerText()).includes("public.orders"));
  assert.equal((await requests(page, "query_history_detail")).filter(q => q.entryId === "A").length, 1);
  const choices = list(page).getByRole("option");
  const filter = page.getByRole("searchbox", { name: "Find recent statements" });
  await filter.fill("failed");
  assert.equal(await choices.count(), 1);
  assert.match(await choices.first().innerText(), /Failed/);
  assert.equal(await button(detail(page), "Delete entry…").count(), 0);
  await filter.fill("public.orders");
  assert.equal(await choices.count(), 0);
  assert.equal((await requests(page, "query_history_detail")).length, 1);
  await filter.press("Escape");
  assert.equal(await filter.inputValue(), "");
  assert.equal(await sql(page).textContent(), source);
  await page.evaluate(() => {
    window.holdHistory = "detail:B";
  });
  await choices.nth(1).click();
  await page.waitForFunction(() => !!window.releaseHistory);
  await choices.first().click();
  await page.evaluate(() => window.releaseHistory());
  await sql(page).waitFor();
  assert.equal(await sql(page).textContent(), source);
  await choices.nth(1).click();
  await detail(page).getByText("PostgreSQL reported that this statement failed.").waitFor();
  assert.equal(await sql(page).textContent(), second);
  assert.equal(await sql(page).locator("em").count(), 0);
  await button(page, "Load more").click();
  await choices.nth(3).waitFor();
  assert.ok(
    (await requests(page, "query_history_list")).every(a => a.limit === 100 && a.sessionId === "catalog-sql"),
  );
  assert.ok((await requests(page, "query_history_list")).some(a => a.before === "older"));
  await choices.nth(2).click();
  await detail(page).getByText("Source unavailable", { exact: true }).waitFor();
  assert.equal(await button(detail(page), "Open as SQL draft").count(), 0);
  await choices.nth(3).click();
  await detail(page)
    .getByText(/Verify the database state/)
    .waitFor();
  await button(detail(page), "Delete entry…").click();
  await focused(page, button(dialog(page), "Cancel"));
  await page.keyboard.press("Escape");
  assert.equal((await requests(page, "query_history_delete")).length, 0);
  await button(detail(page), "Delete entry…").click();
  await button(dialog(page), "Delete entry").click();
  await sql(page).waitFor();
  await focused(page, list(page).getByRole("option").first());
  assert.equal((await requests(page, "query_history_delete")).length, 1);
  await button(page, "History settings").click();
  await button(dialog(page), "Clear history…").click();
  await button(dialog(page), "Clear history").click();
  await page.getByRole("heading", { name: "No recorded statements" }).waitFor();
  await focused(page, button(page, "History settings"));
  assert.equal((await requests(page, "query_history_clear")).length, 1);
  await button(page, "History settings").click();
  await button(dialog(page), "Turn off recording…").click();
  await focused(page, button(dialog(page), "Cancel"));
  await page.evaluate(() => {
    window.loseMutation = true;
  });
  await button(dialog(page), "Turn off and clear history").click();
  await page.getByRole("heading", { name: "Query history is off" }).waitFor();
  await page.getByText(/history change could not be confirmed/i).waitFor();
  assert.equal((await requests(page, "query_history_set_policy")).length, 2);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function handoff(page) {
  await enterHistory(page);
  await sql(page).waitFor();
  await page.getByLabel("Unset draft parameters").waitFor();
  const open = button(detail(page), "Open as SQL draft");
  const retry = button(detail(page), "Retry opening SQL draft");
  await page.evaluate(() => {
    window.loseOpen = true;
    window.loseAdopt = true;
  });
  await open.evaluate(b => {
    b.click();
    b.click();
  });
  await retry.click();
  await retry.click();
  const edit = editor(page);
  await edit.waitFor();
  const openCalls = await requests(page, "query_history_open_draft");
  const adoptCalls = await requests(page, "query_history_adopt_draft");
  assert.equal(openCalls.length, 2);
  assert.equal(adoptCalls.length, 2);
  const ids = [...new Set([...openCalls, ...adoptCalls].map(a => a.requestId))];
  assert.deepEqual(await page.evaluate(() => window.historyIssued), ids);
  assert.equal(ids.length, 1);
  assert.equal((await calls(page, "editor_open")).length, 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
  await button(page, /^Parameters(?:\s*\d+)?$/).click();
  const panel = inspector(page);
  for (const key of descriptor.keys) {
    const control = kind(panel, key);
    await control.waitFor();
    assert.equal(await control.locator("option:checked").textContent(), "Not supplied");
  }
  await button(panel, "Close Parameters").click();
  await historyTab(page).click();
  await sql(page).waitFor();
  await page.evaluate(() => {
    window.holdHistory = "adopt";
  });
  await open.click();
  await page.waitForFunction(() => !!window.releaseHistory);
  await page.getByRole("tab", { name: "Workspace", exact: true }).click();
  await page.waitForFunction(() => window.historyReleased.length > 0);
  await page.evaluate(() => window.releaseHistory());
  await page.waitForFunction(() =>
    window.sqlCalls.some(c => c.command === "editor_close" && c.args.editorId === "editor-2"),
  );
  assert.equal(await page.getByRole("tab", { name: "query-2.sql", exact: true }).count(), 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
  await historyTab(page).click();
  await sql(page).waitFor();
  await page.evaluate(() => {
    window.historyRecords = window.historyRecords.filter(r => r.id !== "A");
  });
  const before = (await requests(page, "query_history_open_draft")).length;
  await open.click();
  await page.getByText(/saved template changed or expired/i).waitFor();
  assert.equal((await requests(page, "query_history_open_draft")).length, before);
  await page.getByRole("tab", { name: "query-1.sql", exact: true }).click();
  await write(page, "SELECT 73;");
  await page.evaluate(() => {
    window.warnHistory = true;
  });
  await button(page, "Run all").click();
  await page.getByText("Local query history could not record this run.", { exact: true }).waitFor();
  await page.getByRole("gridcell", { name: "9007199254740993", exact: true }).waitFor();
  assert.equal((await calls(page, "editor_start")).length, 1);
}

async function pendingTicket(page) {
  await enterHistory(page);
  await sql(page).waitFor();
  const open = button(detail(page), "Open as SQL draft");
  const retry = button(detail(page), "Retry opening SQL draft");
  await page.evaluate(() => { window.holdHistory = "ticket"; });
  await open.click();
  await page.waitForFunction(() => !!window.releaseHistory);
  await page.getByRole("tab", { name: "Workspace", exact: true }).click();
  await page.evaluate(() => window.releaseHistory());
  await page.waitForFunction(() => window.historyReleased.length === 1);
  assert.deepEqual(await requests(page, "query_history_open_draft"), []);
  assert.deepEqual(await page.evaluate(() => window.historyIssued), await page.evaluate(() => window.historyReleased));
  await historyTab(page).click();
  await sql(page).waitFor();
  await page.evaluate(() => { window.loseTicket = true; });
  await open.click();
  await retry.waitFor();
  assert.deepEqual(await requests(page, "query_history_open_draft"), []);
  await page.evaluate(() => { window.expireTicket = true; });
  await retry.click();
  await page.waitForFunction(() => window.historyReleased.length === 2);
  assert.deepEqual(await calls(page, "editor_open"), []);
  await retry.click();
  await editor(page).waitFor();
  const issued = await page.evaluate(() => window.historyIssued);
  assert.equal(new Set(issued).size, 4);
  assert.deepEqual((await requests(page, "query_history_open_draft")).map(a => a.requestId), issued.slice(2));
  assert.equal((await requests(page, "query_history_adopt_draft"))[0].requestId, issued[3]);
  assert.equal((await calls(page, "editor_open")).length, 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function compact(page) {
  await page.setViewportSize({ width: 390, height: 700 });
  await enterHistory(page, true);
  const first = list(page).getByRole("option").first();
  await first.waitFor();
  assert.equal((await requests(page, "query_history_detail")).length, 0);
  await first.focus();
  await page.keyboard.press("Enter");
  await focused(page, detail(page));
  await sql(page).waitFor();
  const open = button(detail(page), "Open as SQL draft");
  const box = await open.boundingBox();
  assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= 390 && box.y + box.height <= 700);
  await page.evaluate(() => {
    window.holdHistory = "open";
  });
  await open.click();
  await page.waitForFunction(() => !!window.releaseHistory);
  await button(detail(page), "Back to statements").click();
  await page.waitForFunction(() => window.historyReleased.length > 0);
  await page.evaluate(() => window.releaseHistory());
  await focused(page, first);
  assert.equal(await page.getByRole("tab", { name: "query-1.sql", exact: true }).count(), 0);
  await first.press("Enter");
  await sql(page).waitFor();
  await page.keyboard.press("Escape");
  await focused(page, first);
  await button(page, "Explorer").click();
  await page.getByRole("tab", { name: "Workspace", selected: true }).waitFor();
  await page.getByRole("complementary", { name: "Workspace navigation" }).waitFor();
  await enterHistory(page, true);
  await page.evaluate(() => {
    window.replaceSqlFixtureSession();
    window.dispatchEvent(new Event("focus"));
  });
  await historyTab(page).waitFor({ state: "detached" });
  await enterHistory(page, true);
  await page.getByRole("heading", { name: "Query history is off" }).waitFor();
  assert.equal(await sql(page).count(), 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

export async function verifyQueryHistory(browser, origin, watch) {
  for (const [name, check, initiallyEnabled] of [
    ["policy, bounded summaries, scoped removal and dropped replies", setup, false],
    ["same-request draft recovery, fresh bindings and receipt warnings", handoff, true],
    ["cancel, lose and expire unused native tickets before opening a draft", pendingTicket, true],
    ["compact focus, abandoned late open and a new revision", compact, true],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    watch(page);
    page.setDefaultTimeout(6500);
    try {
      await page.addInitScript({
        content: `(${installSqlFixture})();(${fixture})(${JSON.stringify({ source, second, initiallyEnabled })});`,
      });
      await page.goto(origin);
      await page.evaluate(
        cases => {
          window.sqlBindingCases = cases;
        },
        [descriptor, statement(second, ["$1", "bigint"])],
      );
      await check(page);
      console.log("Query history passed · " + name);
    } finally {
      await page.close();
    }
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { chromium } = await import("playwright-core");
  const { preview } = await import("vite");
  const server = await preview({
    root: fileURLToPath(new URL("../", import.meta.url)),
    logLevel: "silent",
    preview: { host: "127.0.0.1", port: 0, strictPort: true },
  });
  let browser;
  const errors = [];
  const origin = "http://127.0.0.1:" + server.httpServer.address().port;
  try {
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
    await verifyQueryHistory(browser, origin, page => {
      page.on("pageerror", e => errors.push(e.message));
      page.on("request", request => {
        if (!request.url().startsWith(origin + "/")) {
          errors.push("Unexpected external request");
        }
      });
    });
    assert.deepEqual(errors, []);
    console.log(
      `Production renderer verified on ${process.platform}/${process.arch}, Chromium ${browser.version()}.`,
    );
  } finally {
    await browser?.close();
    await server.close();
  }
}
