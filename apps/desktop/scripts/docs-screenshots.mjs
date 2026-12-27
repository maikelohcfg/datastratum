// Render the public guide from the built interface using fictional desktop fixtures.
// Run `pnpm desktop:build` first, then `pnpm docs:pictures [output folder]`.
// Write light and dark PNGs to docs/images unless given another folder.
// The screenshots show the built interface with sample data in headless Chromium.
import { mkdir } from "node:fs/promises";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { preview } from "vite";
import { browserHost } from "../tests/browser-ux-fixture.mjs";
import { pageHost } from "../tests/page-host.mjs";
import { journeys } from "./docs-journeys.mjs";
import { multiHost } from "../tests/multi-connection-browser.mjs";

// Answers the SQLite commands the sample shop uses with the rows the desktop seeds (src-tauri/src/workbench/sqlite_files/sample.rs).
function shopHost() {
  const upstream = window.__TAURI_INTERNALS__.invoke, copy = structuredClone;
  const int = value => ({ kind: "int64", value: String(value) }), text = value => ({ kind: "text", value });
  const col = (name, declaredType, key = false) => ({ name, declaredType, key });
  const tables = {
    customers: { columns: [col("id", "INTEGER", true), col("name", "TEXT"), col("email", "TEXT"), col("city", "TEXT")], rows: [
      [1, "Maya Chen", "maya.chen@example.test", "Portland"], [2, "Jules Rivera", "jules.rivera@example.test", "Chicago"],
      [3, "Owen Patel", "owen.patel@example.test", "Austin"], [4, "Nia Brooks", "nia.brooks@example.test", "Boston"],
      [5, "Alex Novak", "alex.novak@example.test", "Seattle"]] },
    order_items: { columns: [col("id", "INTEGER", true), col("order_id", "INTEGER"), col("product_id", "INTEGER"), col("quantity", "INTEGER"),
      col("unit_price_cents", "INTEGER")], rows: [[1, 101, 1, 2, 1800], [2, 101, 2, 1, 1200], [3, 102, 3, 3, 950], [4, 102, 6, 1, 800],
      [5, 103, 4, 1, 2400], [6, 104, 5, 1, 1500], [7, 105, 5, 2, 1500], [8, 105, 6, 2, 800], [9, 106, 2, 2, 1200], [10, 106, 3, 1, 950]] },
    orders: { columns: [col("id", "INTEGER", true), col("customer_id", "INTEGER"), col("status", "TEXT"), col("ordered_on", "TEXT")], rows: [
      [101, 1, "Shipped", "2026-11-25"], [102, 2, "Processing", "2026-11-27"], [103, 3, "Shipped", "2026-11-28"],
      [104, 4, "Cancelled", "2026-12-01"], [105, 1, "Pending", "2026-12-04"], [106, 5, "Processing", "2026-12-06"]] },
    products: { columns: [col("id", "INTEGER", true), col("name", "TEXT"), col("category", "TEXT"), col("price_cents", "INTEGER")], rows: [
      [1, "Stoneware mug", "Kitchen", 1800], [2, "Linen tea towel", "Kitchen", 1200], [3, "Grid notebook", "Stationery", 950],
      [4, "Desk planter", "Home", 2400], [5, "Cotton tote", "Accessories", 1500], [6, "Brass bookmark", "Stationery", 800]] },
  };
  const keys = [["orders", "customer_id", "customers"], ["order_items", "order_id", "orders"], ["order_items", "product_id", "products"]];
  const value = (table, index, raw) => table.columns[index].declaredType === "INTEGER" ? int(raw) : text(raw);
  const quote = name => '"' + name + '"';
  const shop = window.shop = { tables, grids: new Map(), editors: new Map(), serial: 0 };
  const inventory = session => ({ sessionId: session, pageId: "shop-" + session, schemaVersion: 1, offset: 0, hasPrevious: false, hasNext: false,
    objects: Object.entries(tables).map(([name, table]) => ({ objectId: session + "-" + name, name, kind: "table", strict: true, withoutRowid: false,
      columnCount: table.columns.length })) });
  function view(grid) {
    const table = tables[grid.name], { filters, order } = grid.s.query;
    const match = (row, f) => {
      const cell = row.values[f.column], other = f.value?.value;
      const a = cell.kind === "int64" ? Number(cell.value) : cell.value, b = cell.kind === "int64" ? Number(other) : other;
      return { eq: a === b, ne: a !== b, lt: a < b, le: a <= b, gt: a > b, ge: a >= b, contains: String(a).includes(String(b)),
        is_null: false, is_not_null: true }[f.operator];
    };
    let rows = table.rows.map((raw, r) => ({ rowId: grid.name + "-" + raw[0], readOnlyReason: null, values: raw.map((v, c) => value(table, c, v)) }))
      .filter(row => filters.every(f => match(row, f)));
    for (const sort of [...order].reverse()) rows.sort((x, y) => {
      const a = x.values[sort.column].value, b = y.values[sort.column].value;
      const d = x.values[sort.column].kind === "int64" ? Number(a) - Number(b) : a.localeCompare(b);
      return sort.descending ? -d : d;
    });
    grid.s.rows = rows;
  }
  function review(grid) {
    const table = tables[grid.name], name = `main.${quote(grid.name)}`, keySql = `(${quote("id")} COLLATE BINARY) = (?)`;
    const projection = table.columns.map(c => quote(c.name)).join(", ");
    const parameter = (index, v) => ({ label: table.columns[index].name, nativeType: v.kind === "int64" ? "INTEGER" : "TEXT", value: v.value });
    return grid.s.batch.changes.map(change => {
      const typed = change.fields.map(f => [f.column, value(table, f.column, f.value)]);
      const key = change.original ? [[0, change.original[0]]] : [];
      const sql = change.action === "delete" ? `DELETE FROM ${name} WHERE ${keySql}`
        : change.action === "insert" ? `INSERT OR ABORT INTO ${name} (${typed.map(([c]) => quote(table.columns[c].name)).join(", ")}) VALUES (${typed.map(() => "?").join(", ")}) RETURNING ${projection}`
        : `UPDATE OR ABORT ${name} SET ${typed.map(([c]) => quote(table.columns[c].name) + " = ?").join(", ")} WHERE ${keySql} RETURNING ${projection}`;
      return { changeId: change.id, sql, parameters: [...typed, ...key].map(([c, v]) => parameter(c, v)) };
    });
  }
  window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}, options) => {
    if (cmd === "workbench_page") return 1;
    if (cmd === "usage_statistics_state") return { available: false, decision: "off", ask: false, installationId: null };
    if (cmd === "sqlite_catalog_objects") return inventory(args.sessionId);
    if (cmd === "sqlite_catalog_validate") return 1;
    if (cmd === "sqlite_catalog_complete") return (tables[args.table]?.columns ?? []).map(c => ({ name: c.name, nativeType: c.declaredType }));
    if (cmd === "sqlite_catalog_columns") {
      const name = args.objectId.slice(args.sessionId.length + 1), table = tables[name];
      return { sessionId: args.sessionId, pageId: args.pageId, objectId: args.objectId, columnsPageId: "columns-" + name, schemaVersion: 1, offset: 0,
        hasPrevious: false, hasNext: false, columns: table.columns.map((c, cid) => ({ cid, name: c.name, declaredType: c.declaredType, notNull: true,
          pkPosition: c.key ? 1 : 0, kind: "ordinary" })) };
    }
    if (cmd === "sqlite_table_open") {
      const name = args.objectId.slice(args.sessionId.length + 1), table = tables[name];
      const s = { sessionId: args.sessionId, requestId: args.requestId, dataId: "data-" + ++shop.serial, objectName: name, objectKind: "table",
        schemaVersion: 1, access: "read_write", version: 1, page: 1, rowStart: 0,
        columns: table.columns.map(c => ({ name: c.name, declaredType: c.declaredType, editable: !c.key, nullable: false, hasDefault: false, insertable: true })),
        columnOptions: table.columns.map(c => c.name), columnLimit: 64, keyColumns: [0], rows: [], hasNext: false, hasPrevious: false, limited: false,
        readOnlyReason: null, draft: null, receipt: null, readError: null, query: { filters: [], order: [], limit: 100 }, canDelete: true,
        batch: { version: 0, changes: [] }, batchReview: null, batchReceipt: null, batchVerification: null };
      const grid = { name, s };
      view(grid);
      shop.grids.set(s.dataId, grid);
      return copy(s);
    }
    if (cmd.startsWith("sqlite_table_")) {
      const grid = shop.grids.get(args.dataId), s = grid?.s;
      if (!grid) throw "The table is no longer open.";
      const op = cmd.slice("sqlite_table_".length);
      if (op === "close") { shop.grids.delete(args.dataId); return; }
      if (op === "status") return copy(s);
      if (op === "page") { if (args.direction?.count) s.rowCount = String(s.rows.length); }
      else if (op === "grid") {
        const command = args.command;
        if (command.kind === "query" || command.kind === "columns") { s.query = command.query; view(grid); }
        else if (command.kind === "stage") {
          for (const edit of command.changes) {
            const row = s.rows.find(r => r.rowId === edit.rowId);
            const existing = edit.kind === "insert" ? s.batch.changes.find(c => c.id === edit.changeId) : s.batch.changes.find(c => c.rowId === edit.rowId);
            const change = { id: edit.changeId ?? "change-" + ++shop.serial, rowId: edit.rowId, action: edit.kind, fields: edit.fields ?? [],
              original: row ? copy(row.values) : null, defaultValues: !!edit.defaultValues };
            if (existing) Object.assign(existing, change, { id: existing.id }); else s.batch.changes.push(change);
          }
          s.batch.version++; s.batchReview = null;
        } else if (command.kind === "review") {
          s.batchReview = { id: "review-" + ++shop.serial, tabId: s.dataId, version: s.batch.version, statements: review(grid) };
        } else if (command.kind === "discard") {
          s.batch = { version: s.batch.version + 1, changes: command.changeId ? s.batch.changes.filter(c => c.id !== command.changeId) : [] };
          s.batchReview = null;
        } else throw "The sample pictures do not apply changes.";
      } else throw "The sample pictures do not use " + cmd;
      s.version++;
      return copy(s);
    }
    if (cmd === "sqlite_editor_open") {
      const e = { sessionId: args.sessionId, requestId: args.requestId, editorId: "editor-" + ++shop.serial, access: "read_write",
        transaction: "idle", autocommit: true, available: true, batch: null };
      shop.editors.set(e.editorId, e);
      return copy(e);
    }
    if (cmd.startsWith("sqlite_editor_")) {
      const e = shop.editors.get(args.editorId);
      if (cmd === "sqlite_editor_status") return copy(e);
      if (cmd === "sqlite_editor_close") { shop.editors.delete(args.editorId); return; }
      const ranges = sql => {
        const from = sql.search(/\S/), to = sql.trimEnd().length, line = i => sql.slice(0, i).split("\n").length;
        return [{ from, to, startLine: line(from), endLine: line(to) }];
      };
      if (cmd === "sqlite_editor_preview") return ranges(args.sql);
      if (cmd === "sqlite_editor_run") {
        e.batch = { id: args.requestId, scope: args.scope, active: false, cancelRequested: false,
          statements: ranges(args.sql).map(range => ({ range, state: "completed", result: { rows: String(shop.result().length), pages: 1, limited: false },
            affectedRows: null, code: null, message: null })) };
        return copy(e);
      }
      if (cmd === "sqlite_editor_page") {
        const rows = shop.result();
        // sqlite3_column_decltype: declared columns keep their type, computed ones are reported as "SQLite value".
        return { columns: [["customer", "TEXT"], ["city", "TEXT"], ["orders", "SQLite value"], ["total_cents", "SQLite value"]]
          .map(([name, nativeType]) => ({ name, nativeType })), firstRow: "1",
          page: { rows, encodedBytes: JSON.stringify(rows).length } };
      }
      throw "The sample pictures do not use " + cmd;
    }
    if (cmd === "live_diagram_read") {
      const ref = name => ({ schema: "main", name });
      // As crates/sqlite/src/catalog/live_diagram.rs reports them: PRAGMA foreign_key_list numbers a table's keys from the last declared.
      return { engine: "sqlite", database: "Sample shop", nextAfter: null,
        notes: ["SQLite lists declared foreign keys. Enforcement is configured per connection."],
        objects: Object.entries(tables).map(([name, table]) => ({ ...ref(name), kind: "table", details: [],
          // In the seed only the INTEGER PRIMARY KEY columns lack NOT NULL, so PRAGMA table_info reports them, and only them, as nullable.
          columns: table.columns.map(c => ({ name: c.name, nativeType: c.declaredType, nullable: c.key, primaryKeyPosition: c.key ? 1 : null })) })),
        relationships: keys.map(([source, column, target]) => {
          const own = keys.filter(k => k[0] === source), id = own.length - 1 - own.findIndex(k => k[1] === column);
          return { source: ref(source), target: ref(target), name: "Foreign key " + (id + 1), pairs: [{ source: column, target: "id" }],
            onUpdate: "NO ACTION", onDelete: "NO ACTION", enforcement: "connection_dependent", nativeId: null, advanced: false };
        }) };
    }
    return upstream(cmd, args, options);
  };
  // Orders and totals per customer, computed from the same rows as the query in the pictures.
  shop.result = () => tables.customers.rows.map(([id, name, , city]) => {
    const orders = tables.orders.rows.filter(o => o[1] === id && o[2] !== "Cancelled");
    const total = tables.order_items.rows.filter(i => orders.some(o => o[0] === i[1])).reduce((sum, i) => sum + i[3] * i[4], 0);
    return [text(name), text(city), int(orders.length), int(total)];
  }).filter(row => Number(row[2].value) > 0).sort((a, b) => Number(b[3].value) - Number(a[3].value));
}

