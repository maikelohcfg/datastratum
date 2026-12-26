// Run `pnpm desktop:build` before `pnpm desktop:test`. CHROME_BIN may select an existing browser.
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { preview } from "vite";
import { verifyMigrationApply } from "../tests/migration-apply-browser.mjs";
import { verifyMigrationPlan } from "../tests/migration-plan-browser.mjs";
import { verifySchemaComparison } from "../tests/schema-comparison-browser.mjs";
import { verifyTableDesigner } from "../tests/table-designer-browser.mjs";
import { verifyTableCreate } from "../tests/table-create-browser.mjs";
import { verifyMcpComparison } from "../tests/mcp-comparison-browser.mjs";
import {verifyPgCompletion} from "../tests/pg-completion-browser.mjs";
import {verifyMcpCatalog} from "../tests/mcp-catalog-browser.mjs";
import {verifyAppearance, verifyEditorTokenContrast} from "../tests/appearance-browser.mjs";
import {verifyDeferredEditors} from "../tests/deferred-editor-browser.mjs";
import {verifySavedSqlserver,verifySqlserver} from "../tests/sqlserver-browser.mjs";
import {verifyWorkbenchShortcuts} from "../tests/workbench-shortcuts-browser.mjs";
import {verifyLargeResult} from "../tests/large-result-browser.mjs";
import {verifyQueryExport} from "../tests/query-export-browser.mjs";
import {verifyM6Extensions} from "../tests/m6-extensions-browser.mjs";
import { verifyPortableWorkspace } from "../tests/portable-workspace-browser.mjs";
import { verifyMcpChange } from "../tests/mcp-change-browser.mjs";
import { verifyMcpQuery } from "../tests/mcp-query-browser.mjs";
import { verifyMcpRows } from "../tests/mcp-rows-browser.mjs";
import { verifyAiAccess, verifyAiNativeChoices, verifyAssistantInbox, verifyAssistantEngines } from "../tests/ai-access-browser.mjs";
import { verifyAiDatabaseSets } from "../tests/ai-database-sets-browser.mjs";
import { verifyMcpClients } from "../tests/mcp-clients-browser.mjs";
import { verifyAssistantDashboard, verifyAssistantRequestClose, verifyAssistantRequestNotices, verifyAssistantRequestReview, verifyAssistantRequestWindows } from "../tests/ai-pairing-browser.mjs";
import { verifyAssistantSignIn, verifyTrustedAssistants } from "../tests/ai-trust-browser.mjs";
import { verifyMcpSql } from "../tests/mcp-sql-browser.mjs";
import { verifyIndexProposal } from "../tests/index-proposal-browser.mjs";
import { verifyAiContext } from "../tests/ai-context-browser.mjs";
import { verifyAiDraft } from "../tests/ai-draft-browser.mjs";
import { verifyAiStream } from "../tests/ai-stream-browser.mjs";
import { verifyAiExplore } from "../tests/ai-explore-browser.mjs";
import { verifyAiProviders } from "../tests/ai-providers-browser.mjs";
import { verifyPrivateFixture } from "../tests/private-fixture-browser.mjs";
import { verifyPostgresAdmin } from "../tests/pg-admin-browser.mjs";
import { verifyPhysicalEr } from "../tests/physical-er-browser.mjs";
import { verifyLiveDiagram, verifyLiveDiagramSchema } from "../tests/live-diagram-browser.mjs";
import { verifySchemaSnapshots } from "../tests/schema-snapshot-browser.mjs";
import { verifyPostgresBackup } from "../tests/postgres-backup-browser.mjs";
import {verifyCustomerComparison} from "../tests/customer-comparison-browser.mjs";
import {verifyCustomerTransfer} from "../tests/customer-transfer-browser.mjs";
import {verifyDataMovement} from "../tests/data-movement-browser.mjs";
import {verifyPostgresImport} from "../tests/postgres-import-browser.mjs";
import { verifyTableData } from "./table-data-browser.mjs";
import { verifyTablePager } from "../tests/table-pager-browser.mjs";
import { verifyExports } from "./export-browser.mjs";
import { verifyQueryBuilder } from "./query-builder-browser.mjs";
import { verifyMysqlEditorCaret, verifySqlEditorDev, verifySqlWorkspace } from "./sql-workspace-browser.mjs";
import { verifySqlParameters } from "./sql-parameters-browser.mjs";
import { verifySqlEstimate } from "./sql-estimate-browser.mjs";
import { verifyQueryHistory } from "../tests/query-history-browser.mjs";
import { verifyPrivateDrafts } from "../tests/private-drafts-browser.mjs";
import { verifyMongoCollections, verifyMongoPaging } from "../tests/mongo-collections-browser.mjs";
import { verifyMongoEditing } from "../tests/mongo-edit-browser.mjs";
import { verifyMongoAggregation } from "../tests/mongo-aggregation-browser.mjs";
import { verifyBrowserUx } from "../tests/browser-ux-browser.mjs";
import { verifyKeyBrowser } from "../tests/key-browser.mjs";
import { verifyKeyProfiles } from "../tests/key-profile-browser.mjs";
import { verifySqliteSql } from "../tests/sqlite-sql-browser.mjs";
import {verifySqliteTable} from "../tests/sqlite-table-browser.mjs";
import { verifySqliteCatalog } from "../tests/sqlite-catalog-browser.mjs";
import {verifyAnalytics} from "../tests/analytics-browser.mjs";
import {verifyDuckdbSql} from "../tests/duckdb-sql-browser.mjs";
import { verifyDuckdbSources, verifyDuckdbWritableData } from "../tests/duckdb-source-browser.mjs";
import { verifySqliteFiles } from "../tests/sqlite-file-browser.mjs";
import { verifyMysqlProfiles } from "../tests/mysql-profile-browser.mjs";
import { verifyMysqlCatalog } from "../tests/mysql-catalog-browser.mjs";
import { verifyMysqlTable } from "../tests/mysql-table-browser.mjs";
import { verifyMysqlSql } from "../tests/mysql-sql-browser.mjs";
import { verifyKeyEditing } from "../tests/key-edit-browser.mjs";
import { verifyHashBrowser } from "../tests/hash-browser.mjs";
import { verifyProfiles } from "./connection-profile-browser.mjs";
import { verifySshRoutes } from "../tests/ssh-route-browser.mjs";
import { verifyMultiConnection } from "../tests/multi-connection-browser.mjs";
import { verifyMultiConnectionReview } from "../tests/multi-connection-review-browser.mjs";
import { verifyWorkbenchNavigation } from "../tests/workbench-navigation-browser.mjs";
import { verifyPageStart } from "../tests/page-start-browser.mjs";
import { verifyFindRecords } from "../tests/find-records-browser.mjs";
import { verifyEverydayJourneys } from "../tests/everyday-journeys-browser.mjs";
import { verifyUsageStatistics } from "../tests/usage-statistics-browser.mjs";

