// Additional guide scenes reuse the workbench tests' synthetic IPC hosts.
// Never attach to a desktop process, profile store or live database.
import { readFileSync } from "node:fs";
import { open as openDiagram } from "../tests/live-diagram-browser.mjs";
import { bridge as erHost } from "../tests/physical-er-browser.mjs";
import { transferBridge } from "../tests/customer-transfer-browser.mjs";
import { bridge as compareHost } from "../tests/customer-comparison-browser.mjs";
import { bridge as privateHost } from "../tests/private-fixture-browser.mjs";
import { aiExploreBridge } from "../tests/ai-explore-browser.mjs";
import { editorHost as duckSqlHost } from "../tests/duckdb-sql-browser.mjs";
import { fileHost } from "../tests/sqlite-file-browser.mjs";
import { draftFixture } from "../tests/private-drafts-browser.mjs";
import { fixture as historyFixture } from "../tests/query-history-browser.mjs";
import { queryExportHost } from "../tests/query-export-browser.mjs";
import { installEstimateFixture } from "./sql-estimate-browser.mjs";
import { enter, inspector, openTab, statement, write } from "./sql-parameters-browser.mjs";
import { installSqlFixture } from "./sql-workspace-browser.mjs";
import { closeReviewHost } from "./table-data-browser.mjs";
import { enterBuilder, firstSql, finalSql, installFixture } from "./query-builder-browser.mjs";
import { exportFixture } from "./export-browser.mjs";
import { multiHost } from "../tests/multi-connection-browser.mjs";
import { browserHost } from "../tests/browser-ux-fixture.mjs";
import { usageHost } from "../tests/usage-statistics-browser.mjs";
import { sshRouteHost } from "../tests/ssh-route-browser.mjs";
import { openMysqlCatalogSession } from "../tests/mysql-catalog-browser.mjs";
import { tableHost } from "../tests/mysql-table-browser.mjs";
import { installSqlHost as mysqlEditor } from "../tests/mysql-sql-browser.mjs";
import { accessHost } from "../tests/ai-access-browser.mjs";
import { savedProfileHost, host as serverHost } from "../tests/sqlserver-browser.mjs";
import { sourceHost, writableHost } from "../tests/duckdb-source-browser.mjs";
import { analyticsHost } from "../tests/analytics-browser.mjs";
import { hashHost } from "../tests/hash-browser.mjs";
import { editingHost } from "../tests/mongo-edit-browser.mjs";
import { aggregationHost } from "../tests/mongo-aggregation-browser.mjs";
import { savedComparison } from "../tests/schema-comparison-browser.mjs";
import { migrationFixture } from "../tests/migration-plan-browser.mjs";
import { backupBridge } from "../tests/postgres-backup-browser.mjs";
import { bridge as adminHost } from "../tests/pg-admin-browser.mjs";
import { bridge as designerHost } from "../tests/table-create-browser.mjs";
import { installBridge as importHost } from "../tests/postgres-import-browser.mjs";
import { movementHost } from "../tests/data-movement-browser.mjs";
import { aiContextBridge } from "../tests/ai-context-browser.mjs";
import { providerBridge } from "../tests/ai-providers-browser.mjs";
import { mcpEventFixture } from "../tests/mcp-event-fixture.mjs";
import { extensionsBridge } from "../tests/m6-extensions-browser.mjs";

// A single init script keeps layered hosts in the same order on every navigation.
function fixture(...layers) {
  return async (page, origin) => {
    const content = layers.map(layer => {
      const [host, input] = Array.isArray(layer) ? layer : [layer];
      return "(" + host + ")(" + (JSON.stringify(input) ?? "") + ");";
    }).join("\n");
    await page.addInitScript({ content });
    await page.goto(origin);
  };
}