// No leading spaces: the editor indents typed lines itself.
export const shopQuery = `SELECT c.name AS customer, c.city, count(DISTINCT o.id) AS orders,
sum(i.quantity * i.unit_price_cents) AS total_cents
FROM customers AS c
JOIN orders AS o ON o.customer_id = c.id AND o.status <> 'Cancelled'
JOIN order_items AS i ON i.order_id = o.id
GROUP BY c.id
ORDER BY total_cents DESC;`;

async function main() {
  const out = resolve(process.argv[2] ?? fileURLToPath(new URL("../../../docs/images/", import.meta.url)));
  await mkdir(out, { recursive: true });
  const root = fileURLToPath(new URL("../", import.meta.url));
  const server = await preview({ root, logLevel: "silent", preview: { host: "127.0.0.1", port: 0, strictPort: true } });
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
  try {
    let saved = 0;
    const themes = ["light", "dark"];
    const scenes = Object.entries({ ...shopScenes, ...journeys })
      .filter(([name]) => !process.env.DOCS_SCENES || new RegExp(process.env.DOCS_SCENES).test(name));
    if (!scenes.length) throw new Error("No matching scenes");
    for (const scheme of themes) saved += await pictures(browser, origin, out, scheme, scenes);
    const expected = themes.length * scenes.length;
    if (saved !== expected) throw new Error(`Saved ${saved} of ${expected} pictures.`);
  } finally {
    await browser.close();
    await new Promise(done => server.httpServer.close(done));
  }
}

