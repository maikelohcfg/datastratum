import assert from "node:assert/strict";
import { resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

export const firstSql = 'SELECT\n    s."id" AS "id"\nFROM "public"."orders" AS s\nLIMIT 100;';
export const finalSql = `SELECT
    r."name" AS "customer",
    pg_catalog.sum(s."total") AS "gross"
FROM "public"."orders" AS s
LEFT JOIN "public"."customers" AS r
    ON r."id" OPERATOR(pg_catalog.=) s."customer_id"
WHERE s."status" OPERATOR(pg_catalog.=) E'paid'::pg_catalog."text"
  AND s."total" OPERATOR(pg_catalog.>=) E'9007199254740993.01'::pg_catalog."numeric"
GROUP BY r."name"
ORDER BY 2 DESC NULLS LAST
LIMIT 17;`;

// A controlled native boundary for the renderer. PostgreSQL SQL and result-type
// conformance are verified independently in crates/postgres/tests/query_builder.rs.
export function installFixture({ firstSql, finalSql }) {
  window.isTauri = true;
  const target = {
    connectionId: "profile-commerce", connectionRevision: 3, sessionId: "catalog-commerce",
    connectionName: "Commerce", environment: "Development", database: "commerce",
    schema: "public", host: "127.0.0.1", port: 15432, engine: "PostgreSQL", transaction: "Idle",
  };
  const role = "ds_reader";
  const relation = (name, specs) => ({
    name, schema: "public", columns: specs.map(([name, nativeType, aggregates], i) => ({
      number: i + 1, name, nativeType, nullable: false, comparable: true, aggregates,
    })),
  });
  const numeric = ["count", "sum", "avg", "min", "max"];
  const ordered = ["count", "min", "max"];
  const source = relation("orders", [
    ["id", "bigint", numeric], ["customer_id", "bigint", numeric], ["status", "text", ordered],
    ["placed_at", "timestamp with time zone", ordered], ["total", "numeric(18,2)", numeric], ["row_version", "integer", numeric],
  ]);
  const related = relation("customers", [["id", "bigint", numeric], ["name", "text", ordered], ["credit_limit", "numeric(24,8)", numeric]]);
  const fk = { id: 42, name: "orders_customer_id_fkey", targetSchema: "public", targetTable: "customers",
    columns: [{ source: 2, target: 1, sourceName: "customer_id", targetName: "id" }] };
  const table = { ...source, role, tabId: "table-orders", connectionId: target.connectionId,
    connectionRevision: target.connectionRevision, kind: "table", keyColumns: [1],
    columns: source.columns.map(c => ({ ...c, hasDefault: false, generated: false, identity: false, insertable: false, updatable: false })),
    foreignKeys: [{ ...fk, columns: [2] }], canInsert: false, canUpdate: false, canDelete: false, readOnlyReason: "Read-only role." };
  let sequence = 0;
  const tickets = new Map(), requests = new Map(), editors = new Map(), released = new Set();
  const f = window.builderFixture = {
    calls: [], live: editors, current: target, hold: null, waiting: {}, fault: null, cleanupOffline: false, revokeId: false,
    unexpected: [], issued: [],
  };
  async function hold(name) {
    if (f.hold !== name) return;
    f.hold = null;
    await new Promise(resolve => { f.waiting[name] = resolve; });
    delete f.waiting[name];
  }
  function check(ok, detail) {
    if (!ok) {
      f.unexpected.push(detail);
      throw new Error(detail);
    }
  }
  function response(query) {
    if (query.limit === 17) {
      const columns = [{ name: "customer", nativeType: "text" }, { name: "gross", nativeType: "numeric" }];
      if (query.projections[0].alias === "gross") {
        const sql = finalSql.replace('r."name" AS "customer",\n    pg_catalog.sum(s."total") AS "gross"',
          'pg_catalog.sum(s."total") AS "gross",\n    r."name" AS "customer"').replace("ORDER BY 2", "ORDER BY 1");
        return { sql, columns: columns.reverse() };
      }
      return { sql: finalSql, columns };
    }
    // The fixture returns the two recorded SQL specimens. Intermediate authoring
    // tests inspect the structured request and never dispatch this initial example.
    const columns = query.projections.map(p => {
      const c = (p.field?.side === "target" ? related : source).columns.find(c => c.number === p.field?.column);
      return { name: p.alias ?? c?.name ?? "count_rows", nativeType: p.aggregate === "field" ? c?.nativeType ?? "text" : "numeric" };
    });
    return { sql: firstSql, columns };
  }
  const clone = value => structuredClone(value);
  function statement(s) { return { from: 0, to: s.length, startLine: 1, endLine: s.split("\n").length }; }
  function retire(editorId) {
    editors.delete(editorId);
    for (const [id, request] of requests) if (request.id === editorId) released.add(id);
  }
  window.__TAURI_INTERNALS__ = { async invoke(command, args = {}) {
    if (command === "mcp_inbox") return { paired: 0, pending: 0, clients: [] };
    if (command === "mcp_assistants_state") return { endpoint: { status: "off", port: null, url: null, message: null, warning: null }, logins: [], trusts: [], ended: [], storeError: null };
    f.calls.push({ command, args: clone(args) });
    if (command === "sqlserver_launcher") return false;
    if (command === "workbench_context") return f.current ? { state: "connected", target: clone(f.current) } : { state: "disconnected" };
    if (command === "profiles_list" || command === "export_list") return [];
    if (command === "shell_ready" || command === "table_close" || command === "table_close_request") return null;
    if (command === "schema_objects") return {
      context: { operationId: "list", sessionId: f.current.sessionId, connectionId: f.current.connectionId, connectionRevision: f.current.connectionRevision },
      schema: "public", objects: [{ name: "orders", kind: "BASE TABLE" }], nextAfter: null,
    };
    if (command === "table_open") return { ...table, connectionId: f.current.connectionId, connectionRevision: f.current.connectionRevision };
    if (command === "table_available") return true;
    if (command === "table_draft") return { version: 0, changes: [] };
    if (command === "table_page") return { rows: [{ rowId: "row-orders-01", hasEditIdentity: false,
      values: [{ kind: "int64", value: "1042" }, { kind: "int64", value: "16" }, { kind: "text", value: "paid" },
        { kind: "temporal", value: "2024-01-01T00:17:22Z" }, { kind: "decimal", value: "9007199254740993.01" }, { kind: "int64", value: "1" }],
    }], nextCursor: null, hasMore: false };
    if (command === "editor_draft_ticket") {
      check(args.sessionId === target.sessionId && args.kind === "builder", "Wrong draft ticket owner");
      const id = crypto.randomUUID();
      f.issued.push(id);
      await hold("ticket");
      if (f.fault === "ticket_reply_lost") { f.fault = null; throw "Fixture ticket reply lost."; }
      return id;
    }
    if (command === "builder_metadata") {
      check(args.sessionId === target.sessionId && args.tabId === table.tabId &&
        (args.foreignKey == null || args.foreignKey === fk.id), "Metadata was requested for an unexpected target");
      const visibleSource = f.revokeId ? { ...source, columns: source.columns.filter(c => c.number !== 1) } : source;
      const metadata = { catalogId: "descriptor-" + ++sequence, sourceTabId: table.tabId, connectionId: target.connectionId,
        connectionRevision: target.connectionRevision, role, database: target.database, source: visibleSource,
        target: args.foreignKey === fk.id ? related : null, relationships: [fk], foreignKey: args.foreignKey ?? null };
      tickets.set(metadata.catalogId, metadata);
      await hold("metadata");
      return clone(metadata);
    }
    if (command === "builder_preview" || command === "builder_open_editor") {
      const m = tickets.get(args.catalogId);
      check(m && args.sessionId === target.sessionId && args.tabId === table.tabId, "Invalid source ticket on builder request");
      check(m.foreignKey === (args.query.join?.foreignKey ?? null), "Builder request used a ticket for another join");
      if (command === "builder_preview") {
        await hold("preview");
        if (f.revokeId && m.source.columns.some(c => c.number === 1)) throw "The table or its effective privileges changed. Reload the available fields.";
        return response(args.query);
      }
      const key = args.requestId;
      check(f.issued.includes(key), "Builder sent an open before native issued its ticket");
      if (f.fault === "expired_ticket") { f.fault = null; released.add(key); throw "This SQL draft ticket expired. Request a new ticket."; }
      if (released.has(key)) throw "This SQL draft request was released.";
      let accepted = requests.get(key);
      if (!accepted) {
        const id = "editor-builder-" + ++sequence;
        const snap = { editorId: id, connectionId: target.connectionId, connectionRevision: target.connectionRevision, transaction: "idle", batch: null };
        accepted = { id, query: clone(args.query), catalog: args.catalogId, adopted: false, snap };
        requests.set(key, accepted);
        editors.set(id, accepted);
      }
      check(accepted.catalog === args.catalogId && JSON.stringify(accepted.query) === JSON.stringify(args.query), "A handoff retry changed the signed input");
      await hold("open");
      if (f.fault === "open_reply_lost") { f.fault = null; throw "Fixture open reply lost."; }
      return { editor: clone(accepted.snap), sql: response(args.query).sql };
    }
    if (command === "builder_adopt_editor") {
      const r = requests.get(args.requestId);
      if (released.has(args.requestId)) throw "This SQL draft request was released.";
      check(args.sessionId === target.sessionId && r?.id === args.editorId && editors.has(r.id), "Adoption changed the editor or target");
      r.adopted = true;
      await hold("adopt");
      if (f.fault === "adopt_reply_lost") { f.fault = null; throw "Fixture adoption reply lost."; }
      return;
    }
    if (command === "builder_release_editor") {
      check(args.sessionId === target.sessionId, "Cleanup retargeted a query draft");
      if (f.cleanupOffline) throw "The fixture transport is unavailable.";
      const r = requests.get(args.requestId);
      if (!r?.adopted) { released.add(args.requestId); if (r) retire(r.id); }
      return;
    }
    if (command === "editor_preview") return args.source.trim() ? [statement(args.source)] : [];
    if (command === "editor_describe_parameters") return args.source.trim()
      ? [{ range: statement(args.source), keys: [], occurrences: [] }] : [];
    if (command === "editor_attached") {
      if (f.cleanupOffline) throw "The fixture transport is unavailable.";
      return editors.has(args.editorId);
    }
    if (command === "editor_close") {
      check(args.sessionId === target.sessionId, "SQL editor close used another target");
      if (f.cleanupOffline) throw "The fixture transport is unavailable.";
      retire(args.editorId);
      return;
    }
    if (command === "editor_peek" || command === "editor_start" || command === "editor_page") {
      const entry = editors.get(args.editorId);
      check(entry && args.sessionId === target.sessionId, "SQL command used an unowned editor");
      if (command === "editor_peek") return clone(entry.snap);
      if (command === "editor_start") {
        check(entry.adopted, "Query execution preceded adoption");
        entry.snap.batch = { id: args.requestId, scope: args.scope, active: false, cancelRequested: false,
          statements: [{ range: statement(args.source), state: "completed", pages: 1, rows: "1", affectedRows: null, commandTag: "SELECT", sqlstate: null, message: null }] };
        return clone(entry.snap);
      }
      check(args.runId === entry.snap.batch?.id, "Result page was requested from another run");
      return { columns: response(entry.query).columns, firstRow: "1", page: { encodedBytes: 103, rows: [[{ kind: "text", value: "Customer 16" }, { kind: "decimal", value: "9007199254740993.01" }]] } };
    }
    // A single-connection host has no workspace registry; the shell then runs one pane.
    if (command === "workspaces_list") throw "Not a multi-connection host";
    // Every page asks once, when it starts, whether a scheduled-run close question is open
    // for its window. None is.
    if (command === "schedule_close_pending") return null;
    check(false, "Unexpected native command " + command);
  } };
}

const byButton = (root, name) => root.getByRole("button", { name, exact: typeof name === "string" });
const calls = (page, name) => page.evaluate(name => window.builderFixture.calls.filter(c => c.command === name).map(c => c.args), name);
const waitCommand = (page, name, count = 1) => page.waitForFunction(({ name, count }) =>
  window.builderFixture.calls.filter(c => c.command === name).length >= count, { name, count });
const tabs = page => page.getByRole("tablist", { name: "Workspace tabs" });
const sqlEditor = page => page.getByRole("textbox", { name: /^SQL editor / });
const dialog = (page, name) => page.getByRole("dialog", { name, exact: true });

async function choose(select, label) {
  const options = await select.locator("option").evaluateAll(items => items.map(o => ({ value: o.value, label: o.textContent.trim() })));
  const match = options.filter(o => typeof label === "string" ? o.label === label : label.test(o.label));
  assert.equal(match.length, 1, `Expected one matching option for ${label}: ${options.map(o => o.label).join(", ")}`);
  await select.selectOption(match[0].value);
}

async function focused(page, locator) {
  await locator.waitFor();
  const element = await locator.elementHandle();
  await page.waitForFunction(e => e === document.activeElement || e.contains(document.activeElement), element);
  await element.dispose();
}

async function openData(page) {
  await byButton(page, "orders").click();
  await page.getByRole("grid", { name: "Table data" }).getByText("1042", { exact: true }).waitFor();
}

export async function enterBuilder(page) {
  await openData(page);
  await byButton(page, /^(Open )?(Visual )?Query builder$/i).click();
  await byButton(page, "Add column").waitFor();
  await waitCommand(page, "builder_preview");
  return tabs(page).getByRole("tab", { selected: true }).getAttribute("id");
}

async function authorAndRun(page) {
  const builderTab = await enterBuilder(page);
  await byButton(page, "Add join").click();
  const relationship = dialog(page, "Join a related table");
  await choose(relationship.getByLabel("Relationship", { exact: true }), /customers/);
  await choose(relationship.getByLabel("Join type", { exact: true }), /LEFT JOIN/i);
  await byButton(relationship, "Apply join").click();
  await page.waitForFunction(() => window.builderFixture.calls.some(c => c.command === "builder_metadata" && c.args.foreignKey === 42));

  await byButton(page, "Edit id").click();
  let form = dialog(page, "Edit output column");
  await choose(form.getByLabel("Field", { exact: true }), /customers\.name\b/);
  await form.getByLabel("Output name", { exact: true }).fill("customer");
  await byButton(form, "Save column").click();
  await byButton(page, "Add column").click();
  form = dialog(page, "Add output column");
  await choose(form.getByLabel("Expression", { exact: true }), "SUM");
  await choose(form.getByLabel("Field", { exact: true }), /orders\.total\b/);
  await form.getByLabel("Output name", { exact: true }).fill("gross");
  await byButton(form, "Add column").click();

  async function addFilter(field, operator, value) {
    await byButton(page, "Add filter").click();
    const f = dialog(page, "Add filter");
    await choose(f.getByLabel("Column", { exact: true }), field);
    await choose(f.getByLabel("Comparison", { exact: true }), operator);
    if (operator instanceof RegExp) {
      await f.getByLabel("Filter value").fill("invalid decimal");
      await byButton(f, "Add filter").click();
      await f.getByRole("alert").waitFor();
      assert.equal((await calls(page, "builder_open_editor")).length, 0);
    }
    await f.getByLabel("Filter value", { exact: true }).fill(value);
    await byButton(f, "Add filter").click();
  }
  await addFilter(/orders\.status\b/, "=", "paid");
  await addFilter(/orders\.total\b/, /^(>=|≥)$/, "9007199254740993.01");
  await byButton(page, "Edit options").click();
  form = dialog(page, "Grouping and order");
  assert.equal(await form.getByLabel("Group projected fields").isChecked(), true);
  await byButton(form, "Add sort").click();
  await choose(form.getByLabel("Sort output 1", { exact: true }), "gross");
  await choose(form.getByLabel("Sort direction 1", { exact: true }), "DESC");
  await choose(form.getByLabel("NULL placement 1", { exact: true }), "NULLS LAST");
  await form.getByLabel("Row limit", { exact: true }).fill("17");
  await byButton(form, "Apply options").click();
  await page.waitForFunction(() => window.builderFixture.calls.some(c => c.command === "builder_preview" && c.args.query.limit === 17));
  const last = (await calls(page, "builder_preview")).at(-1);
  assert.deepEqual(last.query.join, { foreignKey: 42, kind: "left" });
  assert.deepEqual(last.query.projections, [
    { aggregate: "field", field: { side: "target", column: 2 }, alias: "customer" },
    { aggregate: "sum", field: { side: "source", column: 5 }, alias: "gross" },
  ]);
  assert.equal(last.query.grouped, true);
  assert.deepEqual(last.query.filters.map(f => [f.field, f.operator, f.value?.value]), [
    [{ side: "source", column: 3 }, "eq", "paid"],
    [{ side: "source", column: 5 }, "ge", "9007199254740993.01"],
  ]);
  assert.deepEqual(last.query.order, [{ projection: 2, descending: true, nullsFirst: false }]);
  assert.deepEqual(await calls(page, "editor_start"), []);
  assert.deepEqual(await calls(page, "builder_open_editor"), []);
  const preview = page.getByLabel("Generated PostgreSQL statement", { exact: true });
  await preview.waitFor();
  assert.deepEqual(await preview.locator("li code").allTextContents(), finalSql.split("\n"));

  await byButton(page, "Edit join").click();
  await choose(relationship.getByLabel("Relationship", { exact: true }), "No join");
  await byButton(relationship, "Remove join and dependent items").waitFor();
  await page.keyboard.press("Escape");
  await relationship.waitFor({ state: "hidden" });
  assert.equal((await calls(page, "builder_metadata")).at(-1).foreignKey, 42);

  // Changing the output order moves the sort with the selected output.
  await byButton(page, "Move gross up").click();
  await page.waitForFunction(() => window.builderFixture.calls.filter(c => c.command === "builder_preview").at(-1).args.query.order[0]?.projection === 1);
  await preview.getByText("ORDER BY 1 DESC NULLS LAST", { exact: true }).waitFor();
  await byButton(page, "Move gross down").click();
  await page.waitForFunction(() => window.builderFixture.calls.filter(c => c.command === "builder_preview").at(-1).args.query.order[0]?.projection === 2);
  await byButton(page, "Open in SQL editor").click();
  await focused(page, sqlEditor(page));
  const firstTab = await tabs(page).getByRole("tab", { selected: true }).getAttribute("id");
  assert.notEqual(firstTab, builderTab);
  await page.waitForFunction(sql => window.builderFixture.calls.some(c => c.command === "editor_describe_parameters" && c.args.source === sql), finalSql);
  const [opened] = await calls(page, "builder_open_editor");
  assert.deepEqual(opened.query, last.query);
  assert.equal(opened.catalogId, last.catalogId);
  const [adopted] = await calls(page, "builder_adopt_editor");
  assert.equal(opened.requestId, adopted.requestId);
  assert.equal(opened.sessionId, "catalog-commerce");
  assert.equal(opened.tabId, "table-orders");
  assert.equal((await calls(page, "editor_start")).length, 0);
  await page.getByRole("button", { name: /^Run statement/ }).click();
  await page.getByRole("gridcell", { name: "9007199254740993.01", exact: true }).waitFor();
  const [run] = await calls(page, "editor_start");
  assert.equal(run.editorId, adopted.editorId);
  assert.equal(run.source, finalSql);
  assert.equal(run.scope, "statement");

  const edited = "SELECT 49 AS manually_edited;";
  await sqlEditor(page).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(edited);
  await page.waitForFunction(sql => window.builderFixture.calls.some(c => c.command === "editor_describe_parameters" && c.args.source === sql), edited);
  await page.locator("#" + builderTab).click();
  await byButton(page, "Open in SQL editor").click();
  await focused(page, sqlEditor(page));
  const handoffs = await calls(page, "builder_open_editor");
  const adoptions = await calls(page, "builder_adopt_editor");
  assert.equal(handoffs.length, 2);
  assert.notEqual(handoffs[0].requestId, handoffs[1].requestId);
  assert.deepEqual(handoffs[0].query, handoffs[1].query);
  assert.notEqual(adoptions[0].editorId, adoptions[1].editorId);
  assert.match(await page.locator(".monaco-editor:visible .view-lines").innerText(), /pg_catalog\.sum/);
  await page.locator("#" + firstTab).click();
  // The active tab attaches its retained Monaco model on demand. Wait for the
  // visible view to paint the edited draft before reading its text.
  await page.locator(".monaco-editor:visible .view-lines")
    .filter({hasText:"manually_edited"}).waitFor();
  assert.equal((await calls(page, "editor_start")).length, 1);
  assert.deepEqual(await page.evaluate(() => Object.keys(localStorage).filter(k =>
    /paid|9007199254740993|SELECT|manually_edited/.test(k + localStorage[k]))), []);
}

async function retryAdoption(page) {
  await enterBuilder(page);
  await page.evaluate(() => { window.builderFixture.fault = "adopt_reply_lost"; });
  await byButton(page, "Open in SQL editor").click();
  await waitCommand(page, "builder_adopt_editor");
  assert.equal(await sqlEditor(page).count(), 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
  await byButton(page, /Retry.*(open|handoff|SQL|editor|draft)|Try again/i).click();
  await focused(page, sqlEditor(page));
  const opened = await calls(page, "builder_open_editor");
  const adopted = await calls(page, "builder_adopt_editor");
  assert.equal(new Set(opened.map(c => c.requestId)).size, 1);
  assert.deepEqual(await page.evaluate(() => window.builderFixture.issued), [opened[0].requestId]);
  assert.equal(new Set(adopted.map(c => c.editorId)).size, 1);
  assert.ok(adopted.length >= 2);
  assert.ok(adopted.every(c => c.requestId === opened[0].requestId && c.sessionId === "catalog-commerce"));
  assert.equal(await page.evaluate(() => window.builderFixture.live.size), 1);
  assert.equal(await tabs(page).getByRole("tab", { name: /query-\d+\.sql/ }).count(), 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function recoverUnansweredOpen(page) {
  await enterBuilder(page);
  await page.clock.install();
  await page.evaluate(() => { window.builderFixture.hold = "open"; });
  await byButton(page, "Open in SQL editor").click();
  await page.waitForFunction(() => !!window.builderFixture.waiting.open);
  await page.clock.fastForward(31_000);
  await byButton(page, "Retry opening SQL editor").click();
  await focused(page, sqlEditor(page));
  await page.evaluate(() => window.builderFixture.waiting.open());
  await page.waitForFunction(() => !window.builderFixture.waiting.open);
  const opened = await calls(page, "builder_open_editor");
  assert.equal(opened.length, 2);
  assert.deepEqual(opened[0], opened[1]);
  assert.deepEqual(await page.evaluate(() => window.builderFixture.issued), [opened[0].requestId]);
  assert.equal((await calls(page, "builder_adopt_editor")).length, 1);
  assert.equal(await page.evaluate(() => window.builderFixture.live.size), 1);
  assert.equal(await tabs(page).getByRole("tab", { name: /query-\d+\.sql/ }).count(), 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function closeWhilePending(page, phase) {
  await enterBuilder(page);
  await page.evaluate(phase => { window.builderFixture.hold = phase; }, phase);
  await byButton(page, "Open in SQL editor").click();
  await page.waitForFunction(phase => !!window.builderFixture.waiting[phase], phase);
  await byButton(page, /Close.*builder/i).click();
  // A clean builder closes immediately. A close confirmation may be required
  // for a pending handoff because the editor could already exist natively.
  const confirm = page.getByRole("dialog");
  if (await confirm.isVisible()) await byButton(confirm, /^(Close|Discard|Leave)/i).click();
  await page.evaluate(phase => window.builderFixture.waiting[phase](), phase);
  await page.waitForFunction(() => window.builderFixture.live.size === 0);
  assert.equal(await tabs(page).getByRole("tab", { name: /query-\d+\.sql/ }).count(), 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
  const [issued] = await page.evaluate(() => window.builderFixture.issued);
  await waitCommand(page, "builder_release_editor");
  const openCalls = await calls(page, "builder_open_editor");
  assert.equal(openCalls.length, phase === "ticket" ? 0 : 1);
  if (openCalls.length) assert.equal(openCalls[0].requestId, issued);
  const releases = await calls(page, "builder_release_editor");
  const closes = await calls(page, "editor_close");
  assert.ok(releases.length + closes.length > 0);
  assert.ok(releases.every(call => call.sessionId === "catalog-commerce" && call.requestId === issued));
  assert.ok(closes.every(call => call.sessionId === "catalog-commerce"));
}

async function renewUnopenedTicket(page) {
  await enterBuilder(page);
  await page.evaluate(() => { window.builderFixture.fault = "ticket_reply_lost"; });
  await byButton(page, "Open in SQL editor").click();
  const retry = byButton(page, "Retry opening SQL editor");
  await retry.waitFor();
  assert.deepEqual(await calls(page, "builder_open_editor"), []);
  await page.evaluate(() => { window.builderFixture.fault = "expired_ticket"; });
  await retry.click();
  await waitCommand(page, "builder_release_editor");
  assert.equal(await page.evaluate(() => window.builderFixture.live.size), 0);
  await retry.click();
  await focused(page, sqlEditor(page));
  const issued = await page.evaluate(() => window.builderFixture.issued);
  assert.equal(new Set(issued).size, 3);
  assert.deepEqual((await calls(page, "builder_open_editor")).map(a => a.requestId), issued.slice(1));
  assert.equal((await calls(page, "builder_adopt_editor"))[0].requestId, issued[2]);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function lateTarget(page) {
  await openData(page);
  await page.evaluate(() => { window.builderFixture.hold = "metadata"; });
  await byButton(page, "Query builder").click();
  await page.waitForFunction(() => !!window.builderFixture.waiting.metadata);
  await page.evaluate(() => {
    const f = window.builderFixture;
    f.current = { ...f.current, connectionId: "other-profile", connectionRevision: 8,
      sessionId: "catalog-replacement", connectionName: "Replacement", database: "other-database" };
    window.dispatchEvent(new Event("focus"));
  });
  await page.getByRole("region", { name: "Execution target" }).getByText("other-database", { exact: true }).waitFor();
  await page.evaluate(() => window.builderFixture.waiting.metadata());
  await page.waitForFunction(() => !window.builderFixture.waiting.metadata);
  assert.equal((await calls(page, "builder_open_editor")).length, 0);
  assert.ok((await calls(page, "builder_preview")).every(c => c.sessionId === "catalog-commerce"));
  assert.equal(await tabs(page).getByRole("tab", { name: /query-\d+\.sql/ }).count(), 0);
  assert.equal(await page.getByRole("button", { name: "Open in SQL editor", disabled: false }).count(), 0);
}

async function switchDuringHandoff(page) {
  await enterBuilder(page);
  await page.evaluate(() => { window.builderFixture.hold = "open"; });
  await byButton(page, "Open in SQL editor").click();
  await page.waitForFunction(() => !!window.builderFixture.waiting.open);
  await tabs(page).getByRole("tab", { name: "public.orders", exact: true }).click();
  await page.getByRole("grid", { name: "Table data" }).waitFor();
  await page.evaluate(() => window.builderFixture.waiting.open());
  await page.waitForFunction(() => !window.builderFixture.waiting.open && window.builderFixture.live.size === 0);
  assert.equal(await tabs(page).getByRole("tab", { name: "public.orders", selected: true }).count(), 1);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function resumeCleanup(page) {
  await enterBuilder(page);
  await page.evaluate(() => {
    window.builderFixture.hold = "open";
    window.builderFixture.cleanupOffline = true;
  });
  await byButton(page, "Open in SQL editor").click();
  await page.waitForFunction(() => !!window.builderFixture.waiting.open);
  await byButton(page, /Close.*builder/i).click();
  await page.evaluate(() => window.builderFixture.waiting.open());
  await page.waitForFunction(() => window.builderFixture.calls.filter(c => c.command === "builder_release_editor").length >= 3);
  assert.equal(await page.evaluate(() => window.builderFixture.live.size), 1);
  await page.evaluate(() => {
    window.builderFixture.cleanupOffline = false;
    window.dispatchEvent(new Event("focus"));
  });
  await page.waitForFunction(() => !window.builderFixture.live.size, undefined, { timeout: 12000 });
  const [opened] = await calls(page, "builder_open_editor");
  assert.ok((await calls(page, "builder_release_editor")).every(c => c.requestId === opened.requestId && c.sessionId === opened.sessionId));
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function keyboardAndNarrow(page) {
  await enterBuilder(page);
  await page.setViewportSize({ width: 760, height: 500 });
  const design = byButton(page, "Query design");
  const preview = byButton(page, "SQL preview");
  await preview.focus();
  await page.keyboard.press("Enter");
  await page.getByLabel("Generated PostgreSQL statement", { exact: true }).waitFor();
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
  await design.focus();
  await page.keyboard.press("Enter");
  const add = byButton(page, "Add filter");
  await add.focus();
  await page.keyboard.press("Enter");
  const form = dialog(page, "Add filter");
  await form.waitFor();
  assert.ok(await form.evaluate(e => e.contains(document.activeElement)));
  const box = await form.boundingBox();
  assert.ok(box.x >= 0 && box.y >= 0 && box.x + box.width <= 761 && box.y + box.height <= 501);
  await page.keyboard.press("Escape");
  await form.waitFor({ state: "hidden" });
  await focused(page, add);
  await byButton(page, "Back to Table Data").click();
  await page.getByRole("grid", { name: "Table data" }).waitFor();
  assert.equal((await calls(page, "builder_open_editor")).length, 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

async function revokedColumn(page) {
  await enterBuilder(page);
  await page.evaluate(() => { window.builderFixture.revokeId = true; });
  await byButton(page, "Edit options").click();
  const options = dialog(page, "Grouping and order");
  await options.getByLabel("Row limit", { exact: true }).fill("11");
  await byButton(options, "Apply options").click();
  await page.getByText("Table metadata changed", { exact: true }).waitFor();
  assert.equal(await byButton(page, "Open in SQL editor").isEnabled(), false);
  await byButton(page, "Reload available fields").click();
  await page.getByText(/Add an output column/i).first().waitFor();
  assert.equal((await calls(page, "builder_metadata")).at(-1).refresh, true);
  await byButton(page, "Add column").click();
  const output = dialog(page, "Add output column");
  const fields = await output.getByLabel("Field", { exact: true }).locator("option").allTextContents();
  assert.ok(fields.some(f => f.includes("orders.status")));
  assert.ok(!fields.some(f => /\borders\.id\b/.test(f)));
  await page.keyboard.press("Escape");
  assert.equal((await calls(page, "builder_open_editor")).length, 0);
  assert.equal((await calls(page, "editor_start")).length, 0);
}

export async function verifyQueryBuilder(browser, origin, watch) {
  for (const [description, run] of [
    ["compose and explicitly run an independent SQL draft", authorAndRun],
    ["retry an unconfirmed adoption", retryAdoption],
    ["recover an unanswered open without duplicating the editor", recoverUnansweredOpen],
    ["renew a lost or expired unused ticket before creating an editor", renewUnopenedTicket],
    ["close before native ticket delivery", page => closeWhilePending(page, "ticket")],
    ["close during native open", page => closeWhilePending(page, "open")],
    ["close after native adoption crosses a delayed reply", page => closeWhilePending(page, "adopt")],
    ["keep the selected Data tab during a delayed handoff", switchDuringHandoff],
    ["discard metadata delivered after a target change", lateTarget],
    ["reload the original metadata after a column grant changes", revokedColumn],
    ["navigate and dismiss by keyboard at 760 × 500", keyboardAndNarrow],
    ["reclaim an abandoned editor after the native bridge recovers", resumeCleanup],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
    watch(page);
    try {
      await page.addInitScript(installFixture, { firstSql, finalSql });
      await page.goto(origin);
      await run(page);
      assert.deepEqual(await page.evaluate(() => window.builderFixture.unexpected), []);
      console.log("Query builder passed · " + description);
    } catch (error) {
      const recent = await page.evaluate(() => window.builderFixture?.calls.slice(-12).map(c => c.command));
      const state = await page.locator("main").ariaSnapshot().catch(() => "");
      throw new Error("Query builder · " + description + "\n" + error.message +
        "\nRecent synthetic commands: " + recent?.join(", ") + "\n" + state.slice(-2400), { cause: error });
    } finally {
      await page.close();
    }
  }
}

// Also run this feature by itself against the built desktop assets.
if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const { chromium } = await import("playwright-core");
  const { preview } = await import("vite");
  const server = await preview({ root: fileURLToPath(new URL("../", import.meta.url)), logLevel: "silent",
    preview: { host: "127.0.0.1", port: 0, strictPort: true } });
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  let browser;
  try {
    const errors = [];
    browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
    await verifyQueryBuilder(browser, origin, page => {
      page.setDefaultTimeout(6000);
      page.on("pageerror", e => errors.push(e.message));
      page.on("request", r => { if (!r.url().startsWith(origin + "/")) errors.push("Unexpected external request"); });
    });
    assert.deepEqual(errors, []);
    console.log(`Verified packaged React assets on ${process.platform}/${process.arch}, Chromium ${browser.version()}.`);
  } finally {
    await browser?.close();
    await server.close();
  }
}