const blank = fixture(() => { window.hostBlankFixture = true; }, multiHost);
const mongo = fixture([browserHost, { engine: "MongoDB", windowed: true, collections: ["orders"], compareFields: true }]);
const cache = engine => fixture([browserHost, { engine, windowed: true }]);
const redis = cache("Redis 7.4.12");
const postgres = fixture([installFixture, { firstSql, finalSql }]);
const comparison = fixture(savedComparison, migrationFixture);
const workspace = fixture(installSqlFixture, mcpEventFixture, [extensionsBridge,
  readFileSync(new URL("../../../examples/workspaces/ecommerce-jobs/jobs/daily-backup.yaml", import.meta.url), "utf8")]);
const sqlServer = fixture(installSqlFixture, mcpEventFixture, savedProfileHost);
const providers = fixture(aiContextBridge, providerBridge);
const field = (page, name) => page.getByLabel(name, { exact: true });
const heading = (page, name) => page.getByRole("heading", { name, exact: true }).waitFor();
const explorer = (page, name) => page.locator("#window-explorer").getByRole("button", { name, exact: true }).click();
const scenes = {};
function scene(name, open, visit) {
  scenes[name] = async (page, button, origin) => {
    await open(page, origin);
    await visit(page, button);
  };
}

scene("home", blank, async (_, b) => b("Try a sample database").waitFor());
scene("connection-chooser", blank, async (page, b) => {
  await b("New connection").click();
  await page.locator("#postgres-engine").waitFor();
});
scene("first-launch", fixture(() => { window.hostBlankFixture = true; }, multiHost, [usageHost, { available: true, decision: "undecided", ask: true }]),
  async page => page.getByRole("dialog", { name: "Usage statistics" }).waitFor());
scene("shortcuts", blank, async (page, b) => {
  await b("Keyboard shortcuts").click();
  await heading(page, "Keyboard shortcuts");
});
scene("ssh", fixture(sshRouteHost), async (page, b) => {
  await b("New connection").click();
  await b("MySQL").click();
  await field(page, "Database host").fill("mysql.example.test");
  await field(page, "Profile name").fill("Shop reporting");
  await field(page, "Target database").fill("shop");
  await field(page, "Database user").fill("reader");
  await page.getByRole("tab", { name: "Transport & trust" }).click();
  await page.getByLabel("Use bastion").check();
  await field(page, "Bastion host").fill("bastion.example.test");
  await field(page, "SSH user").fill("tunnel");
});

scene("postgresql", postgres, async (page, b) => {
  await b("orders").click();
  await page.getByRole("grid", { name: "Table data" }).getByText("1042", { exact: true }).waitFor();
});
scene("query-builder", postgres, enterBuilder);
for (const family of ["MySQL", "MariaDB"]) {
  scene(family.toLowerCase(), (page, origin) => openMysqlCatalogSession(page, origin, family), async (page, b) => {
    await page.evaluate(tableHost);
    await b("Browse objects").click();
    if (family === "MySQL") {
      await b("Inspect table fixture_type_samples").click();
      await b("Open Table Data").waitFor();
    } else {
      await b("Open data for fixture_type_samples").click();
      await page.getByRole("grid").first().waitFor();
    }
  });
}

async function enterSqlProfile(page, b) {
  await b("New connection").click();
  await b("SQL Server").click();
  await field(page, "Database host").fill("localhost");
  await field(page, "Profile name").fill("Reporting");
  await field(page, "SQL login").fill("reader");
  await b("Enter password…").click();
}
async function sqlLogin(page, b) {
  await enterSqlProfile(page, b);
  await b("Test connection").click();
  await page.getByText(/SQL Server 16 connected over verified TLS/).waitFor();
}
scene("connection-test", sqlServer, sqlLogin);
scene("sql-server", sqlServer, async (page, b) => {
  await sqlLogin(page, b);
  await b("Save profile").click();
  await b("Connect").click();
  await heading(page, "Connected to master");
  await b("master").click();
  await b("finance").click();
  await b("Open data for sales.orders").waitFor();
});