// The assistant side of the host, in one of three states set by the scene:
// nothing paired; Codex waiting for review; or Codex paired with the sample
// shop's schema shared for this session. Only the host's own states appear.
function assistantHost() {
  const upstream = window.__TAURI_INTERNALS__.invoke;
  const mode = window.docsAssistants ?? "none";
  const id = "7c1e52a9-4d0b-4f3e-9a61-2b8d0c5e9f13", key = "5f0c9e1d".repeat(8);
  const scope = { id: "scope-1", clientId: id, workspaceId: "sample", sessionId: "sample-session", connectionName: "Sample shop",
    connectionId: "sample-session", connectionRevision: 0, database: "main", engine: "sqlite", environment: "local",
    role: "read-only main file", capabilities: ["schema", "navigate"], warnings: [], productionEnabled: false };
  const grant = { id: "3a7d09c4-1b2e-4c5f-8e6a-9d0f1b2c3d4e", clientId: id, scope, expiresAt: null, sqlGrantId: null,
    options: { capabilities: ["schema"], objects: null, minutes: "session", caps: { maxRows: 50, maxBytes: 16384, timeoutSeconds: 10 }, automaticRelease: false },
    operations: ["list_objects", "describe_object", "search_schema", "list_relationships"] };
  const at = minute => `2026-12-16T15:${minute}:00Z · Client ${id.slice(0, 8)} · `;
  const shared = mode === "shared";
  const clients = shared ? [{ id, label: "Codex", keyFingerprint: key, clientKeyFingerprint: null, connected: true, status: "paired", grant: null }] : [];
  const pending = mode === "request" ? [{ id, label: "Codex", keyFingerprint: key, clientKeyFingerprint: null, remainingSeconds: 540,
    attemptsLeft: 3, codes: 0, phase: "waiting", codeRemainingSeconds: null, group: "label:Codex", sequence: 1, dismissed: false }] : [];
  const activity = shared ? [at("02") + "Pairing requested", at("02") + "Pairing code shown", at("03") + "Pairing confirmed",
    at("05") + "Reviewed database access issued · Grant " + grant.id.slice(0, 8) + " · Profile sample-s r0"]
    : mode === "request" ? [at("02") + "Pairing requested"] : [];
  const summary = { clientId: id, clientLabel: "Codex", paused: false, queryCount: 0, sessionAllowances: [], verificationKey: key,
    contextRequests: 1, catalog: null, access: [grant], sets: [], sql: [], pendingSql: 0, requests: [] };
  window.__TAURI_INTERNALS__.invoke = async (cmd, args = {}, options) => {
    if (cmd === "mcp_inbox") return { paired: clients.length, pending: pending.length, pairing: structuredClone(pending), pairingEnded: [],
      clients: shared ? [structuredClone(summary)] : [] };
    if (cmd === "mcp_preferences_list") return [];
    if (cmd === "mcp_assistants_state") return { endpoint: { status: "off", port: null, url: null, message: null, warning: null }, logins: [], trusts: [], ended: [], storeError: null };
    if (cmd === "mcp_clients_state") return structuredClone({ pending, clients, persistent: [], activity, message: "", configuration: "{}", changeReceipts: [] });
    return upstream(cmd, args, options);
  };
}