// Each group opens its own synthetic workbench while sharing one preview server and browser.
const suites = [
  verifyShell, verifyProfiles, verifyMongoCollections, verifyMongoPaging, verifyMongoEditing,
  verifyMongoAggregation, verifyKeyBrowser, verifyBrowserUx, verifyKeyProfiles, verifyMysqlProfiles,
  verifySqliteFiles, verifyDuckdbSources, verifyDuckdbWritableData, verifyDuckdbSql, verifyAnalytics,
  verifySqliteCatalog, verifySqliteSql, verifySqliteTable, verifyMysqlCatalog, verifyMysqlSql,
  verifyMysqlTable, verifyKeyEditing, verifyHashBrowser, verifySqlWorkspace, verifySqlEditorDev, verifyMysqlEditorCaret,
  verifySqlParameters, verifySqlEstimate, verifyQueryHistory, verifyPrivateDrafts,
  verifyTableData, verifyTablePager, verifyPostgresImport, verifyCustomerTransfer, verifyDataMovement, verifyCustomerComparison,
  verifyPostgresBackup, verifySchemaSnapshots, verifyPhysicalEr, verifyLiveDiagram, verifyLiveDiagramSchema, verifyPostgresAdmin,
  verifyPrivateFixture, verifyAiContext, verifyAiDraft, verifyAiStream, verifyAiExplore, verifyAiProviders, verifyIndexProposal, verifyAiAccess, verifyAiDatabaseSets, verifyAiNativeChoices, verifyAssistantInbox, verifyAssistantEngines, verifyAssistantRequestNotices, verifyAssistantRequestWindows, verifyAssistantRequestClose, verifyAssistantRequestReview, verifyAssistantDashboard, verifyAssistantSignIn, verifyTrustedAssistants, verifyMcpClients,
  verifyMcpComparison, verifyMcpRows, verifyMcpQuery, verifyMcpChange, verifyMcpSql,
  verifyPortableWorkspace, verifyM6Extensions, verifyPgCompletion, verifyMcpCatalog,
  verifyAppearance, verifyEditorTokenContrast, verifyDeferredEditors, verifySqlserver, verifySavedSqlserver, verifyWorkbenchShortcuts,
  verifyLargeResult, verifyQueryExport, verifyTableDesigner, verifyTableCreate, verifySchemaComparison, verifyMigrationPlan,
  verifyMigrationApply, verifyExports, verifyQueryBuilder, verifySshRoutes,
  verifyMultiConnection, verifyMultiConnectionReview, verifyWorkbenchNavigation, verifyPageStart,
  verifyUsageStatistics, verifyEverydayJourneys, verifyFindRecords,
];
const byName = new Map(suites.map(suite => [
  suite.name.slice("verify".length).replace(/([a-z0-9])([A-Z])/g, "$1-$2").toLowerCase(), suite,
]));
const requested = [...new Set(process.argv.slice(2))];
if (requested.includes("--list")) {
  console.log([...byName.keys()].join("\n"));
  process.exit(0);
}
for (const name of requested) {
  if (!byName.has(name)) throw new Error("Unknown browser suite " + name + ". Use --list to see the available suites.");
}
const selected = requested.length ? requested.map(name => byName.get(name)) : suites;

