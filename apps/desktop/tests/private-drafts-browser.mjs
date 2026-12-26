import assert from "node:assert/strict";
import { fileURLToPath, pathToFileURL } from "node:url";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";
import { button, calls, focused, kind, inspector, statement } from "../scripts/sql-parameters-browser.mjs";

const source =
  "SELECT id FROM public.orders WHERE customer_id = :customer_id\n  AND status = 'paid';\n-- Private note <em>synthetic</em>";
const earlierSource = "SELECT 'old settings';\r\n-- exact earlier text";
const id = "00000000-0000-4000-8000-000000000001";
const emptyId = "00000000-0000-4000-8000-000000000002";
const oldId = "00000000-0000-4000-8000-000000000003";
const tab = (page, name) => page.getByRole("tab", { name, exact: true });
const list = page => page.getByRole("listbox", { name: "Saved drafts" });
const details = page => page.getByRole("region", { name: "Saved draft details" });
const savedSql = page => details(page).getByLabel("Saved SQL text", { exact: true });
const dialog = page => page.getByRole("dialog");
const edit = (page, title) => page.getByRole("textbox", { name: "SQL editor " + title, exact: true });
const requests = (page, command) =>
  page.evaluate(
    command => window.draftFixture.calls.filter(call => call.command === command).map(call => call.args),
    command,
  );

// This controlled native boundary serves only these synthetic documents. The
// production React renderer, Monaco model, navigation and dialogs are real.
function installDraftFixture({ source, earlierSource, id, emptyId, oldId, launcher }) {
  const base = window.__TAURI_INTERNALS__.invoke.bind(window.__TAURI_INTERNALS__);
  const documents = new Map();
  const tickets = new Map();
  const creates = new Map();
  const now = Date.now();
  const f = (window.draftFixture = {
    documents,
    calls: [],
    hold: null,
    fault: null,
    resume: null,
    clipboard: null,
    clipboardDenied: false,
  });
  function save(id, title, source, revision, version, updatedAtMs) {
    const summary = { id, title, connectionRevision: revision, version, updatedAtMs };
    documents.set(id, { summary, source });
    return summary;
  }
  save(id, "Orders.sql", source, 4, 2, now);
  save(emptyId, "Empty.sql", "", 4, 1, now - 1000);
  save(oldId, "Old orders.sql", earlierSource, 3, 1, now - 90000);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: {
      writeText: async text => {
        if (f.clipboardDenied) throw new Error("Clipboard unavailable");
        f.clipboard = text;
      },
    },
  });
  async function pause(spot) {
    if (f.hold !== spot) return;
    f.hold = null;
    await new Promise(resolve => {
      f.resume = resolve;
    });
    f.resume = null;
  }
  function dropped(spot) {
    if (f.fault !== spot) return;
    f.fault = null;
    throw "The native reply was unavailable.";
  }
  const missing = () => ({ kind: "missing", message: "This saved draft no longer exists." });
  const conflict = () => ({ kind: "conflict", message: "The device copy changed." });
  window.__TAURI_INTERNALS__.invoke = async (command, args) => {
    if (command === "workbench_context") {
      const context = await base(command, args);
      if (context.state === "connected") context.target.environmentLaunched = launcher;
      return context;
    }
    if (command === "query_history_policy") return { enabled: false, retentionDays: 7 };
    if (!command.startsWith("private_draft_") && command !== "editor_draft_ticket") return base(command, args);
    f.calls.push({ command, args: structuredClone(args) });
    if (launcher || args.sessionId !== "catalog-sql") throw { kind: "closed", message: "Profile unavailable." };
    const document = documents.get(args.draftId);
    switch (command) {
      case "private_draft_list": {
        await pause("list");
        dropped("list");
        return structuredClone(
          [...documents.values()]
            .map(item => item.summary)
            .filter(row => (args.earlier ? row.connectionRevision < 4 : row.connectionRevision === 4))
            .sort((a, b) => b.updatedAtMs - a.updatedAtMs),
        );
      }
      case "private_draft_read": {
        if (!document || document.summary.connectionRevision !== args.revision) throw missing();
        const current = structuredClone(document);
        await pause("read:" + args.draftId);
        return current;
      }
      case "private_draft_remove": {
        if (!document || document.summary.connectionRevision !== args.revision) throw missing();
        if (args.expectedVersion !== document.summary.version) throw conflict();
        documents.delete(args.draftId);
        dropped("remove");
        return;
      }
      case "editor_draft_ticket": {
        assertKind(args.kind);
        const request = crypto.randomUUID();
        tickets.set(request, { released: false, adopted: false });
        await pause("ticket");
        return request;
      }
      case "private_draft_open": {
        if (!document || document.summary.connectionRevision !== 4) throw missing();
        if (document.summary.version !== args.expectedVersion) throw conflict();
        const ticket = tickets.get(args.requestId);
        if (!ticket || ticket.released) throw "This SQL draft ticket expired. Request a new ticket.";
        if (!ticket.editor) {
          ticket.editor = await base("editor_open", { sessionId: args.sessionId });
          ticket.sql = document.source;
        }
        await pause("open");
        dropped("open");
        return { editor: structuredClone(ticket.editor), sql: ticket.sql };
      }
      case "private_draft_adopt": {
        const ticket = tickets.get(args.requestId);
        if (!ticket || ticket.released || ticket.editor?.editorId !== args.editorId)
          throw "Invalid editor adoption.";
        ticket.adopted = true;
        await pause("adopt");
        dropped("adopt");
        return;
      }
      case "private_draft_release": {
        const ticket = tickets.get(args.requestId);
        if (ticket && !ticket.released && !ticket.adopted) {
          ticket.released = true;
          if (ticket.editor)
            await base("editor_close", { sessionId: args.sessionId, editorId: ticket.editor.editorId });
        }
        return null;
      }
      case "private_draft_prepare":
        return crypto.randomUUID();
      case "private_draft_create": {
        if (creates.has(args.requestId))
          return structuredClone(documents.get(creates.get(args.requestId)).summary);
        const newId = crypto.randomUUID();
        const summary = save(newId, args.title, args.source, 4, 1, Date.now() + 1000);
        creates.set(args.requestId, newId);
        return structuredClone(summary);
      }
      case "private_draft_update": {
        if (!document) throw missing();
        if (document.summary.version !== args.expectedVersion) throw conflict();
        return structuredClone(
          save(
            args.draftId,
            document.summary.title,
            args.source,
            4,
            args.expectedVersion + 1,
            Date.now() + 1000,
          ),
        );
      }
      case "private_draft_receipt":
        return structuredClone(documents.get(creates.get(args.requestId)) ?? null);
      default:
        throw "Unexpected private draft command.";
    }
  };
  function assertKind(kind) {
    if (kind !== "private") throw "Wrong draft ticket kind.";
  }
}
export { installDraftFixture as draftFixture };