// The two server browsers use the same fictional orders and cache as the wide-grid tests.
const engines = { "mongodb-browse": "MongoDB", "redis-edit": "Redis 7.4.12" };
const shopScenes = {
  async "find-data"(page, button) {
    await button("Find data").click();
    await page.getByLabel("Search loaded objects").fill("order");
  },
  async "cell-edit"(page, button) {
    await page.getByRole("gridcell", { name: /^status, row 1,/ }).dblclick();
    await button("Save cell").waitFor();
    await page.keyboard.press("ControlOrMeta+a");
    await page.keyboard.insertText("Pending");
    await page.waitForFunction(() => document.activeElement.value === "Pending");
  },
  async "help"(page) {
    await page.keyboard.press("F1");
    await page.getByRole("dialog", { name: "Workbench guide" }).waitFor();
  },
  async "mongodb-browse"(page) {
    await page.locator("#window-explorer").getByRole("button", { name: "orders", exact: true }).click();
    await page.getByRole("grid", { name: "Document fields" }).getByText("421810", { exact: true }).waitFor();
  },
  async "redis-edit"(page, button) {
    await page.locator("#window-explorer").getByRole("button", { name: "Browse keys", exact: true }).click();
    await button("Group prefixes").click();
    await button("Edit value for key shop:shipping:next-pickup").click();
    await page.getByLabel("New value", { exact: true }).fill("Monday, 09:30");
  },
  async "sample-shop-orders"(page, button) {
    await button("Filter rows").click();
    const dialog = page.getByRole("dialog", { name: "Filter rows" });
    await dialog.getByRole("button", { name: "Filter column 1", exact: true }).click();
    await dialog.getByRole("combobox", { name: "Search filter column 1", exact: true }).fill("status");
    await dialog.getByRole("option", { name: /^status / }).click();
    await dialog.getByLabel("Filter value 1").fill("Shipped");
    await dialog.getByRole("button", { name: "Apply filter" }).click();
    await page.getByText("1–2", { exact: true }).waitFor();
  },
  async "sample-shop-query"(page, button) {
    await button("New SQL editor").click();
    await page.locator(".monaco-editor .view-lines").first().click();
    await page.keyboard.insertText(shopQuery);
    await button("Run all").click();
    await page.getByText("Rows 1–4 of 4").waitFor();
    await page.locator(".monaco-editor .view-lines").first().click();
  },
  // Order item 6 belongs to cancelled order 104 and no row refers to it, so
  // with foreign keys on the real app could apply this delete.
  async "sample-shop-review"(page, button) {
    await page.locator("#window-explorer").getByRole("button", { name: "order_items", exact: true }).click();
    const cell = page.getByRole("gridcell", { name: /^id, row 6,/ });
    await cell.waitFor();
    await page.getByRole("row").filter({ has: cell }).getByRole("checkbox").first().check();
    await page.getByRole("button", { name: /^Stage delete/ }).click();
    await button("Review changes").click();
    const dialog = page.getByRole("dialog", { name: "Review staged changes" });
    await dialog.getByText("SQL and parameters", { exact: true }).click();
    await dialog.getByText(/^DELETE FROM main\."order_items"/).waitFor();
  },
  async "sample-shop-diagram"(page, button) {
    await button("Database diagram").click();
    await page.getByText("4 tables · 3 foreign keys").waitFor();
  },
  async "ai-integrations"(page, button) {
    await button("AI integrations").click();
    await page.getByRole("heading", { name: "Database grants · 1" }).waitFor();
  },
  async "ai-request"(page) {
    await page.getByText("Codex is requesting access to DataStratum.").first().waitFor();
  },
};
// The assistant state each scene starts from.
const assistants = { "ai-integrations": "shared", "ai-request": "request" };