for (const engine of ["DuckDB", "Parquet"]) {
  scene(engine.toLowerCase(), fixture(sourceHost), async (page, b) => {
    await b("New connection").click();
    await b(engine).click();
    await page.evaluate(name => { window.duck.pick = name; }, engine === "DuckDB" ? "analytics.duckdb" : "samples.parquet");
    await b("Choose file…").click();
    await b(engine === "DuckDB" ? "Open database" : "Open Parquet").click();
    if (engine === "Parquet") {
      await page.getByRole("region", { name: "DuckDB connection receipt" }).getByRole("button", { name: "Browse data" }).click();
      await page.getByRole("grid").first().waitFor();
    } else {
      await b("Preview rows").click();
      await page.getByText(/2 rows · 4 columns/).waitFor();
    }
  });
}
scene("analytics", fixture(analyticsHost), async (page, b) => {
  await b("Join DuckDB & Parquet").click();
  await b("New analytics workspace").click();
  await b("Choose DuckDB database").click();
  await field(page, "Base table").selectOption({ label: "main.materialized_customers" });
  await b("Copy dataset").click();
  await b("Choose Parquet file").click();
  await b("Copy dataset").click();
  await b("Run join").click();
  await b("Chart data").waitFor();
});

scene("mongodb-edit", mongo, async (page, b) => {
  await explorer(page, "orders");
  await b("Edit document…").click();
  const form = page.getByRole("dialog", { name: "Edit document" });
  await form.getByLabel("status String").fill("packed");
});
scene("mongodb-fields", mongo, async page => {
  await explorer(page, "orders");
  await page.getByRole("button", { name: "Grid layout…", exact: true }).click();
  const jump = page.getByLabel("Find loaded columns");
  await jump.fill("label_132");
  await page.getByRole("button", { name: "Search selected document" }).waitFor();
  await jump.press("Enter");
  await page.getByRole("region", { name: "Document details" }).getByText(/first-132/).first().waitFor();
});
scene("mongodb-aggregation", fixture([editingHost, { original: "9007199254740993", objectId: "000000000000000000000001", saved: true }]),
  async (page, b) => {
    await b("Open activity collection").waitFor();
    await page.evaluate(aggregationHost);
    await b("Open activity collection").click();
    await b("Aggregation…").click();
    await b("Edit group").waitFor();
  });
scene("redis-add", redis, async (page, b) => {
  await explorer(page, "Browse keys");
  await b("Add string key…").click();
  await field(page, "Key name").fill("shop:shipping:zone");
  await field(page, "Value").fill("West");
});
scene("redis-delete", redis, async (page, b) => {
  await explorer(page, "Browse keys");
  await page.getByRole("listbox", { name: "Returned keys" }).getByRole("option").nth(5).click();
  await b("Delete key…").click();
  await b("Delete 1 key").waitFor();
});
scene("valkey", cache("Valkey 8.1.3"), async (page, b) => {
  await explorer(page, "Browse keys");
  await b("Group prefixes").click();
  await page.getByText("shop:shipping:next-pickup", { exact: true }).first().waitFor();
});
scene("hash", fixture([hashHost, { engine: "Valkey 8.1.3", windowed: false, shared: false, launcher: true }]), async (page, b) => {
  await b("Start scan").click();
  await page.locator(".kb-row-edit").first().click();
  await page.getByRole("listbox", { name: "Returned fields" }).getByRole("option").first().waitFor();
});