async function library(page) {
  await button(page, "SQL").click();
  const navigation = page.getByRole("complementary", { name: "Workspace navigation" });
  await button(navigation, "Private drafts").click();
  await tab(page, "Private drafts").waitFor();
}
async function writeSql(page, title, text) {
  const editor = edit(page, title);
  await editor.focus();
  await editor.press("ControlOrMeta+a");
  await editor.evaluate((element, sql) => {
    const clipboardData = new DataTransfer();
    clipboardData.setData("text/plain", sql);
    element.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData }));
  }, text);
  await page.waitForFunction(
    sql =>
      window.sqlCalls.some(call => call.command === "editor_describe_parameters" && call.args.source === sql),
    text,
  );
}
async function visibleSource(page, expected) {
  await savedSql(page).waitFor({ state: "attached" });
  await page.waitForFunction(
    text => document.querySelector('[aria-label="Saved SQL text"]')?.textContent === text,
    expected,
  );
}

async function keepAndResume(page) {
  await library(page);
  await visibleSource(page, source);
  const row = list(page).getByRole("option").first();
  const glyph = await row.locator(".private-file").boundingBox();
  const title = await row.getByText("Orders.sql", { exact: true }).boundingBox();
  assert.ok(glyph.x + glyph.width <= title.x && Math.abs(glyph.y - title.y) < 8);
  assert.ok(!(await list(page).innerText()).includes("paid"));
  assert.equal(await savedSql(page).locator("em").count(), 0);
  await button(details(page), "Open in SQL editor").click();
  await edit(page, "Orders.sql").waitFor();
  assert.equal((await calls(page, "editor_start")).length, 0);
  await button(page, /^Parameters(?:\s*\d+)?$/).click();
  assert.equal(
    await kind(inspector(page), ":customer_id").locator("option:checked").textContent(),
    "Not supplied",
  );
  await button(inspector(page), "Close Parameters").click();
  await focused(page, button(page, /^Parameters(?:\s*\d+)?$/));
  await writeSql(page, "Orders.sql", source + "\n-- local edit");
  await page.waitForFunction(id => window.draftFixture.documents.get(id).source.endsWith("-- local edit"), id);
  await tab(page, "Private drafts").click();
  await visibleSource(page, source + "\n-- local edit");
  await button(details(page), "Focus open editor").click();
  assert.equal((await requests(page, "private_draft_open")).length, 1);
  assert.equal(await tab(page, "Orders.sql").count(), 1);
  await button(page.getByRole("complementary", { name: "Workspace navigation" }), "New SQL").click();
  await writeSql(page, "query-1.sql", "SELECT 'keep me';\n-- typed literally");
  await button(page, "Keep draft on this device…").click();
  await dialog(page)
    .getByText(/device account/)
    .waitFor();
  await focused(page, button(dialog(page), "Cancel"));
  await page.keyboard.press("Escape");
  assert.equal((await requests(page, "private_draft_prepare")).length, 0);
  await button(page, "Keep draft on this device…").click();
  await button(dialog(page), "Keep draft").click();
  await page.waitForFunction(() =>
    [...window.draftFixture.documents.values()].some(row => row.source.endsWith("-- typed literally")),
  );
  await tab(page, "Private drafts").click();
  await visibleSource(page, "SELECT 'keep me';\n-- typed literally");
  await button(details(page), "Remove…").click();
  await focused(page, button(dialog(page), "Cancel"));
  await page.keyboard.press("Escape");
  assert.equal((await requests(page, "private_draft_remove")).length, 0);
  await button(details(page), "Remove…").click();
  await page.evaluate(() => {
    window.draftFixture.fault = "remove";
  });
  await button(dialog(page), "Remove draft").click();
  await page.getByText(/query-1.sql removed from this device/).waitFor();
  await tab(page, "query-1.sql").click();
  await button(page, "Keep draft on this device…").waitFor();
  assert.equal((await requests(page, "private_draft_remove")).length, 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function versionConflict(page) {
  await library(page);
  await visibleSource(page, source);
  await button(details(page), "Remove…").click();
  await page.evaluate(id => {
    const row = window.draftFixture.documents.get(id);
    row.summary.version++;
    row.source = "SELECT 'newer device SQL';";
  }, id);
  await button(dialog(page), "Remove draft").click();
  await page.getByText(/Review its current SQL before removing/).waitFor();
  await visibleSource(page, "SELECT 'newer device SQL';");
  await button(details(page), "Open in SQL editor").click();
  await edit(page, "Orders.sql").waitFor();
  await page.evaluate(id => {
    const row = window.draftFixture.documents.get(id);
    row.summary.version++;
    row.source = "SELECT 'separate writer';";
  }, id);
  await writeSql(page, "Orders.sql", "SELECT 'my new SQL';");
  await button(page, "Compare copies…").click();
  await dialog(page).getByText("SELECT 'separate writer';", { exact: true }).waitFor();
  await dialog(page).getByText("SELECT 'my new SQL';", { exact: true }).waitFor();
  await button(dialog(page), "Return to editing").click();
  await button(page, "Compare copies…").click();
  await button(dialog(page), "Keep separate copy").click();
  await tab(page, "Orders.sql (copy)").waitFor();
  await tab(page, "Private drafts").click();
  await visibleSource(page, "SELECT 'my new SQL';");
  assert.equal(
    await page.evaluate(id => window.draftFixture.documents.get(id).source, id),
    "SELECT 'separate writer';",
  );
  assert.equal((await requests(page, "private_draft_create")).length, 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function ownership(page) {
  await library(page);
  await visibleSource(page, source);
  await list(page)
    .getByRole("option", { name: /Empty\.sql/ })
    .click();
  await visibleSource(page, "");
  await page.evaluate(() => {
    window.draftFixture.fault = "open";
  });
  await button(details(page), "Open in SQL editor").click();
  const retry = button(details(page), "Retry opening SQL editor");
  await retry.waitFor();
  await page.evaluate(() => {
    window.draftFixture.fault = "adopt";
  });
  await retry.click();
  await retry.click();
  await edit(page, "Empty.sql").waitFor();
  const open = await requests(page, "private_draft_open");
  const adopt = await requests(page, "private_draft_adopt");
  assert.equal(open.length, 2);
  assert.equal(adopt.length, 2);
  assert.equal(new Set([...open, ...adopt].map(item => item.requestId)).size, 1);
  assert.equal((await calls(page, "editor_open")).length, 1);
  await tab(page, "Private drafts").click();
  await visibleSource(page, source);
  await page.evaluate(() => {
    window.draftFixture.hold = "adopt";
  });
  await button(details(page), "Open in SQL editor").click();
  await page.waitForFunction(() => !!window.draftFixture.resume);
  await tab(page, "Workspace").click();
  await page.waitForFunction(() =>
    window.sqlCalls.some(call => call.command === "editor_close" && call.args.editorId === "editor-2"),
  );
  await page.evaluate(() => window.draftFixture.resume());
  assert.equal(await tab(page, "Orders.sql").count(), 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function exactClose(page) {
  const exact = "\uFEFF-- Notes for the next session\r\nSELECT id FROM public.orders;\r\n-- Last line";
  await page.evaluate(
    ({ id, exact }) => {
      window.draftFixture.documents.get(id).source = exact;
    },
    { id, exact },
  );
  await library(page);
  await visibleSource(page, exact);
  await button(details(page), "Open in SQL editor").click();
  await edit(page, "Orders.sql").waitFor();
  const close = button(page, "Close Orders.sql");
  await close.click();
  await tab(page, "Orders.sql").waitFor({ state: "detached" });
  assert.equal((await requests(page, "private_draft_update")).length, 0);
  assert.equal(await page.evaluate(id => window.draftFixture.documents.get(id).source, id), exact);

  await tab(page, "Private drafts").click();
  await visibleSource(page, exact);
  await button(details(page), "Open in SQL editor").click();
  const field = edit(page, "Orders.sql");
  await field.focus();
  await field.press("ControlOrMeta+a");
  await field.press("ArrowRight");
  await page.keyboard.insertText("!");
  const savesBeforeClose = await close.evaluate(button => {
    const count = window.draftFixture.calls.filter(call => call.command === "private_draft_update").length;
    button.click();
    return count;
  });
  assert.equal(savesBeforeClose, 0, "Tab close must precede the debounced save in this regression.");
  await tab(page, "Orders.sql").waitFor({ state: "detached" });
  assert.equal((await requests(page, "private_draft_update")).length, 1);
  assert.equal(await page.evaluate(id => window.draftFixture.documents.get(id).source, id), exact + "!");
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function earlierAndCompact(page) {
  await page.setViewportSize({ width: 390, height: 700 });
  await library(page);
  const first = list(page).getByRole("option").first();
  await first.waitFor();
  const filter = page.getByRole("searchbox", { name: "Find saved drafts" });
  await filter.fill("empty");
  assert.equal(await list(page).getByRole("option").count(), 1);
  assert.equal(await first.getAttribute("tabindex"), "0");
  await filter.press("Escape");
  assert.equal((await requests(page, "private_draft_read")).length, 0);
  await first.focus();
  await page.keyboard.press("End");
  await focused(page, list(page).getByRole("option").last());
  await page.keyboard.press("Home");
  await page.keyboard.press("Enter");
  await focused(page, details(page));
  await visibleSource(page, source);
  const action = button(details(page), "Open in SQL editor");
  const rect = await action.boundingBox();
  assert.ok(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= 390 && rect.y + rect.height <= 700);
  await page.evaluate(() => {
    window.draftFixture.hold = "open";
  });
  await action.click();
  await page.waitForFunction(() => !!window.draftFixture.resume);
  await button(details(page), "Back to drafts").click();
  await page.waitForFunction(() =>
    window.draftFixture.calls.some(call => call.command === "private_draft_release"),
  );
  await page.evaluate(() => window.draftFixture.resume());
  await focused(page, first);
  assert.equal(await tab(page, "Orders.sql").count(), 0);
  await button(page, "Earlier revisions").click();
  await focused(page, button(page, "Current revision"));
  const old = list(page).getByRole("option", { name: /Old orders\.sql.*Revision 3/i });
  await old.click();
  await visibleSource(page, earlierSource);
  assert.equal(await button(details(page), "Open in SQL editor").count(), 0);
  await button(details(page), "Copy SQL").click();
  await button(details(page), "Copied SQL").waitFor();
  assert.equal(await page.evaluate(() => window.draftFixture.clipboard), earlierSource);
  await page.evaluate(() => {
    window.draftFixture.clipboardDenied = true;
  });
  await button(details(page), "Copied SQL").click();
  const text = dialog(page).getByRole("textbox", { name: "SQL to copy" });
  // Textareas expose the platform-normalized LF representation for manual copy.
  assert.equal(await text.inputValue(), earlierSource.replaceAll("\r\n", "\n"));
  assert.equal(
    await text.evaluate(element => {
      const clipboardData = new DataTransfer();
      element.dispatchEvent(new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData }));
      return clipboardData.getData("text/plain");
    }),
    earlierSource,
  );
  await button(dialog(page), "Done").click();
  await button(details(page), "Remove…").click();
  await dialog(page)
    .getByText(/revision 3/)
    .waitFor();
  await button(dialog(page), "Remove draft").click();
  await page.getByRole("heading", { name: "No drafts from earlier revisions" }).waitFor();
  assert.equal((await requests(page, "private_draft_remove"))[0].revision, 3);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

export async function verifyPrivateDrafts(browser, origin, watch) {
  for (const [label, test] of [
    ["per-tab consent, exact stored text, resume, focus and removal", keepAndResume],
    ["version-checked deletion and preserving both SQL copies", versionConflict],
    ["empty source, identical retries and abandoned adopted editors", ownership],
    ["compact navigation, earlier revision recovery and clipboard fallback", earlierAndCompact],
    ["Monaco preserves BOM and CRLF on resume and immediately flushed close", exactClose],
    [
      "launcher restrictions",
      async page => {
        await library(page);
        await page.getByRole("heading", { name: "Private drafts need a saved profile" }).waitFor();
        assert.equal((await requests(page, "private_draft_list")).length, 0);
        await button(
          page.getByRole("region", { name: "Private drafts for current connection" }),
          "New SQL editor",
        ).click();
        await edit(page, "query-1.sql").waitFor();
        assert.equal(await button(page, "Keep draft on this device…").count(), 0);
      },
    ],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    watch(page);
    page.setDefaultTimeout(7000);
    try {
      const fixtures = {
        source,
        earlierSource,
        id,
        emptyId,
        oldId,
        launcher: label === "launcher restrictions",
      };
      await page.addInitScript({
        content:
          "(" + installSqlFixture + ")();(" + installDraftFixture + ")(" + JSON.stringify(fixtures) + ");",
      });
      await page.goto(origin);
      await page.evaluate(
        descriptor => {
          window.sqlBindingCases = [descriptor];
        },
        statement(source.split(";")[0] + ";", [":customer_id", null]),
      );
      await test(page);
      console.log("Private drafts passed · " + label);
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
  const origin = "http://127.0.0.1:" + server.httpServer.address().port;
  let browser;
  const errors = [];
  try {
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
    await verifyPrivateDrafts(browser, origin, page => {
      page.on("pageerror", error => errors.push(error.message));
      page.on("request", request => {
        if (!request.url().startsWith(origin + "/")) errors.push("Unexpected external request");
      });
    });
    assert.deepEqual(errors, []);
    console.log(
      "Private drafts production renderer verified on " +
        process.platform +
        "/" +
        process.arch +
        ", Chromium " +
        browser.version() +
        ".",
    );
  } finally {
    await browser?.close();
    await server.close();
  }
}