// Check the topic in the very state the reader sees, after taking the picture.
// The help dialog stays local. These scenes never launch the system browser.
const expectedTopics = {
  "postgresql-connection": "postgresql", "mariadb-connection": "mariadb", "valkey-connection": "valkey",
  appearance: "appearance", "redis-connection": "redis", "mongodb-connection": "mongodb", "mysql-connection": "mysql",
  "connection-error": "connectionError", "sql-server-table": "tdsTable", tsql: "tsql", "mysql-sql": "mysqlSql",
  "duckdb-edit": "duckTable", "file-error": "fileHelp", "assistant-access": "clients",
  home: "home", "connection-chooser": "connections", "connection-test": "sqlserver", ssh: "security",
  "first-launch": "privacy", privacy: "privacy", shortcuts: "navigation", commands: "navigation",
  "find-data": "navigation", "switch-tabs": "navigation", "saved-profiles": "connections",
  help: "sqliteTable", "cell-edit": "sqliteTable", "sample-shop-orders": "sqliteTable", "sample-shop-query": "sqliteSql",
  "sample-shop-review": "sqliteTable", "sample-shop-diagram": "diagram", "sqlite-open": "sqlite",
  postgresql: "tables", mysql: "mysql", mariadb: "mysqlTable", "sql-server": "sqlserver",
  duckdb: "duckdb", parquet: "duckTable", "parquet-sql": "duckSql", analytics: "analytics",
  "mongodb-browse": "documents", "mongodb-filter": "documents", "mongodb-fields": "documents",
  "mongodb-edit": "editDocument", "mongodb-insert": "documentChanges", "mongodb-delete": "documentChanges",
  "mongodb-aggregation": "aggregation", "redis-browse": "keys", "redis-add": "keys", "redis-delete": "keys",
  "redis-edit": "string", valkey: "keys", hash: "hash", recovery: "recovery",
  "query-builder": "builder", estimate: "estimate", parameters: "parameters", drafts: "drafts", history: "history",
  export: "exportTable", "sql-export": "exports", activity: "activity", import: "importData", transfer: "transfer",
  mapping: "transfer", differences: "comparison", "private-fixture": "privateFixture",
  snapshots: "schema", comparison: "schemaCompare", migration: "migration", "physical-diagram": "diagram",
  "postgres-diagram": "diagram", "mongodb-diagram": "diagram", "redis-diagram": "diagram", "parquet-diagram": "diagram",
  structure: "diagram", designer: "designer", administration: "admin", backup: "backup", restore: "backup",
  "ai-integrations": "clients", "ai-request": "sqliteTable", providers: "assistant", assistant: "assistant",
  "assistant-draft": "assistant", "assistant-index": "assistant", "assistant-explore": "assistant", "assistant-review": "assistant",
  workspace: "workspace", jobs: "jobs", formatter: "formatters",
};