scene("transfer", fixture(() => { window.hostCloseFixture = true; }, multiHost, movementHost), async page => {
  await page.getByRole("complementary", { name: "Explorer", exact: true }).getByRole("button", { name: "Transfer data…" }).click();
  const copy = page.getByRole("region", { name: "Transfer data", exact: true });
  for (const [side, label] of [["Source", "Orders dev · PostgreSQL"], ["Destination", "Orders prod · PostgreSQL"]]) {
    await field(copy, side + " connection").selectOption({ label });
    await field(copy, side + " database").selectOption("orders");
    if (side === "Source") await copy.getByRole("checkbox", { name: "public.invoices", exact: true }).check();
  }
});
scene("import", fixture(closeReviewHost, importHost), async (page, b) => {
  await b("type_cases").click();
  await b("Import…").click();
  await b("CSV").click();
  await b("Choose file…").click();
  await b("Map columns").click();
  await page.getByRole("region", { name: "Typed row preview" }).waitFor();
});
scene("export", fixture(exportFixture), async (page, b) => {
  await b("orders").click();
  await b("Export…").click();
  await page.getByRole("dialog", { name: "Export table" }).waitFor();
});
scene("activity", fixture(exportFixture), async (page, b) => {
  await b("Activity").click();
  await page.getByRole("button", { name: /preview\.csv.*File published/ }).waitFor();
});

for (const name of ["snapshots", "comparison", "migration"]) {
  scene(name, comparison, async (page, b) => {
    await b("Saved schema snapshots").click();
    await b("Compare captures…").waitFor();
    if (name === "snapshots") return;
    await b("Compare captures…").click();
    await page.getByLabel("Target capture").selectOption("stage");
    await b("Compare captures").click();
    await b("Review migration plan").waitFor();
    if (name === "migration") {
      await b("Review migration plan").click();
      await b("View full SQL").first().waitFor();
    }
  });
}
scene("designer", fixture(designerHost), async (page, b) => {
  await b("New table…").click();
  await field(page, "Table name").fill("shipments");
  await b("Continue").click();
  await page.locator("pre.dsnr-code").filter({ hasText: "CREATE TABLE" }).waitFor();
});
scene("backup", fixture(backupBridge), async (_, b) => {
  await b("orders_dev").click();
  await b("Back up database…").click();
  await b("Choose file…").click();
  await b("Create archive").waitFor();
});
scene("administration", fixture(adminHost), async (page, b) => {
  await b("dispatch_db").click();
  await b("Open administration").click();
  await page.locator(".adm-context").filter({ hasText: "PostgreSQL 16.16" }).waitFor();
});
scene("assistant", providers, async (page, b) => {
  await b("orders").click();
  await b("Configure one turn").click();
  await heading(page, "Prepare an assistant turn");
});
scene("providers", providers, async (page, b) => {
  await b("orders").click();
  await b("Configure one turn").click();
  await b("AI providers…").click();
  await b("Add provider…").click();
  await page.getByLabel("Provider type").waitFor();
});
for (const name of ["workspace", "jobs", "formatter"]) {
  scene(name, workspace, async (page, b) => {
    if (name === "formatter") {
      await b("Export formatters").click();
      await b("Choose plugin package…").click();
      await b("Install formatter").waitFor();
      return;
    }
    await page.getByRole("region", { name: "Portable workspaces" }).getByRole("button", { name: "Open workspace…" }).click();
    await heading(page, "Ecommerce");
    if (name === "jobs") {
      await b("Jobs and schedules").click();
      await heading(page, "Daily development backup");
    }
  });
}