const root = fileURLToPath(new URL("../", import.meta.url));
const server = await preview({ root, logLevel: "silent", preview: { host: "127.0.0.1", port: 0, strictPort: true } });
const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
const modifier = process.platform === "darwin" ? "Meta" : "Control";
let browser;
const errors = [];

// The native host gives each page a number with `workbench_page`; `native.ts` sends it with
// every command. Every page the suites open gets a stand-in for that host: it answers
// `workbench_page` before the suite's own mock sees it, and reports any other command that
// reaches the mock without the number. `window.__pageHost.fault` makes the answer a
// refusal ("refuse"), never come ("silent"), or come after the page's 10 s wait ("late").
// It also answers the usage statistics question every page asks at start with a build that
// shares nothing, so the suites' strict mocks need not know it; a suite that tests usage
// statistics sets `window.__pageHost.usage` to its own handler for every `usage_statistics_*`
// command.
function pageHost() {
  if ("__pageHost" in window) return;
  const host = window.__pageHost = { number: 1, fault: null, usage: null };
  let inner;
  const outer = new Proxy({}, {
    get(_, key) {
      if (key !== "invoke") return Reflect.get(inner, key);
      // Wrap the invoke current now, so a mock that keeps an earlier one as its fallback
      // reaches that one and not this wrapper again.
      const current = inner.invoke;
      return (command, args, options) => {
        if (command === "workbench_page") {
          if (host.fault === "refuse") return Promise.reject("This window's page could not be confirmed. Reload the window to continue.");
          if (host.fault === "silent") return new Promise(() => {});
          if (host.fault === "late") return new Promise(resolve => window.setTimeout(() => resolve(host.number), 10_500));
          return Promise.resolve(host.number);
        }
        const headers = options?.headers;
        const sent = headers instanceof Headers ? headers.get("datastratum-page") : headers?.["datastratum-page"];
        const usage = command.startsWith("usage_statistics_");
        if (usage && options !== undefined && sent !== String(host.number)) console.error(`datastratum-page-header: ${command} carried ${sent}`);
        if (usage && typeof host.usage === "function") return Promise.resolve().then(() => host.usage(command, args));
        if (command === "usage_statistics_state") return Promise.resolve({ available: false, decision: "off", ask: false, installationId: null });
        // Plugin commands (events, windows) go to Tauri's plugins, not through `authorize`.
        // A call without options is a suite's mock handing a command on to the mock it
        // replaced; the page's own call, with its options, was checked on the way in.
        if (options !== undefined && !command.startsWith("plugin:") && sent !== String(host.number)) console.error(`datastratum-page-header: ${command} carried ${sent}`);
        return current.call(inner, command, args, options);
      };
    },
    set: (_, key, value) => Reflect.set(inner, key, value),
    has: (_, key) => key in inner,
  });
  Object.defineProperty(window, "__TAURI_INTERNALS__", {
    configurable: true, get: () => inner === undefined ? undefined : outer, set: value => { inner = value; },
  });
}
function pageHeaderErrors(target) {
  target.on("console", message => {
    if (message.type() === "error" && message.text().startsWith("datastratum-page-header:")) errors.push(message.text());
  });
}
function withPageHost(launched) {
  return new Proxy(launched, {
    get(target, key) {
      if (key === "newPage") return async (...options) => {
        const page = await target.newPage(...options);
        await page.addInitScript(pageHost);
        pageHeaderErrors(page);
        return page;
      };
      if (key === "newContext") return async (...options) => {
        const context = await target.newContext(...options);
        await context.addInitScript(pageHost);
        pageHeaderErrors(context);
        return context;
      };
      const value = Reflect.get(target, key);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}

function watch(page, allowedOrigin = origin) {
  page.setDefaultTimeout(5000);
  page.on("pageerror", error => errors.push(error.message));
  page.on("request", request => {
    if (!request.url().startsWith(allowedOrigin + "/")) errors.push("Unexpected external request");
  });
}

async function verifyShell() {
  await import("../tests/private-draft-saves.mjs");
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.goto(origin);
  await page.getByRole("region", { name: "Execution target" }).getByText("Disconnected").waitFor();
  await page.getByText("No active session").waitFor();
  assert.equal(await page.getByRole("button", { name: /^Run/ }).count(), 0);
  assert.equal(await page.getByRole("radio").count(), 0);
  const find = page.getByRole("button", { name: "Find a command" });
  await find.focus();
  await page.keyboard.press(modifier + "+k");
  await page.getByRole("dialog", { name: "Command palette" }).getByRole("textbox").fill("no such command");
  await page.getByRole("listitem").getByRole("status").filter({ hasText: "No matching commands." }).waitFor();
  await page.keyboard.press("Escape");
  assert.ok(await find.evaluate(element => element === document.activeElement));
  await find.click();
  await page.getByRole("textbox", { name: "Search commands" }).fill("show sql");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await page.getByRole("heading", { name: "SQL", exact: true }).waitFor();
  await page.getByRole("button", { name: "Activity", exact: true }).click();
  await page.getByText("No session activity to display.").waitFor();
  await page.getByRole("button", { name: "Explorer", exact: true }).click();
  const side = page.getByRole("separator", { name: "Side panel width" });
  const result = page.getByRole("separator", { name: "Results panel height" });
  const startWidth = Number(await side.getAttribute("aria-valuenow"));
  assert.equal(await result.count(), 0);
  await page.getByRole("region", { name: "Home", exact: true }).waitFor();
  await side.focus();
  await page.keyboard.press("ArrowRight");
  assert.equal(Number(await side.getAttribute("aria-valuenow")), startWidth + 16);
  const box = await side.boundingBox();
  await page.mouse.move(box.x + box.width / 2, box.y + 50);
  await page.mouse.down();
  await page.mouse.move(box.x + box.width / 2 + 30, box.y + 50, { steps: 4 });
  await page.mouse.up();
  assert.equal(Number(await side.getAttribute("aria-valuenow")), startWidth + 46);
  await page.keyboard.press(modifier + "+j");
  assert.equal(await result.count(), 0);
  await page.keyboard.press("Control+b");
  await side.waitFor({ state: "hidden" });
  await page.reload();
  await page.getByText("No active session").waitFor();
  assert.equal(await side.count(), 0);
  assert.equal(await result.count(), 0);
  await page.getByRole("button", { name: "Explorer", exact: true }).click();
  assert.equal(Number(await side.getAttribute("aria-valuenow")), startWidth + 46);
  assert.equal(await result.count(), 0);
  await page.setViewportSize({ width: 760, height: 500 });
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  await page.close();

  // The injected bridge exercises response/error/race states at the real React entry point.
  // Packaged native fixture tests cover actual Tauri IPC and PostgreSQL separately.
  const target = {
    connectionId: "connection-A", connectionRevision: 7, sessionId: "session-A", connectionName: "Review connection",
    environment: "QA", database: "catalog-example", schema: "test_schema", host: "127.0.0.1", port: 15432,
    engine: "PostgreSQL", transaction: "Idle",
  };
  async function nativePage(faults) {
    const local = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    watch(local);
    await local.clock.install();
    await local.addInitScript(({ target, faults }) => {
      window.isTauri = true;
      window.calls = [];
      let contextReads = 0;
      let catalogReads = 0;
      window.__TAURI_INTERNALS__ = {
        async invoke(command, args) {
          window.calls.push({ command, args });
          if (command === "shell_ready") return;
          if (command === "profiles_list") return [];
          if (command === "export_list") return [];
          if (command === "workbench_context") {
            if (window.closedByAction) return { state: "disconnected" };
            if (faults && contextReads++ === 0) throw "test-private-detail (SQLSTATE 08006)";
            if (window.transportClosed && !args.retry) throw new Error("test transport closed");
            if (window.transportClosed) {
              window.transportClosed = false;
              window.session = "new-session";
            }
            return { state: "connected", target: { ...target, sessionId: window.session || target.sessionId } };
          }
          if (command === "profile_disconnect") {
            if (args.profileId !== target.connectionId || args.sessionId !== (window.session || target.sessionId)) throw "Wrong session";
            window.closedByAction = true;
            return;
          }
          if (command === "table_close_request") return null;
          if (command !== "schema_objects") throw new Error("unexpected command");
          catalogReads++;
          if ((faults && catalogReads === 2) || window.transportClosed) throw "test-private-detail (SQLSTATE 42501)";
          const metadata = {
            context: {
              connectionId: target.connectionId, connectionRevision: target.connectionRevision,
              sessionId: faults && catalogReads === 1 ? "wrong-session" : (window.session || target.sessionId),
              operationId: "operation-" + catalogReads,
            },
            schema: target.schema,
            objects: args.after ? [{ name: "z-last", kind: "VIEW" }]
              : [{ name: "a-first", kind: "BASE TABLE" }, { name: "b-view", kind: "VIEW" }],
            nextAfter: args.after ? null : "b-view",
          };
          if (window.holdNext && args.after) await new Promise(resolvePage => { window.releasePage = resolvePage; });
          return metadata;
        },
      };
    }, { target, faults });
    await local.goto(origin);
    return local;
  }
  const connected = await nativePage(false);
  const first = connected.getByRole("button", { name: "a-first", exact: true });
  await first.waitFor();
  await connected.waitForFunction(() => window.calls.filter(call => call.command === "shell_ready").length === 2);
  const calls = await connected.evaluate(() => window.calls);
  assert.deepEqual(calls.filter(call => call.command === "shell_ready").map(call => call.args), [{}, { sessionId: target.sessionId, firstObject: "a-first" }]);
  assert.deepEqual(calls.find(call => call.command === "workbench_context").args, { retry: false });
  assert.deepEqual(calls.find(call => call.command === "schema_objects").args, {
    sessionId: target.sessionId, schema: target.schema, after: null, limit: 100,
  });
  await first.click();
  await connected.getByRole("heading", { name: "test_schema.a-first" }).waitFor();
  await connected.getByText("BASE TABLE", { exact: true }).waitFor();
  await connected.getByRole("button", { name: "b-view", exact: true }).click();
  await connected.getByRole("heading", { name: "test_schema.b-view" }).waitFor();
  await connected.getByRole("tab", { name: "test_schema.b-view" }).focus();
  await connected.keyboard.press("ArrowLeft");
  await connected.getByRole("heading", { name: "test_schema.a-first" }).waitFor();
  await connected.getByRole("button", { name: "Close object tab" }).click();
  await connected.getByRole("heading", { name: "test_schema.b-view" }).waitFor();
  const filter = connected.getByRole("searchbox", { name: "Filter objects on this page" });
  await filter.fill("missing text");
  await connected.getByText("No matches on this page.").waitFor();
  await filter.fill("");
  await connected.getByRole("button", { name: "Collapse all branches" }).click();
  await first.waitFor({ state: "hidden" });
  await connected.getByRole("button", { name: "Expand all branches" }).click();
  await first.waitFor();
  await connected.getByRole("button", { name: "Next", exact: true }).click();
  await connected.getByRole("button", { name: "z-last", exact: true }).waitFor();
  await first.waitFor({ state: "hidden" });
  await connected.getByRole("button", { name: "Previous", exact: true }).click();
  await first.waitFor();
  await connected.getByRole("button", { name: "Activity", exact: true }).click();
  await connected.getByText("Read schema test_schema").waitFor();
  await connected.keyboard.press("Control+b");
  await connected.getByRole("contentinfo").getByText("session-A").waitFor();
  await connected.getByRole("contentinfo").getByText("Transaction", { exact: true }).waitFor();
  await connected.getByRole("contentinfo").getByText("Idle", { exact: true }).waitFor();
  await connected.getByRole("region", { name: "Execution target" }).getByText("catalog-example").waitFor();
  const requests = await connected.evaluate(() => window.calls.filter(call => call.command === "schema_objects").map(call => call.args));
  assert.deepEqual(requests.map(request => request.after), [null, "b-view", null]);
  assert.ok(requests.every(request => request.limit <= 500 && request.sessionId === target.sessionId));
  const localState = await connected.evaluate(() => JSON.stringify(localStorage));
  assert.ok(![target.host, target.sessionId, target.schema, "b-view"].some(value => localState.includes(value)));
  await connected.getByRole("button", { name: "Explorer", exact: true }).click();
  await connected.evaluate(() => { window.holdNext = true; });
  await connected.getByRole("button", { name: "Next", exact: true }).click();
  await connected.waitForFunction(() => typeof window.releasePage === "function");
  await connected.evaluate(() => { window.session = "replaced-session"; });
  await connected.clock.fastForward(30_000);
  await connected.getByRole("contentinfo").getByText("replaced-session").waitFor();
  await first.waitFor();
  await connected.evaluate(() => { window.holdNext = false; window.releasePage(); });
  assert.equal(await connected.getByRole("button", { name: "z-last", exact: true }).count(), 0);
  await connected.evaluate(() => { window.transportClosed = true; });
  await connected.getByRole("button", { name: "Next", exact: true }).click();
  await connected.getByText("Couldn’t read the current session.").waitFor();
  assert.equal(await connected.getByText("replaced-session", { exact: true }).count(), 0);
  await connected.getByRole("button", { name: "Try again" }).click();
  await connected.getByRole("contentinfo").getByText("new-session").waitFor();
  await first.waitFor();
  const readsBeforeFocus = await connected.evaluate(() => window.calls.filter(call => call.command === "workbench_context").length);
  await connected.evaluate(() => window.dispatchEvent(new Event("focus")));
  await connected.waitForFunction(n => window.calls.filter(call => call.command === "workbench_context").length > n, readsBeforeFocus);
  await connected.getByRole("button", { name: "Find a command" }).click();
  await connected.getByRole("textbox", { name: "Search commands" }).fill("disconnect current");
  await connected.keyboard.press("Enter");
  await connected.getByText("No active session", { exact: true }).waitFor();
  const disconnected = await connected.evaluate(() => window.calls.find(call => call.command === "profile_disconnect").args);
  assert.deepEqual(disconnected, { profileId: target.connectionId, sessionId: "new-session" });
  await connected.close();

  const failure = await nativePage(true);
  await failure.getByText("Couldn’t read the current session.").waitFor();
  await failure.getByText("SQLSTATE 08006", { exact: true }).waitFor();
  assert.equal(await failure.getByText("test-private-detail").count(), 0);
  await failure.getByRole("heading", { name: "Session unavailable" }).waitFor();
  await failure.getByRole("button", { name: "Try again" }).waitFor();
  await failure.getByRole("button", { name: "Check session again" }).click();
  await failure.getByText("Couldn’t load schema objects.").waitFor();
  assert.equal(await failure.getByRole("button", { name: "a-first" }).count(), 0);
  await failure.getByRole("button", { name: "Try again" }).click();
  await failure.waitForFunction(() => window.calls.filter(call => call.command === "schema_objects").length === 2);
  await failure.getByText("SQLSTATE 42501", { exact: true }).waitFor();
  await failure.getByRole("button", { name: "Try again" }).click();
  await failure.getByRole("button", { name: "a-first" }).waitFor();
  const retries = await failure.evaluate(() => window.calls.filter(call => call.command === "workbench_context").map(call => call.args.retry));
  assert.deepEqual(retries.slice(0, 2), [false, true]);
  assert.ok(retries.slice(2).every(retried => !retried));
}

try {
  browser = withPageHost(await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN }));
  for (const suite of selected) {
    await suite(browser, origin, watch);
    assert.deepEqual(errors, [], "Unexpected browser errors in " + suite.name);
  }
  console.log(`Workbench browser checks passed on ${process.platform}/${process.arch}, Chromium ${browser.version()}.`);
} finally {
  await browser?.close();
  await server.close();
}
