import { checkSqlRoom } from "../tests/sql-room.mjs";
import assert from "node:assert/strict";
import { randomBytes } from "node:crypto";
import { mkdtemp, readFile, realpath, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";
import { openMysqlCatalogSession } from "../tests/mysql-catalog-browser.mjs";
import { installSqlHost } from "../tests/mysql-sql-browser.mjs";

// This bridge supplies only synthetic fixtures. The production entry uses the
// same React + Monaco control through Tauri; parser and driver tests use Rust.
export function installSqlFixture() {
  const target = { connectionId: "profile-sql", connectionRevision: 4, sessionId: "catalog-sql", connectionName: "Workbench QA",
    environment: "Development", database: "fixture", schema: "public", host: "127.0.0.1", port: 5432, engine: "PostgreSQL", transaction: "Idle" };
  const sessions = new Map();
  window.sqlCalls = [];
  window.sqlCsp = [];
  window.addEventListener("securitypolicyviolation", e => window.sqlCsp.push([e.effectiveDirective, e.sample, e.sourceFile?.split("/").at(-1), e.lineNumber, e.columnNumber].join(" ")));
  let openCount = 0;
  window.replaceSqlFixtureSession = () => {
    sessions.clear();
    target.sessionId = "catalog-sql-replacement";
    target.connectionRevision += 1;
  };
  const pages = [
    [{ kind: "int64", value: "9007199254740993" }, { kind: "decimal", value: "12345678901234567890.123456789012345678" },
      { kind: "null" }, { kind: "bytes", value: [0, 255, 171] }],
    [{ kind: "int64", value: "-9007199254740993" }, { kind: "decimal", value: "-0.000000000000000001" },
      { kind: "text", value: "" }, { kind: "bytes", value: [] }],
  ];
  const columns = ["id", "amount", "label", "payload"].map((name, i) => ({ name, nativeType: ["int8", "numeric", "text", "bytea"][i] }));
  function ranges({ source, scope, start, end }) {
    // This test fixture supports only its known, simple SQL statements. The
    // production parser controls preview and selection across all SQL syntax.
    const parsed = [...source.matchAll(/[^;]+;?/g)].flatMap(m => {
      const text = m[0].trim();
      if (!text) return [];
      const from = m.index + m[0].indexOf(text);
      const to = from + text.length;
      return [{ from, to, startLine: source.slice(0, from).split("\n").length, endLine: source.slice(0, to).split("\n").length }];
    });
    if (scope === "all") return parsed;
    if (scope === "statement") return [parsed.find(r => r.from <= start && start < r.to) ?? parsed.at(-1)].filter(Boolean);
    const result = parsed.filter(r => r.from >= start && (r.to <= end || (r.to === end + 1 && source[end] === ";")));
    if (!result.length || /\S/.test(source.slice(start, result[0].from)) || /\S/.test(source.slice(result.at(-1).to, end))) throw "Select complete PostgreSQL statements, including all their clauses.";
    return result;
  }
  function descriptions(args) {
    return ranges(args).map(range => {
      const exact = args.source.slice(range.from, range.to).trim();
      const example = window.sqlBindingCases?.find(entry => entry.text === exact || entry.text === exact + ";");
      return { range, keys: example?.keys ?? [], occurrences: (example?.occurrences ?? []).map(o =>
        ({ ...o, from: range.from + o.from, to: range.from + o.to })) };
    });
  }
  window.isTauri = true;
  window.__TAURI_INTERNALS__ = { async invoke(command, args) {
    if (command === "export_list") return [];
    window.sqlCalls.push({ command, args: structuredClone(args) });
    if (command === "workbench_context") {
      if (window.contextError) throw "Fixture IPC temporarily unavailable.";
      // Match the native IPC boundary. Replacing a session must not mutate
      // the previous receipt held by the renderer before it checks for changes.
      return window.disconnected ? { state: "disconnected" } : { state: "connected", target: structuredClone(target) };
    }
    if (command === "profile_disconnect") {
      window.disconnected = true; sessions.clear();
      if (window.disconnectWarning) throw "Fixture shutdown and activity recording could not be confirmed.";
      return;
    }
    if (command === "profiles_list") return [];
    if (command === "shell_ready") return;
    if (command === "schema_objects") return { context: { operationId: "metadata", connectionId: target.connectionId,
      connectionRevision: target.connectionRevision, sessionId: target.sessionId }, schema: "public", objects: [{ name: "type_cases", kind: "BASE TABLE" }], nextAfter: null };
    if (command === "editor_open") {
      if (args.sessionId !== target.sessionId) throw "Wrong catalog";
      const editorId = "editor-" + (++openCount);
      const snapshot = { editorId, connectionId: target.connectionId, connectionRevision: target.connectionRevision, transaction: "idle", batch: null };
      sessions.set(editorId, snapshot); return structuredClone(snapshot);
    }
    if (command === "editor_preview") return ranges(args);
    if (command === "editor_describe_estimate") {
      const items = descriptions(args);
      if (args.scope === "all" || items.length !== 1 || !/^(SELECT|WITH|VALUES|INSERT|UPDATE|DELETE|MERGE)\b/i.test(
        args.source.slice(items[0].range.from, items[0].range.to).trim()))
        throw "Choose one complete PostgreSQL statement to estimate.";
      if (window.holdEstimateDescription) {
        window.holdEstimateDescription = false;
        await new Promise(resolve => { window.releaseEstimateDescription = resolve; });
      }
      return items[0];
    }
    if (command === "editor_describe_parameters") {
      const described = descriptions(args);
      if (args.scope === window.holdParameterScope) {
        window.holdParameterScope = null;
        await new Promise(resolve => { window.releaseParameterDescription = resolve; });
      }
      if (args.scope === window.rejectParameterScope) {
        window.rejectParameterScope = null;
        throw "The native parameter description was unavailable.";
      }
      return described;
    }
    if (command === "editor_validate_format") {
      if (window.rejectFormat) throw "Protected SQL changed.";
      if (window.holdFormat) await new Promise(resolve => { window.finishFormat = resolve; });
      return;
    }
    if (command === "editor_attached") {
      if (args.sessionId !== target.sessionId) throw "Wrong catalog";
      if (window.probeUnavailable) throw "Fixture presence unavailable.";
      return sessions.has(args.editorId);
    }
    if (command === "query_export_options") {
      const source=args.request.source, snap=sessions.get(source.editorId);
      if(args.request.kind!=="run" || source.sessionId!==target.sessionId || source.previousRunId!==snap?.batch?.id) throw "Wrong export scope";
      return {formats:[{format:"csv",reason:null}],reviewSql:source.sql.slice(source.start,source.end)};
    }
    const snap = sessions.get(args.editorId);
    if (!snap || args.sessionId !== target.sessionId) throw "Wrong editor identity";
    if (["editor_estimate", "editor_estimate_status", "editor_cancel_estimate"].includes(command)) {
      if (window.estimateBridge) return window.estimateBridge(command, args, snap, descriptions);
      if (command === "editor_estimate_status") return null;
      throw "The test did not configure an estimate.";
    }
    if (command === "editor_peek") return structuredClone(snap);
    if (command === "editor_close") {
      const mode = window.closeMode;
      window.closeMode = undefined;
      if (mode === "still_attached") throw { kind: "unconfirmed", message: "Fixture close status unavailable." };
      sessions.delete(args.editorId);
      if (mode === "lost") throw "Fixture close reply lost.";
      if (mode === "released") throw { kind: "released", message: "Editor released. Fixture audit retirement unconfirmed." };
      return;
    }
    if (command === "editor_start") {
      if (args.previousRunId !== (snap.batch?.id ?? null) || snap.batch?.active) throw "Stale run";
      const mode = window.nextSqlState;
      if (mode === "reject") { window.nextSqlState = undefined; throw { kind: "rejected", message: "Fixture admission rejected." }; }
      const slices = ranges(args);
      const statements = slices.map((range, index) => {
        const sql = args.source.slice(range.from, range.to);
        const tag = sql.match(/^\w+/)?.[0].toUpperCase();
        const data = tag === "SELECT" || tag === "WITH";
        return { range, state: mode === "busy" ? (index === 0 ? "streaming" : "queued") : "completed", pages: data ? 2 : 0,
          rows: data ? "2" : "0", affectedRows: data ? null : "0", commandTag: tag ?? null, sqlstate: null, message: null };
      });
      if (args.source === "BEGIN") snap.transaction = "active";
      if (args.source === "ROLLBACK" || args.source === "COMMIT") snap.transaction = "idle";
      if (/^ROLLBACK TO SAVEPOINT previous_work/i.test(args.source)) snap.transaction = "active";
      if (mode === "fail") {
        const which = statements.length > 1 ? 1 : 0;
        Object.assign(statements[which], { state: "failed", sqlstate: "23505", message: "Fixture uniqueness conflict.", pages: 0 });
        statements.slice(which + 1).forEach(s => { s.state = "not_run"; s.pages = 0; });
        if (snap.transaction === "active") snap.transaction = "failed";
      }
      if (mode === "parameter_type_error") Object.assign(statements[0], {
        state: "failed", pages: 0, rows: "0", sqlstate: "42P18", message: "PostgreSQL reported SQLSTATE 42P18.",
      });
      if (mode === "capped") Object.assign(statements.at(-1), { rows:"500", retainedRows:"2" });
      if (mode === "unknown") { snap.transaction = "unknown"; statements[0].state = "outcome_unknown"; statements[0].message = "Acknowledgement unavailable."; }
      snap.batch = { id: args.requestId, scope: args.scope, active: mode === "busy", cancelRequested: false, statements };
      window.nextSqlState = undefined;
      if (mode === "lost") throw "Transport lost after admission";
      return structuredClone(snap);
    }
    if (command === "editor_page") {
      if (args.runId !== snap.batch.id) throw "Wrong run";
      if (args.index === 1 && window.failPage) { window.failPage = false; throw "Page store unavailable."; }
      const query = /^(SELECT|WITH)$/.test(snap.batch.statements[args.statement].commandTag);
      return { page: { rows: query ? [pages[args.index]] : [], encodedBytes: query ? 128 : 2 }, columns: query ? columns : [], firstRow: String(args.index + 1) };
    }
    if (command === "editor_cancel") {
      if (args.runId !== snap.batch.id) throw "Wrong cancel";
      snap.batch.cancelRequested = true; snap.batch.statements[0].state = "cancelling";
      setTimeout(() => {
        snap.batch.active = false;
        snap.batch.statements[0].state = window.finishBeforeCancel ? "completed" : "cancelled";
        snap.batch.statements.slice(1).forEach(s => { s.state = "not_run"; s.pages = 0; });
      }, 200);
      return structuredClone(snap);
    }
    throw "Unexpected SQL fixture command: " + command;
  } };
}

function discardTextRowGeometry() {
  // Model a browser dropping geometry from parsed markup. The attached row
  // must still receive Monaco's layout before it can serve as a hit target.
  const innerHtml = Object.getOwnPropertyDescriptor(Element.prototype, "innerHTML");
  Object.defineProperty(HTMLTemplateElement.prototype, "innerHTML", {
    ...innerHtml,
    set(html) {
      const markup = String(html);
      if (markup.includes('class="view-line"')) {
        html = markup.replace(/<div\b[^>]*\bclass="view-line"[^>]*>/g,
          tag => tag.replace(/ (?:data-editor-geometry|style)="[^"]*"/g, ""));
      }
      innerHtml.set.call(this, html);
    },
  });
}

async function verifyEditorRows(view, rowCount, caretLine, expectTokens = false) {
  await view.locator(".view-line").nth(rowCount - 1).waitFor();
  await view.page().waitForFunction(({ root, rowCount, caretLine, expectTokens }) => {
    const rows = [...root.querySelectorAll(".view-line")];
    const gutter = [...root.querySelectorAll(".line-numbers")].filter(node => /^\d+$/.test(node.textContent));
    const caret = root.querySelector(".cursor");
    return rows.length === rowCount && gutter.length === rowCount && caret &&
      Math.abs(caret.getBoundingClientRect().top - gutter[caretLine - 1].getBoundingClientRect().top) < 1 &&
      (!expectTokens || (rows[0].textContent.includes("111") && rows[1].textContent.includes("222")));
  }, { root: await view.elementHandle(), rowCount, caretLine, expectTokens }, { timeout: 2000 });
  const point = await view.evaluate(root => {
    const lines = [...root.querySelectorAll(".view-line")];
    const gutter = [...root.querySelectorAll(".line-numbers")].filter(node => /^\d+$/.test(node.textContent));
    const caret = root.querySelector(".cursor").getBoundingClientRect();
    const tagged = root.querySelectorAll(".view-line[data-editor-geometry]").length;
    const tokens = lines.map(line => {
      const walker = document.createTreeWalker(line, NodeFilter.SHOW_TEXT);
      let node;
      while ((node = walker.nextNode())) if (/111|222/.test(node.textContent)) return node;
    });
    const glyph = document.createRange();
    const bounds = tokens.filter(Boolean).map(node => { glyph.selectNodeContents(node); return glyph.getBoundingClientRect(); });
    const gutterY = gutter.map(node => node.getBoundingClientRect().top);
    let target;
    if (tokens[1]?.textContent.includes("222")) {
      glyph.setStart(tokens[1], tokens[1].textContent.indexOf("222") + 3);
      glyph.collapse(true);
      target = { x: glyph.getBoundingClientRect().left, y: bounds[1].top + bounds[1].height / 2 };
    }
    return { tagged, textY: bounds.map(rect => rect.top), gutterY, caretY: caret.top, caretHeight: caret.height,
      rows: lines.map(node => {
        const bounds = node.getBoundingClientRect();
        return { y: bounds.top, height: bounds.height, position: node.style.position };
      }), target };
  });
  assert.equal(point.tagged, 0, "The live line renderer removes geometry metadata.");
  assert.equal(point.rows.length, rowCount);
  assert.equal(point.gutterY.length, rowCount);
  point.rows.forEach((row, index) => {
    assert.equal(row.position, "absolute", "Monaco positions the attached text row.");
    assert.ok(Math.abs(row.y - point.gutterY[index]) < 1 && Math.abs(row.height - 24) < 1,
      "The text row starts at its gutter row and uses the same height.");
  });
  assert.ok(Math.abs(point.caretY - point.gutterY[caretLine - 1]) < 1 && Math.abs(point.caretHeight - 24) < 1,
    "The caret follows its gutter row.");
  if (expectTokens) {
    assert.equal(point.textY.length, 2);
    assert.ok(point.textY.every((y, index) => y >= point.gutterY[index] && y < point.gutterY[index] + 24),
      "The SQL glyphs are painted inside their own gutter rows.");
    assert.ok(Math.abs(point.textY[1] - point.textY[0] - 24) < 1, "The SQL glyph baselines follow the editor line height.");
  }
  return point.target;
}

async function verifyEditorCaret(page, editor) {
  const view = page.locator(".monaco-editor:visible");
  await editor.focus();
  await page.keyboard.type("SELECT 111;");
  await page.getByText("Ln 1, Col 12", { exact: true }).waitFor();
  await verifyEditorRows(view, 1, 1);
  await page.keyboard.press("Enter");
  await page.getByText("Ln 2, Col 1", { exact: true }).waitFor();
  await verifyEditorRows(view, 2, 2);
  await page.keyboard.type("SELECT 222;");
  await page.getByText("Ln 2, Col 12", { exact: true }).waitFor();
  const target = await verifyEditorRows(view, 2, 2, true);
  await page.mouse.click(target.x, target.y);
  await page.keyboard.type("3");
  await view.locator(".view-line").nth(1).getByText("2223", { exact: true }).waitFor();
  assert.match(await view.locator(".view-line").first().textContent(),/111;/);
  await verifyEditorRows(view, 2, 2, true);
}

async function usePackagedEditorPolicy(page, origin) {
  const nonce = randomBytes(20).toString("base64");
  await page.route(origin + "/", async route => {
    const response = await route.fetch();
    const body = (await response.text()).replace('<style id="editor-style-policy"', `<style nonce="${nonce}" id="editor-style-policy"`);
    await route.fulfill({ response, body, headers: { ...response.headers(), "content-security-policy":
      `default-src 'self'; style-src 'self' 'nonce-${nonce}' 'report-sample'; style-src-attr 'none'; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'` } });
  });
}

async function verifyMariaDbCaret(page, origin) {
  const button = name => page.getByRole("button", { name, exact: true });
  await openMysqlCatalogSession(page, origin, "MariaDB");
  await page.evaluate(installSqlHost);
  await button("Browse objects").click();
  await page.locator("#mysql-catalog-query").click({ timeout: 20_000 });
  const editor = page.getByRole("textbox", { name: "SQL editor Query 1", exact: true });
  await editor.waitFor({ timeout: 20_000 });
  await verifyEditorCaret(page, editor);
  await button("New query tab").click();
  await page.getByRole("textbox", { name: "SQL editor Query 2", exact: true }).waitFor();
  await page.getByRole("tab", { name: "Query 1", exact: true }).click();
  await editor.focus();
  const view = page.locator(".monaco-editor:visible");
  await verifyEditorRows(view, 2, 2, true);
  await page.keyboard.press("ControlOrMeta+z");
  await view.locator(".view-line").nth(1).getByText("222", { exact: true }).waitFor();
  await verifyEditorRows(view, 2, 2, true);

  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText("select 111;\nselect 222;");
  await button("Format SQL").click();
  await button("Undo formatting").waitFor();
  const formatted = (await page.evaluate(() => window.mysqlSql.calls.filter(call => call.command === "mysql_editor_validate_format"))).at(-1).args.formatted;
  const caret = page.locator(".sql-caret:visible");
  const caretLine = async () => Number((await caret.textContent()).match(/^Ln (\d+),/)[1]);
  await verifyEditorRows(view, formatted.trimEnd().split("\n").length, await caretLine());
  await button("Undo formatting").click();
  await page.getByText("Formatting undone.", { exact: true }).waitFor();
  await verifyEditorRows(view, 2, await caretLine(), true);
}

export async function verifyMysqlEditorCaret(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  try {
    watch(page);
    await usePackagedEditorPolicy(page, origin);
    await page.addInitScript(discardTextRowGeometry);
    await verifyMariaDbCaret(page, origin);
  } finally { await page.close(); }
}

export async function verifySqlEditorDev(browser, _origin, watch) {
  const root = fileURLToPath(new URL("../", import.meta.url));
  // Check the production bundle as well as Vite dev. The lockfile alone
  // cannot tell us whether Monaco loaded its own embedded sanitizer.
  const manifest = JSON.parse(await readFile(join(root, "../../package.json"), "utf8"));
  // pnpm places Monaco's resolved dompurify beside it in the store.
  const monaco = await realpath(join(root, "node_modules/monaco-editor"));
  const sanitizer = JSON.parse(await readFile(join(monaco, "../dompurify/package.json"), "utf8")).version;
  const notices = await readFile(join(root, "dist/third-party-licenses.md"), "utf8");
  assert.ok(manifest.pnpm.overrides["monaco-editor>dompurify"] && notices.includes(`## dompurify - ${sanitizer} `),
    "Verify the editor's sanitizer on dependency upgrades");
  const cacheDir = await mkdtemp(join(tmpdir(), "datastratum-vite-sql-"));
  const server = await createServer({root,cacheDir,logLevel:"silent",server:{host:"127.0.0.1",port:0,strictPort:true}});
  try {
    await server.listen();
    const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
    const page = await browser.newPage({viewport:{width:1440,height:900}});
    try {
      watch(page, origin);
      const embedded = [];
      page.on("request", request => {
        if (request.url().includes("/vs/base/browser/dompurify/")) embedded.push(request.url());
      });
      await page.addInitScript(discardTextRowGeometry);
      await page.addInitScript(installSqlFixture);
      await page.goto(origin);
      await page.getByRole("button",{name:"type_cases",exact:true}).waitFor({timeout:20_000});
      await page.getByRole("button",{name:"New SQL editor",exact:true}).click({timeout:20_000});
      const editor=page.getByRole("textbox",{name:"SQL editor query-1.sql"});
      await editor.waitFor({timeout:20_000});
      await verifyEditorCaret(page,editor);
      assert.deepEqual(embedded, [], "The dev editor should also use the patched dependency");
    } finally { await page.close(); }
    const mariadb = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    try {
      watch(mariadb, origin);
      await mariadb.addInitScript(discardTextRowGeometry);
      await verifyMariaDbCaret(mariadb, origin);
    } finally { await mariadb.close(); }
  } finally {
    await server.close();
    await rm(cacheDir,{recursive:true,force:true});
  }
}

export async function verifySqlWorkspace(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await usePackagedEditorPolicy(page, origin);
  await page.addInitScript(discardTextRowGeometry);
  await page.addInitScript(installSqlFixture);
  await page.goto(origin);
  const button = name => page.getByRole("button", { name, exact: true });
  const tab = name => page.getByRole("tab", { name, exact: true });
  const editor = n => page.getByRole("textbox", { name: `SQL editor query-${n}.sql` });
  const calls = key => page.evaluate(command => window.sqlCalls.filter(c => c.command === command).map(c => c.args), key);
  const newDoc = button("New SQL editor");
  const setText = async (n, text) => {
    await editor(n).focus();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.insertText(text);
  };
  const paste = async (n, text) => {
    await editor(n).focus(); await page.keyboard.press("ControlOrMeta+a");
    await editor(n).evaluate((element, text) => {
      const data = new DataTransfer();
      data.setData("text/plain", text);
      element.dispatchEvent(new ClipboardEvent("paste", { bubbles: true, cancelable: true, clipboardData: data }));
    }, text);
  };
  const starts = () => calls("editor_start");
  const waitCount = (command, n) => page.waitForFunction(({ command, n }) => window.sqlCalls.filter(c => c.command === command).length >= n, { command, n });
  async function runAll() { const n = (await starts()).length; await button("Run all").click(); await waitCount("editor_start", n + 1); }
  const note = text => page.getByText(text, { exact: true });

  await button("type_cases").waitFor();
  await newDoc.click();
  await editor(1).waitFor();
  await page.getByRole("group",{name:"Run on Workbench QA / fixture / public · Development",exact:true}).waitFor();
  assert.equal(await button("Run all").isDisabled(), true);
  assert.equal(await editor(1).getAttribute("aria-multiline"), "true");
  await page.getByRole("contentinfo").getByText("Query ready · Opens a session on Run", { exact: true }).waitFor();
  await verifyEditorCaret(page, editor(1));
  await checkSqlRoom(page, true);
  const sql = "select 1;\nselect 2;\nselect 3;";
  await setText(1, sql);
  await page.getByRole("button", { name: /^Run statement/ }).waitFor();
  await runAll();
  await tab("Statement 2, Completed").click();
  await page.getByRole("gridcell", { name: "9007199254740993" }).waitFor();
  await checkSqlRoom(page, false);
  await page.getByRole("gridcell", { name: "12345678901234567890.123456789012345678" }).focus();
  await page.keyboard.press("Enter");
  await page.getByRole("dialog", { name: "Inspect value" }).getByText("12345678901234567890.123456789012345678", { exact: true }).waitFor();
  await page.keyboard.press("Escape");
  await page.evaluate(() => { window.failPage = true; });
  await button("Next result page").click();
  await button("Retry page fetch").waitFor();
  await page.getByRole("gridcell", { name: "NULL", exact: true }).waitFor();
  const beforePageRetry = (await starts()).length;
  await button("Retry page fetch").click();
  await page.getByRole("gridcell", { name: "Empty text", exact: true }).waitFor();
  await page.getByRole("gridcell", { name: "0 bytes", exact: true }).waitFor();
  assert.equal((await starts()).length, beforePageRetry);
  const query = "select p.id,p.name from public.type_cases p where p.id=2;";
  await setText(1, query);
  await button("Format SQL").click();
  await button("Undo formatting").waitFor();
  const validation = (await calls("editor_validate_format")).at(-1);
  assert.equal(validation.source, query);
  assert.match(validation.candidate, /\n/);
  assert.equal((await starts()).length, beforePageRetry);
  await button("Undo formatting").click();
  await note("Formatting undone.").waitFor();
  await runAll();
  assert.equal((await starts()).at(-1).source, query);

  // WebKit reports a composed character for Option–Shift–F on macOS.
  const macChord = (code, overrides = {}) => editor(1).evaluate((element, { code, overrides }) => {
    const event = new KeyboardEvent("keydown", { code, key: "Ï", altKey: true, shiftKey: true, ...overrides,
      bubbles: true, cancelable: true });
    return element.dispatchEvent(event);
  }, { code, overrides });
  const beforeChord = (await calls("editor_validate_format")).length;
  await editor(1).focus();
  // Observe the editor's shortcut handler in isolation from Monaco's ordinary
  // text keybindings, which may also prevent the browser's default action.
  await macChord("KeyG");
  await macChord("KeyF", { metaKey: true });
  await macChord("KeyF", { ctrlKey: true });
  await macChord("KeyF", { shiftKey: false });
  await macChord("KeyF", { altKey: false });
  await macChord("KeyF", { isComposing: true });
  assert.equal(await button("Format SQL").isEnabled(), true);
  assert.equal((await calls("editor_validate_format")).length, beforeChord);
  assert.equal(await macChord("KeyF"), false);
  await button("Undo formatting").waitFor();
  assert.equal((await calls("editor_validate_format")).length, beforeChord + 1);
  // Chromium's native editing command produces a trusted cancellable
  // historyUndo event, separately from the editor's Command/Ctrl-Z keybinding.
  const protocol = await page.context().newCDPSession(page);
  await protocol.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Unidentified", commands: ["undo"] });
  await note("Formatting undone.").waitFor();
  const menuConsumed = action => page.evaluate(action => !document.dispatchEvent(new Event("datastratum:editor-" + action, { cancelable: true })), action);
  assert.equal(await menuConsumed("redo"), true);
  await note("Formatted document.").waitFor();
  assert.equal(await menuConsumed("undo"), true);
  await note("Formatting undone.").waitFor();
  await runAll();
  assert.equal((await starts()).at(-1).source, query);
  const filter = page.getByRole("searchbox", { name: "Filter objects on this page" });
  await filter.focus(); await page.keyboard.insertText("catalog-filter");
  assert.equal(await menuConsumed("undo"), false);
  await protocol.send("Input.dispatchKeyEvent", { type: "rawKeyDown", key: "Unidentified", commands: ["undo"] });
  await page.waitForFunction(() => document.querySelector('input[aria-label="Filter objects on this page"]').value === "");
  await protocol.detach();

  const withBindings = "select :amount::numeric,$3::text from public.orders where status=:status;";
  const beforeParameterFormat = (await starts()).length;
  await setText(1, withBindings);
  await button("Format SQL").click();
  await note("Formatted document.").waitFor();
  const formattedParameters = (await calls("editor_validate_format")).at(-1);
  assert.match(formattedParameters.candidate, /:amount::numeric/);
  assert.ok(formattedParameters.candidate.includes("$3::text"));
  assert.match(formattedParameters.candidate, /status = :status/);
  await button("Undo formatting").click();
  await note("Formatting undone.").waitFor();
  assert.equal((await starts()).length, beforeParameterFormat);

  // Select a complete first line, with the caret at its right end.
  await setText(1, query + "\nselect 3;");
  await page.keyboard.press(process.platform === "darwin" ? "Meta+ArrowUp" : "Control+Home");
  await page.keyboard.press("Home");
  await page.keyboard.press("Shift+End");
  await page.getByRole("button", { name: /^Run selection/ }).waitFor();
  await button("Format SQL").click();
  await note("Formatted selection.").waitFor();
  await editor(1).focus();
  await page.keyboard.press("ControlOrMeta+z");
  await note("Formatting undone.").waitFor();
  assert.equal(await button("Undo formatting").count(), 0);
  await page.getByRole("button", { name: /^Run selection/ }).click();
  const formattedUndo = (await starts()).at(-1);
  assert.equal(formattedUndo.source, query + "\nselect 3;");
  assert.deepEqual([formattedUndo.start, formattedUndo.end], [0, query.length]);
  await runAll();
  assert.equal((await starts()).at(-1).scope, "all");
  await button("Run options").click();
  await button("Run current statement").click();
  assert.deepEqual([(await starts()).at(-1).scope, (await starts()).at(-1).start], ["statement", query.length]);

  await setText(1, "update public.type_cases set id=2 where id=1;");
  await page.keyboard.press("Home");
  for (let i = 0; i < 33; i++) await page.keyboard.press("Shift+ArrowRight");
  await note("Incomplete statement").waitFor();
  const blocked = (await starts()).length;
  assert.ok(await page.getByRole("button", { name: /^Run selection/ }).isDisabled());
  await page.keyboard.press("Control+Enter");
  assert.equal((await starts()).length, blocked);

  await page.evaluate(() => { window.rejectFormat = true; });
  await setText(1, "select 'x'\n'y';");
  await button("Format SQL").click();
  await note("Protected SQL changed.").waitFor();
  await runAll();
  assert.equal((await starts()).at(-1).source, "select 'x'\n'y';");
  await page.evaluate(() => { window.rejectFormat = false; });

  await button("Transaction · Idle").click();
  await button("Begin transaction").click();
  await button("Transaction · Active").waitFor();
  await newDoc.click();
  await editor(2).waitFor();
  await button("Transaction · Idle").waitFor();
  await tab("query-1.sql").click();
  await button("Transaction · Active").waitFor();
  await setText(1, sql);
  await page.evaluate(() => { window.nextSqlState = "fail"; });
  await runAll();
  await tab("Statement 3, Not run").waitFor();
  await tab("Statement 2, Failed").click();
  await tab("Messages").click();
  await note("23505").waitFor();
  await note("Fixture uniqueness conflict.").waitFor();
  assert.equal(await button("Run all").isDisabled(), false);
  await setText(1, "ROLLBACK TO SAVEPOINT previous_work;");
  await runAll();
  await button("Transaction · Active").waitFor();
  assert.equal((await starts()).at(-1).source, "ROLLBACK TO SAVEPOINT previous_work;");
  await setText(1, sql);
  await page.evaluate(() => { window.nextSqlState = "fail"; });
  await runAll();
  await button("Roll back").click();
  await button("Transaction · Idle").waitFor();
  assert.equal((await starts()).at(-1).source, "ROLLBACK");

  for (const finished of [false, true]) {
    await page.evaluate(value => { window.nextSqlState = "busy"; window.finishBeforeCancel = value; }, finished);
    await runAll();
    await button("Cancel").click();
    await tab("Statement 2, Not run").waitFor();
    await tab(finished ? "Statement 1, Completed" : "Statement 1, Cancelled").waitFor();
  }
  await page.evaluate(() => { window.nextSqlState = "reject"; });
  await runAll();
  await note("Fixture admission rejected.").waitFor();
  assert.equal(await button("Run all").isDisabled(), false);
  await page.evaluate(() => { window.nextSqlState = "lost"; });
  const lost = (await starts()).length;
  await runAll();
  await tab("Statement 3, Completed").waitFor();
  assert.equal((await starts()).length, lost + 1);
  await page.evaluate(() => { window.nextSqlState = "unknown"; });
  await runAll();
  await button("Open verification editor").click();
  await editor(3).waitFor();
  await page.getByRole("contentinfo").getByText("editor-2", { exact: true }).waitFor();
  await tab("query-1.sql").click();
  assert.ok(await button("Run all").isDisabled());
  await button("Close query-1.sql").click();
  await button("Keep editing").click();
  await tab("query-1.sql").waitFor();
  await tab("query-2.sql").click();
  const windowsSource = "select '🗂️';\r\nselect 2;";
  await paste(2, windowsSource);
  await editor(2).focus();
  await page.keyboard.press("Home"); await page.keyboard.press("Shift+End");
  await page.getByRole("button", { name: /^Run selection/ }).click();
  const windowsRun = (await starts()).at(-1);
  assert.equal(windowsRun.source, windowsSource);
  assert.deepEqual([windowsRun.start, windowsRun.end], [windowsSource.indexOf("select 2"), windowsSource.length]);
  await paste(2, "select * from typ");
  await page.keyboard.press("Control+Space");
  const suggestion = page.locator(".suggest-widget .monaco-list-row").filter({ hasText: "type_cases" }).first();
  await suggestion.waitFor();
  await page.keyboard.press("Enter");
  await runAll();
  assert.equal((await starts()).at(-1).source, 'select * from "public"."type_cases"');
  await paste(2, "select ' style=\"width:7px\" <div>';");
  const raw = (await starts()).length;
  await page.evaluate(() => { window.holdFormat = true; });
  await button("Format SQL").click();
  await page.waitForFunction(() => typeof window.finishFormat === "function");
  await setText(2, "select 292;");
  await page.evaluate(() => { window.holdFormat = false; window.finishFormat(); });
  await note("Draft or selection changed. Format again.").waitFor();
  assert.equal((await starts()).length, raw);
  await runAll();
  assert.equal((await starts()).at(-1).source, "select 292;");
  await page.getByRole("gridcell", { name: "9007199254740993" }).waitFor();
  await page.evaluate(() => { window.contextError = true; window.dispatchEvent(new Event("focus")); });
  await button("Check connection").waitFor();
  assert.ok(await button("Run all").isDisabled());
  await page.getByRole("gridcell", { name: "9007199254740993" }).waitFor();
  await page.evaluate(() => { window.contextError = false; });
  await button("Check connection").click();
  await page.getByRole("contentinfo").getByText("editor-3", { exact: true }).waitFor();
  await runAll();
  assert.equal((await starts()).at(-1).source, "select 292;");
  const beforeSize = (await starts()).length;
  await paste(2, "select '" + "語".repeat(175000) + "';");
  await note("SQL exceeds the editor size limit").waitFor();
  assert.ok(await button("Run all").isDisabled());
  assert.equal((await starts()).length, beforeSize);
  await setText(2, "select 1;");
  for (const width of [1440, 1100, 850, 390]) {
    await page.setViewportSize({ width, height: 900 });
    for (const action of ["Format SQL", "Run all"]) {
      const box = await button(action).boundingBox();
      assert.ok(box && box.x >= 0 && box.x + box.width <= width, action + " off screen at " + width);
    }
    const box = await page.getByRole("button", { name: /^Run statement/ }).boundingBox();
    assert.ok(box && box.x >= 0 && box.x + box.width <= width, "Run statement off screen at " + width);
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  const cappedStatements=["SELECT :first::integer;","SELECT :second::integer;"],cappedSql=cappedStatements.join("\n");
  await setText(2,cappedSql);
  await page.evaluate(statements=>{
    window.nextSqlState="capped";
    window.sqlBindingCases=statements.map((text,index)=>({text,keys:[index ? ":second" : ":first"],
      occurrences:[{keyIndex:0,from:7,to:index ? 14 : 13,cast:"integer"}]}));
  },cappedStatements);
  await button("Run all").click();
  await page.getByRole("textbox",{name:"Value for :first"}).fill("12");
  await page.getByRole("textbox",{name:"Value for :second"}).fill("34");
  await button("Run 2 statements").click();await tab("Statement 2, Completed").click();
  await note("Query completed. Showing the first 2 rows.").waitFor();
  assert.equal(await page.locator(".sql-warning:visible").count(),0);
  await setText(2,"SELECT 56;");
  await button("Run again and export all rows…").click();
  const cappedReview=page.getByRole("dialog",{name:"Run again and export",exact:true});
  await cappedReview.getByText(/Data may have changed since the original run/).waitFor();
  await cappedReview.getByText(cappedStatements[1],{exact:true}).waitFor();
  const cappedExport=(await calls("query_export_options")).at(-1).request.source;
  assert.deepEqual(cappedExport.bindings,[{key:":second",value:"34"}]);
  assert.equal(cappedExport.sql,(await starts()).at(-1).source);
  await cappedReview.getByRole("button",{name:"Back"}).click();
  async function openAttachedBlank(n){
    await newDoc.click();await editor(n).waitFor();
    await button("Transaction · Idle").click();await button("Begin transaction").click();
    await button("Transaction · Active").click();await button("Roll back transaction").click();
    await button("Transaction · Idle").waitFor();
  }
  await openAttachedBlank(4);
  await page.evaluate(() => { window.closeMode = "still_attached"; });
  await button("Close query-4.sql").click();
  await button("Check close status").click();
  await page.getByRole("status").filter({ hasText: "query-4.sql is still attached to its original session." }).waitFor();
  await page.evaluate(() => { window.closeMode = "released"; });
  await button("Close query-4.sql").click();
  await tab("query-4.sql").waitFor({ state: "detached" });
  await page.getByRole("status").filter({ hasText: "Fixture audit retirement unconfirmed." }).waitFor();
  await button("Dismiss session notice").click();
  await openAttachedBlank(5);
  await page.evaluate(() => { window.closeMode = "lost"; window.probeUnavailable = true; });
  await button("Close query-5.sql").click();
  const closeCalls = (await calls("editor_close")).length;
  await button("Check close status").click();
  await page.getByRole("status").filter({ hasText: "Close status is unavailable. The draft and last displayed result remain here." }).waitFor();
  await page.evaluate(() => { window.probeUnavailable = false; });
  await button("Check close status").click();
  await tab("query-5.sql").waitFor({ state: "detached" });
  assert.equal((await calls("editor_close")).length, closeCalls);
  await button("Dismiss session notice").click();
  async function disconnect() {
    await button("Find a command").click();
    await page.getByRole("textbox", { name: "Search commands" }).fill("Disconnect current");
    await page.keyboard.press("Enter");
  }
  await disconnect(); await button("Keep editing").click();
  assert.equal((await calls("profile_disconnect")).length, 0);
  await page.evaluate(() => { window.disconnectWarning = true; });
  await disconnect(); await button("Disconnect").click();
  await page.getByRole("contentinfo").getByText("No active session").waitFor();
  await page.getByRole("status").filter({ hasText: "Fixture shutdown and activity recording could not be confirmed." }).waitFor();
  await button("Dismiss session notice").click();
  assert.deepEqual(await page.evaluate(() => [...new Set(window.sqlCsp)].slice(0, 20)), []);
  await page.close();
}