const nav = fixture(() => { window.hostNavigationFixture = true; window.hostDuplicateProfiles = true; }, multiHost);
scene("commands", nav, async (page, b) => {
  await b("Find a command").click();
  await field(page, "Search commands").fill("new query");
});
scene("saved-profiles", nav, async (page, b) => {
  await b("Find a command").click();
  await field(page, "Search commands").fill("connect");
  await b("Connect to a saved database").click();
  await field(page, "Find a connection").fill("localhost");
});
scene("switch-tabs", nav, async (page, b) => {
  await b("Find a command").click();
  const search = field(page, "Search commands");
  await search.fill("new query");
  await search.press("Enter");
  await field(page, "SQL editor query-1.sql").waitFor();
  await b("Home").click();
  await page.getByRole("region", { name: "Connected Home" }).getByRole("button", { name: "New SQL" }).click();
  await field(page, "SQL editor query-2.sql").waitFor();
  await b("Switch tabs").click();
  await field(page, "Find an open tab").fill("query");
});
scene("sqlite-open", fixture(fileHost), async (page, b) => {
  await b("New connection").click();
  await b("SQLite").click();
  await page.evaluate(() => { window.files.pick = "shop.sqlite3"; });
  await b("Choose file…").click();
  await b("Open database").waitFor();
});
scene("parameters", fixture(installSqlFixture), async page => {
  const query = statement("SELECT :amount::numeric AS amount, $1::text AS note;", [":amount", "numeric"], ["$1", "text"]);
  await page.evaluate(query => { window.sqlBindingCases = [query]; }, query);
  await openTab(page);
  await write(page, query.text);
  await page.getByRole("button", { name: /^Parameters(?:\s*\d+)?$/ }).click();
  await enter(inspector(page), ":amount", "9007199254740993.0700");
  await enter(inspector(page), "$1", "Shipping");
});
scene("estimate", fixture(installSqlFixture, installEstimateFixture), async (page, b) => {
  await openTab(page);
  await write(page, "SELECT o.id,o.total,c.name FROM public.orders o JOIN public.customers c ON c.id=o.customer_id WHERE o.customer_id=16 ORDER BY o.placed_at DESC LIMIT 5;");
  await b("Estimate").click();
  await page.getByRole("tree", { name: "Estimated plan nodes" }).waitFor();
});
scene("sql-export", fixture(installSqlFixture, queryExportHost), async (page, b) => {
  await openTab(page);
  await write(page, "SELECT id, amount, label, payload FROM public.payments LIMIT 2;");
  await b("Run all").click();
  await b("Export loaded rows…").click();
  await page.getByText("Rows kept from the original run", { exact: true }).waitFor();
});
const ordersSql = "SELECT id FROM public.orders WHERE customer_id = :customer_id ORDER BY id;";
scene("history", fixture(installSqlFixture, [historyFixture, { source: ordersSql, second: "SELECT total FROM public.orders;", initiallyEnabled: true }]), async (page, b) => {
  await b("SQL").click();
  await b("Query history").click();
  await page.getByRole("listbox", { name: "History entries" }).waitFor();
});
scene("drafts", fixture(installSqlFixture, [draftFixture, { source: ordersSql, earlierSource: "SELECT id FROM public.orders;",
  id: "00000000-0000-4000-8000-000000000001", emptyId: "00000000-0000-4000-8000-000000000002", oldId: "00000000-0000-4000-8000-000000000003" }]), async (page, b) => {
  await b("SQL").click();
  await b("Private drafts").click();
  await page.getByRole("listbox", { name: "Saved drafts" }).waitFor();
});
scene("mongodb-insert", mongo, async (page, b) => {
  await explorer(page, "orders");
  await b("Insert document…").click();
  const form = page.getByRole("dialog", { name: "Insert document" });
  await form.getByLabel("Field name 1").fill("code");
  await form.getByLabel("BSON type 1").selectOption("Int64");
  await form.getByLabel("Value 1").fill("9007199254740993");
  await b("Add field").click();
  await form.getByLabel("Field name 2").fill("status");
  await form.getByLabel("Value 2").fill("received");
});
scene("mongodb-delete", mongo, async (page, b) => {
  await explorer(page, "orders");
  await field(page, "Select Document 2").check();
  await b("Delete selected (1)").click();
  await b("Delete 1 document").waitFor();
});
scene("recovery", redis, async (page, b) => {
  await explorer(page, "Browse keys");
  await page.evaluate(() => { window.shopBrowser.lostReply = true; });
  await b("Add string key…").click();
  await field(page, "Key name").fill("shop:shipping:zone");
  await field(page, "Value").fill("West");
  await b("Review insert").click();
  await b("Apply change").click();
  await b("Verify current state").waitFor();
});
scene("restore", fixture(backupBridge), async (page, b) => {
  await b("orders_dev").click();
  await b("Back up database…").click();
  await b("Choose file…").click();
  await b("Create archive").click();
  await heading(page, "Backup progress");
  await b("Stop backup").click();
  await b("Prepare new backup").click();
  await b("Choose file…").click();
  await b("Create archive").click();
  await heading(page, "Archive created");
  await b("Restore to another database…").click();
  await page.getByLabel("Saved target database").selectOption("recovery");
  await b("Check target").click();
  await b("Review restore…").click();
  await b("Restore to orders_recovery").waitFor();
});
scene("assistant-review", fixture(aiContextBridge), async (page, b) => {
  await b("orders").click();
  await b("Configure one turn").click();
  await field(page, "Prompt").fill("How can I total orders by customer?");
  await b("Review first request").click();
  await heading(page, "Review first request");
});