async function pictures(browser, origin, out, scheme, scenes) {
  let saved = 0;
  for (const [name, scene] of scenes) {
    const engine = engines[name];
    const size = journeys[name] ? { viewport: { width: 1360, height: 830 }, deviceScaleFactor: 1.25 } : engine ? { viewport: { width: 1536, height: 864 }, deviceScaleFactor: 1.25 }
      : { viewport: { width: 1280, height: 800 }, deviceScaleFactor: 2 };
    const page = await browser.newPage({ ...size, colorScheme: scheme, locale: "en-US", timezoneId: "UTC" });
    page.setDefaultTimeout(5000);
    await page.addInitScript(pageHost, { emptyInbox: !assistants[name] });
    const problems = [];
    page.on("pageerror", error => problems.push(error.message));
    // Nothing may leave the machine: block and report any request outside the local preview server.
    await page.route(url => !url.href.startsWith(origin + "/"), route => { problems.push("External request " + route.request().url()); return route.abort(); });
    const button = label => page.getByRole("button", { name: label, exact: true });
    try {
      if (journeys[name]) await scene(page, button, origin);
      else {
        if (engine) await page.addInitScript(browserHost, { engine, windowed: true, collections: ["customers", "inventory", "orders", "shipments"] });
        else await page.addInitScript({ content: `window.hostBlankFixture = true; window.docsAssistants = ${JSON.stringify(assistants[name] ?? "none")}; (${multiHost})(); (${shopHost})(); (${assistantHost})();` });
        await page.goto(origin);
        if (!engine) {
          await button("Try a sample database").click();
          await button("View orders").click();
          await page.getByRole("gridcell", { name: /^status, row 1,/ }).waitFor();
        }
        await scene(page, button);
      }
      await page.mouse.move(0, size.viewport.height - 1);
      await page.evaluate(() => document.fonts.ready);
      await page.waitForTimeout(500);
      if (problems.length) throw new Error(name + ": " + problems.join("\n"));
      const file = resolve(out, `${name}-${scheme}.png`);
      await page.screenshot({ path: file });
      await page.keyboard.press("F1");
      const topic = await page.locator(".context-help select").inputValue();
      if (topic !== expectedTopics[name]) throw new Error("Expected topic " + expectedTopics[name] + ", got " + topic);
      if (problems.length) throw new Error(problems.join("\n"));
      console.log("Saved " + file);
      saved++;
    } catch (error) {
      console.error(name, problems, (await page.locator("body").innerText()).slice(-600), error.message);
    } finally {
      await page.close();
    }
  }
  return saved;
}

// This file is a command, not a module: it always runs, and fails unless it saved every picture.
await main();