scene("physical-diagram", fixture(erHost), async (page, b) => {
  await b("Saved schema snapshots").click();
  await page.getByLabel("Saved captures").selectOption("full");
  await b("Open physical diagram").click();
  await page.getByRole("region", { name: "PostgreSQL physical ER diagram" }).waitFor();
});
for (const engine of ["postgres", "mongodb", "redis", "parquet"]) {
  scene(engine + "-diagram", (page, origin) => openDiagram(page, origin, engine), async page => {
    await page.locator(".live-diagram-card-name").first().click();
  });
}
scene("structure", (page, origin) => openDiagram(page, origin, "sqlite"), async (page, b) => {
  await page.locator(".live-diagram-card-name").filter({ hasText: "inventory" }).click();
  await page.getByText("Edit structure", { exact: true }).press("Enter");
  await b("Rename table").click();
  await field(page, "New name").fill("inventory_archive");
  await b("Stage change").click();
  await b("Review SQL").click();
  await page.getByRole("dialog", { name: "Review schema SQL" }).waitFor();
});
scene("mapping", fixture(transferBridge), async (page, b) => {
  await b("customers").click();
  await b("Transfer to MySQL…").click();
  await page.getByLabel("Saved MySQL connection").selectOption("dest");
  await page.getByLabel("Existing MySQL table").selectOption("customers");
  await b("Check mappings").click();
  await b("Inspect joined_at mapping").click();
  await page.getByLabel("Timestamp interpretation").selectOption("utc");
});
scene("differences", fixture(compareHost), async (page, b) => {
  await b("customers").click();
  await b("Compare with MySQL…").click();
  await page.evaluate(() => { window.ccFixture.mode = "complete"; });
  await page.getByLabel("Target connection").selectOption("my");
  await page.getByRole("checkbox", { name: /Interpret target DATETIME/ }).check();
  await b("Start comparison").click();
  await heading(page, "Differences by key");
});
scene("private-fixture", fixture(privateHost), async (page, b) => {
  await b("postgres").click();
  await b("Create private fixture…").click();
  await page.getByLabel("Saved in the system vault").selectOption("support");
  await b("Choose destination…").click();
  await b("Preview transformed rows").click();
  await heading(page, "Transformed preview");
});

// All provider replies are pre-scripted by aiContextBridge, with network blocked.
for (const task of ["draft", "explore", "index"]) {
  scene("assistant-" + task, task === "explore" ? fixture(aiContextBridge, aiExploreBridge) : fixture(aiContextBridge), async (page, b) => {
    await b("orders").click();
    await b("Configure one turn").click();
    await page.getByLabel("Assistant task").selectOption(task);
    if (task === "explore") {
      await page.getByRole("checkbox", { name: "customers", exact: true }).check();
      await page.getByRole("checkbox", { name: "order_notes", exact: true }).check();
      return;
    }
    const index = task === "index";
    if (index) {
      await page.getByLabel("Return column").selectOption("id");
      await page.getByLabel("Equality column").selectOption("customer_id");
      await page.getByLabel("Order by descending").selectOption("placed_at");
      await page.getByLabel("Equality value · bigint").fill("42");
    }
    await b("Review first request").click();
    await b("Send first request once").click();
    await b(index ? "Allow one estimated plan" : "Allow one metadata read").click();
    await b(index ? "Send plan once" : "Send metadata once").click();
    if (index) {
      await b("Open index proposal").click();
      await heading(page, "Create an index on orders");
    } else await heading(page, "Drafted query");
  });
}

scene("privacy", fixture(() => { window.hostBlankFixture = true; }, multiHost, [usageHost, { available: true, decision: "off", ask: false }]), async (page, b) => {
  await b("Privacy").click();
  await page.getByRole("dialog", { name: "Privacy" }).waitFor();
});
scene("mongodb-filter", mongo, async (page, b) => {
  await explorer(page, "orders");
  await b("Filter…").click();
  const form = page.getByRole("dialog", { name: "Filter documents" });
  await form.getByLabel("Top-level field").fill("status");
  await form.getByLabel("Top-level field").press("Enter");
  await form.getByLabel("Value", { exact: true }).fill("paid");
});
scene("redis-browse", redis, async (page, b) => {
  await explorer(page, "Browse keys");
  await b("Group prefixes").click();
  const list = page.locator("#key-list");
  await list.getByRole("button", { name: /shop:orders:.*36 in batch/ }).click();
  await list.getByRole("option").first().click();
  await page.locator("#key-name").getByText("shop:shipping:next-pickup", { exact: true }).waitFor();
});
scene("parquet-sql", fixture(sourceHost, duckSqlHost), async (page, b) => {
  await b("New connection").click();
  await b("Parquet").click();
  await page.evaluate(() => { window.duck.pick = "samples.parquet"; });
  await b("Choose file…").click();
  await b("Open Parquet").click();
  await b("New query").click();
  await page.getByRole("textbox", { name: "SQL editor Query 1", exact: true }).waitFor();
  await b("Run statement").click();
  await page.getByRole("grid", { name: "Read-only query result" }).waitFor();
});

scene("appearance", blank, async (page, b) => {
  await b("Theme").click();
  await page.getByRole("dialog", { name: "Appearance" }).waitFor();
});

for (const [engine, database, name, account] of [
  ["Redis", "Logical database", "0", "ACL user"],
  ["Valkey", "Logical database", "1", "ACL user"],
  ["MariaDB", "Target database", "shop", "Database user"],
  ["PostgreSQL", "Database", "shop", "Database user"],
  ["MongoDB", "Database", "orders", "Database user"],
  ["MySQL", "Target database", "shop", "Database user"],
]) {
  scene(engine.toLowerCase() + "-connection", fixture(sshRouteHost), async (page, b) => {
    await b("New connection").click();
    await b(engine).click();
    await field(page, "Database host").fill(engine.toLowerCase() + ".example.test");
    await field(page, "Profile name").fill("Shop " + engine);
    await field(page, database).fill(name);
    await field(page, account).fill("reader");
  });
}

scene("connection-error", sqlServer, async (page, b) => {
  await page.evaluate(() => {
    const host = window.__TAURI_INTERNALS__;
    const invoke = host.invoke;
    host.invoke = async (command, ...args) => command === "profile_test"
      ? { status: "auth_error", message: "SQL Server rejected authentication for this SQL login.", sqlstate: null, serverCode: 18456,
        presentedFingerprint: null, pinnedFingerprint: null }
      : invoke(command, ...args);
  });
  await enterSqlProfile(page, b);
  await b("Test connection").click();
  await page.getByText("Database authentication failed").waitFor();
});

const standaloneServer = fixture(closeReviewHost, installSqlFixture, mcpEventFixture, serverHost);
scene("sql-server-table", standaloneServer, async (page, b) => {
  await b("Open SQL Server session").click();
  await b("Browse objects").click();
  await b("More objects").click();
  await b("sales.order_view").waitFor();
  await b("sales.orders").click();
  await page.getByRole("gridcell", { name: "id · 9007199254740993", exact: true }).waitFor();
});
scene("tsql", standaloneServer, async (page, b) => {
  await b("Open SQL Server session").click();
  await page.waitForFunction(() => document.activeElement?.matches("textarea.inputarea"));
  await page.keyboard.insertText("SELECT amount FROM sales.orders ORDER BY id;\nGO\nSELECT payload FROM sales.orders ORDER BY id;");
  await b("Run all").click();
  await page.getByText("-9007199254740993.0100", { exact: true }).first().waitFor();
});

scene("mysql-sql", (page, origin) => openMysqlCatalogSession(page, origin, "MySQL"), async (page, b) => {
  await page.evaluate(mysqlEditor);
  await page.locator("#mysql-new-query").click();
  const sql = "SELECT id, unsigned_value, exact_value, binary_value, local_time, notes FROM fixture_type_samples ORDER BY id";
  await page.evaluate(text => { window.mysqlSql.sources[text] = [text]; }, sql);
  await page.getByRole("textbox", { name: "SQL editor Query 1", exact: true }).focus();
  await page.keyboard.insertText(sql);
  await b("Run all").click();
  await page.getByRole("grid", { name: "Read-only query result" }).waitFor();
});

for (const name of ["duckdb-edit", "file-error"]) {
  scene(name, fixture(closeReviewHost, sourceHost, writableHost), async (page, b) => {
    await b("New connection").click();
    await b("DuckDB").click();
    await page.evaluate(() => { window.duck.pick = "analytics.duckdb"; });
    await b("Choose file…").click();
    await page.getByRole("radio", { name: "Read and write" }).check();
    if (name === "file-error") {
      await page.evaluate(() => { window.duck.error = { kind: "permission", message: "Private file required." }; });
      await b("Open database").click();
      await page.getByRole("alert").getByText(/To try browsing/).waitFor();
      return;
    }
    await b("Open database").click();
    await page.getByRole("region", { name: "DuckDB connection receipt" }).getByRole("button", { name: "Browse data" }).click();
    await page.getByRole("gridcell", { name: "exact_integer, row 1, BIGINT · 9007199254740993", exact: true }).press("F2");
    await field(page, "Value for exact_integer").fill("9223372036854775806");
  });
}

scene("assistant-access", fixture(() => { window.hostBlankFixture = true; window.hostTransferMariaDb = true; }, multiHost, accessHost),
  async (page, b) => {
    await b("Find a command").click();
    await page.getByRole("dialog", { name: "Command palette" }).getByRole("button", { name: "AI integrations" }).click();
    await page.getByRole("region", { name: "Assistants", exact: true }).getByRole("button", { name: /Synthetic SQL assistant/ }).click();
    await b("Choose database access").click();
    const wizard = page.getByRole("region", { name: "Share database access", exact: true });
    await wizard.getByRole("combobox", { name: /^Connection/ }).selectOption({ label: "Shop-local · MariaDB" });
    await page.waitForFunction(() => typeof window.host.releaseSavedConnection === "function");
    await page.evaluate(() => window.host.releaseSavedConnection());
    await wizard.getByRole("combobox", { name: /^Database/ }).selectOption("quality");
    await page.waitForFunction(() => typeof window.accessFixture.releaseEarlierReview === "function");
    await wizard.getByRole("button", { name: "Enter database name…" }).click();
    await wizard.getByLabel("Database name", { exact: true }).fill("shop_archive");
    await wizard.getByRole("button", { name: "Use database" }).click();
    await wizard.getByRole("checkbox", { name: /^shop_archive\.inventory(?!_)/ }).waitFor();
    await page.evaluate(() => window.accessFixture.releaseEarlierReview());
  });

export const journeys = scenes;
