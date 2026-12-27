import assert from "node:assert/strict";
import { verifyExportHistory } from "../tests/export-history-browser.mjs";

// Faults at the native boundary exercise the bundled renderer. Real writes and
// OS file picker checks use the project-owned packaged PostgreSQL fixture.
export function exportFixture() {
    window.isTauri = true;
    const target = {
      connectionId: "export-profile",
      connectionRevision: 4,
      sessionId: "catalog-exports",
      connectionName: "Commerce",
      environment: "Development",
      database: "commerce",
      schema: "public",
      host: "127.0.0.1",
      port: 15432,
      engine: "PostgreSQL",
      transaction: "Idle",
    };
    const columns = ["id", "status", "total"].map((name, i) => ({
      number: i + 1,
      name,
      nativeType: ["bigint", "text", "numeric(18,2)"][i],
      comparable: true,
      nullable: i === 1,
      hasDefault: false,
      generated: false,
      identity: false,
      insertable: true,
      updatable: true,
    }));
    const table = {
      connectionId: target.connectionId,
      connectionRevision: 4,
      tabId: "data-export",
      schema: "public",
      name: "orders",
      kind: "table",
      role: "fixture_reader",
      columns,
      keyColumns: [1],
      foreignKeys: [],
      canInsert: false,
      canUpdate: false,
      canDelete: false,
      readOnlyReason: "Read-only role.",
    };
    const previous = {
      id: "recorded-one",
      connectionId: target.connectionId,
      connectionRevision: 4,
      database: "commerce",
      schema: "public",
      table: "orders",
      role: table.role,
      sourceTabId: "old-tab",
      sessionId: "independent-old-job",
      scope: "Entire table",
      format: "csv",
      phase: "interrupted",
      destination: "Exports/old.csv",
      rows: "8",
      bytes: "391",
      startedAtMs: 1000,
      elapsedMs: 2100,
      message: null,
    };
    const cancelled = (id, destination, statementCompleted, message) => ({
      ...previous, id, destination, scope: "Run and export", phase: "cancelled", statementCompleted, message, startedAtMs: 900,
    });
    const published = (id, destination, transaction) => ({
      ...previous, id, destination, scope: "Run and export first result set", phase: "published",
      statementCompleted: false, transaction, message: null, startedAtMs: 800,
    });
    const recorded = [
      published("recorded-preview", "Exports/preview.csv", "open"),
      published("recorded-plain", "Exports/plain.csv", "idle"),
      cancelled("recorded-run", "Exports/run.csv", true,
        "The database acknowledged the statement. Cancellation arrived after it completed, so its changes were not undone. No output was published."),
      cancelled("recorded-stop", "Exports/stopped.csv", false, "Cancellation confirmed. No output was published."),
      previous,
    ];
    const jobs = new Map(
      (JSON.parse(sessionStorage.getItem("fixture-export-records") || "null") ?? recorded).map(j => [j.id, j])
    );
    const save = () => sessionStorage.setItem("fixture-export-records", JSON.stringify([...jobs.values()]));
    const grants = new Map();
    let seq = 0;
    const test = (window.exportFixture = {
      calls: [],
      pausePick: false,
      picker: null,
      cancelPick: false,
      fault: null,
      hidden: null,
      lateCancel: false,
      unsupported: null,
      jobs,
    });
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        test.calls.push({ command, args: structuredClone(args) });
        if (command === "profiles_list") return [];
        if (command === "shell_ready" || command === "table_close") return;
        if (command === "workbench_context")
          return sessionStorage.getItem("fixture-export-disconnected")
            ? { state: "disconnected" }
            : { state: "connected", target };
        if (command === "profile_disconnect") {
          sessionStorage.setItem("fixture-export-disconnected", "1");
          return;
        }
        if (command === "schema_objects")
          return {
            schema: "public",
            nextAfter: null,
            context: {
              connectionId: target.connectionId,
              connectionRevision: 4,
              sessionId: target.sessionId,
              operationId: "catalog-list",
            },
            objects: [{ kind: "BASE TABLE", name: "orders" }],
          };
        if (command === "table_open") return table;
        if (command === "table_draft") return { version: 0, changes: [] };
        if (command === "table_page")
          return {
            rows: [
              {
                rowId: "fixture-row",
                values: [
                  { kind: "int64", value: "1042" },
                  { kind: "text", value: "paid" },
                  { kind: "decimal", value: "68.69" },
                ],
                hasEditIdentity: true,
              },
            ],
            hasMore: false,
            nextCursor: null,
          };
        if (command === "export_formats")
          return ["spreadsheet_csv", "csv", "json", "parquet"].map(format => ({
            format,
            reason: test.unsupported === format ? "Fixture type has no writer mapping." : null,
          }));
        if (command === "export_pick_destination") {
          if (test.cancelPick) {
            test.cancelPick = false;
            return null;
          }
          const token = "grant-" + ++seq,
            file = { token, displayPath: "Exports/" + args.suggestedName };
          grants.set(token, { format: args.format, file });
          if (test.pausePick) {
            test.pausePick = false;
            await new Promise(resolve => (test.picker = resolve));
          }
          return file;
        }
        if (command === "export_release_destination") {
          grants.delete(args.token);
          return;
        }
        if (command === "export_list")
          return structuredClone([...jobs.values()].filter(j => j.id !== test.hidden).reverse());
        if (command === "export_job") {
          if (test.fault === "lookup_lost") {
            test.fault = null;
            throw "Journal unavailable";
          }
          if (args.jobId === test.hidden) test.hidden = null;
          return structuredClone(jobs.get(args.jobId) ?? null);
        }
        if (command === "export_start") {
          if (test.fault === "before_start") {
            test.fault = null;
            throw "Start not delivered";
          }
          const grant = grants.get(args.destinationToken);
          if (
            args.sessionId !== target.sessionId ||
            args.tabId !== table.tabId ||
            !grant ||
            grant.format !== args.format
          )
            throw Error("Invalid start grant");
          const job = {
            ...previous,
            id: args.jobId,
            sourceTabId: table.tabId,
            sessionId: "job-" + args.jobId,
            format: args.format,
            phase: "streaming",
            destination: grant.file.displayPath,
            scope: args.filtered ? "status = paid" : "Entire table",
            rows: "48320",
            bytes: args.format === "parquet" ? null : "5890772",
            startedAtMs: Date.now(),
            elapsedMs: 18000,
          };
          jobs.set(job.id, job);
          grants.delete(args.destinationToken);
          save();
          if (test.fault === "ack_lost") {
            test.fault = null;
            throw "Start response lost";
          }
          if (test.fault === "double_loss") {
            test.fault = "lookup_lost";
            test.hidden = args.jobId;
            throw "Start response lost";
          }
          return structuredClone(job);
        }
        if (["export_cancel", "export_check", "export_cleanup"].includes(command)) {
          if (Object.keys(args).join() !== "jobId" || !jobs.has(args.jobId))
            throw Error("Expected original job ID");
          const j = jobs.get(args.jobId);
          if (command === "export_cancel") {
            j.phase = test.lateCancel ? "published" : "cancelling";
            test.lateCancel = false;
          }
          if (command === "export_check" && j.phase === "interrupted") j.phase = "partial_identified";
          if (command === "export_cleanup") {
            if (j.phase !== "partial_identified") throw Error("Unverified partial file");
            j.phase = "cleaned";
          }
          save();
          return structuredClone(j);
        }
        throw Error("Unexpected fixture command " + command);
      },
    };
}

export async function verifyExports(browser, origin, watch) {
  await verifyExportHistory(browser, origin, watch);
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(exportFixture);
  const button = name => page.getByRole("button", { name, exact: true });
  const setup = () => page.getByRole("dialog", { name: "Export table", exact: true });
  const dock = () => page.getByRole("region", { name: "Background jobs", exact: true });
  const pick = name => setup().getByRole("radio", { name, exact: true }).check();
  const choose = () => setup().getByRole("button", { name: "Choose destination…" }).click();
  const start = () => setup().getByRole("button", { name: "Start export" }).click();
  const calls = name => page.evaluate(name => window.exportFixture.calls.filter(c => c.command === name), name);
  try {
    await page.goto(origin);
    await button("Activity").click();
    await page.getByRole("button", { name: /run\.csv.*Cancelled after the statement completed/ }).click();
    await dock().getByText("The statement's changes were not undone.", { exact: true }).waitFor();
    await dock().getByText(/Cancellation arrived after it completed/).waitFor();
    assert.equal(await dock().getByText("Cancellation confirmed.", { exact: true }).count(), 0);
    await dock().getByRole("button", { name: "Job details" }).click();
    const record = page.getByRole("dialog", { name: "Export job details" });
    await record.getByText("Cancelled after the statement completed").first().waitFor();
    assert.equal(await record.getByText("Cancellation confirmed.", { exact: true }).count(), 0);
    await record.getByRole("button", { name: "Done" }).click();
    // A Run and export sent inside an open transaction says that its changes stand
    // only if that transaction is committed; one sent outside a transaction does not.
    const note = "Ran inside an open transaction: any change it made is kept only if that transaction is committed.";
    await page.getByRole("button", { name: /preview\.csv.*File published/ }).click();
    await dock().getByText(note, { exact: true }).waitFor();
    await dock().getByRole("button", { name: "Job details" }).click();
    await record.getByText(note, { exact: true }).waitFor();
    await record.getByRole("button", { name: "Done" }).click();
    await page.getByRole("button", { name: /plain\.csv.*File published/ }).click();
    await dock().getByText("The destination contains the completed export.", { exact: true }).waitFor();
    assert.equal(await dock().getByText(note, { exact: true }).count(), 0);
    await page.getByRole("button", { name: /stopped\.csv.*Cancelled/ }).click();
    await dock().getByText("Cancellation confirmed.", { exact: true }).waitFor();
    await page.getByRole("button", { name: /old\.csv.*Interrupted/ }).click();
    await dock().getByRole("button", { name: "Check local files" }).click();
    await dock().getByRole("button", { name: "Remove temporary file" }).click();
    await dock().getByText("Partial file removed", { exact: true }).waitFor();
    assert.deepEqual(
      (await calls("export_cleanup")).map(c => c.args),
      [{ jobId: "recorded-one" }]
    );
    await button("Explorer").click();
    await button("orders").click();
    await page.getByRole("grid", { name: "Table data" }).getByText("1042", { exact: true }).waitFor();
    await button("Filter").click();
    let d = page.getByRole("dialog", { name: "Filter rows" });
    await d.getByRole("button", { name: "Filter column 1", exact: true }).click();
    await d.getByRole("combobox", { name: "Search filter column 1", exact: true }).fill("status");
    await d.getByRole("option", { name: /^status / }).click();
    await d.getByLabel("Filter value 1").fill("paid");
    await d.getByRole("button", { name: "Apply filter" }).click();
    await button("Export…").click();
    const scopeRadio = await setup().getByRole("radio", { name: /Entire table/ }).boundingBox();
    assert.ok(scopeRadio.width >= 12 && scopeRadio.width <= 22 && scopeRadio.height <= 22);
    await choose();
    await setup().getByText("Exports/orders-filtered.csv", { exact: true }).waitFor();
    assert.equal((await calls("export_pick_destination"))[0].args.format, "spreadsheet_csv");
    await pick("JSON");
    assert.equal(await setup().getByRole("button", { name: "Start export" }).isEnabled(), false);
    await page.waitForFunction(() =>
      window.exportFixture.calls.some(
        c => c.command === "export_release_destination" && c.args.token === "grant-1"
      )
    );
    await page.evaluate(() => {
      window.exportFixture.cancelPick = true;
    });
    await choose();
    assert.equal(await setup().getByRole("button", { name: "Start export" }).isEnabled(), false);
    await choose();
    await setup().getByText("Exports/orders-filtered.json", { exact: true }).waitFor();
    await page.evaluate(() => {
      window.exportFixture.fault = "ack_lost";
    });
    await start();
    await dock().getByRole("heading", { name: "orders-filtered.json" }).waitFor();
    const dispatch = (await calls("export_start"))[0].args;
    assert.deepEqual(
      Object.keys(dispatch).sort(),
      ["sessionId", "tabId", "jobId", "destinationToken", "format", "query", "filtered"].sort()
    );
    assert.equal(dispatch.format, "json");
    assert.equal(dispatch.filtered, true);
    assert.equal(dispatch.tabId, "data-export");
    assert.deepEqual(dispatch.query.filters, [
      { column: 2, operator: "eq", value: { kind: "text", value: "paid" } },
    ]);
    assert.ok((await calls("export_job")).some(c => c.args.jobId === dispatch.jobId));
    assert.equal(await dock().getByRole("progressbar").getAttribute("aria-valuenow"), null);
    await dock().getByRole("button", { name: "Job details" }).click();
    d = page.getByRole("dialog", { name: "Export job details" });
    await d.getByText("5,890,772 bytes", { exact: true }).waitFor();
    await d.getByText("job-" + dispatch.jobId, { exact: true }).waitFor();
    await d.getByRole("button", { name: "Done" }).click();
    await button("Export…").click();
    await page.evaluate(() => {
      window.exportFixture.pausePick = true;
    });
    await setup().getByRole("button", { name: "Choose destination…" }).click();
    await page.waitForFunction(() => !!window.exportFixture.picker);
    await pick("Parquet");
    await page.evaluate(() => window.exportFixture.picker());
    await page.waitForFunction(() =>
      window.exportFixture.calls.some(
        c => c.command === "export_release_destination" && c.args.token === "grant-3"
      )
    );
    assert.equal(await setup().getByRole("button", { name: "Start export" }).isEnabled(), false);
    await setup()
      .getByRole("radio", { name: /Entire table/ })
      .check();
    await choose();
    await setup().getByText("Exports/orders.parquet", { exact: true }).waitFor();
    await page.evaluate(() => {
      window.exportFixture.fault = "before_start";
    });
    await start();
    await dock().getByRole("button", { name: "Retry same request" }).click();
    await dock().getByRole("heading", { name: "orders.parquet" }).waitFor();
    const starts = await calls("export_start");
    assert.equal(starts.length, 3);
    assert.deepEqual(starts[1].args, starts[2].args);
    assert.equal(starts[1].args.filtered, false);
    assert.deepEqual(starts[1].args.query.filters, []);
    await dock().getByText("Pending", { exact: true }).waitFor();
    await dock().getByText("Entire table", { exact: false }).waitFor();
    await button("Export…").click();
    await pick("CSV");
    await choose();
    await page.evaluate(() => {
      window.exportFixture.fault = "double_loss";
    });
    await start();
    await dock()
      .getByText(/job’s start could not be confirmed/)
      .waitFor();
    await dock().getByRole("button", { name: "Check start status" }).click();
    await dock().getByRole("heading", { name: "orders-filtered.csv" }).waitFor();
    assert.equal((await calls("export_start")).length, 4);
    assert.equal((await calls("export_start"))[3].args.format, "csv");
    await page.evaluate(() => {
      window.exportFixture.lateCancel = true;
    });
    await dock().getByRole("button", { name: "Cancel export" }).click();
    await dock().getByText("File published", { exact: true }).waitFor();
    assert.equal(await dock().getByRole("button", { name: "Cancel export" }).count(), 0);
    await button("Activity").click();
    await page.getByRole("button", { name: /orders\.parquet.*Writing temporary file/ }).click();
    await button("Explorer").click();
    await page.evaluate(() => {
      window.exportFixture.unsupported = "parquet";
    });
    await button("Export…").click();
    await setup().getByText("Parquet · Fixture type has no writer mapping.", { exact: true }).waitFor();
    assert.equal(await setup().getByRole("radio", { name: "Parquet", exact: true }).isEnabled(), false);
    await page.setViewportSize({ width: 760, height: 500 });
    await choose();
    const rect = await setup().boundingBox();
    assert.ok(rect.x >= 0 && rect.y >= 0 && rect.x + rect.width <= 760 && rect.y + rect.height <= 500);
    await setup().getByRole("button", { name: "Cancel", exact: true }).click();
    await page.setViewportSize({ width: 1280, height: 800 });
    await dock().getByRole("button", { name: "Cancel export" }).click();
    await dock().getByText("Cancelling export", { exact: true }).waitFor();
    await button("Find a command").click();
    await page.getByRole("textbox", { name: "Search commands" }).fill("Disconnect current session");
    await page.keyboard.press("Enter");
    await page.getByRole("region", { name: "Execution target" }).getByText("Disconnected").waitFor();
    await dock().getByText("Cancelling export", { exact: true }).waitFor();
    await page.reload();
    await button("Activity").click();
    await page.getByRole("button", { name: /orders\.parquet.*Cancelling export/ }).click();
    await dock().getByRole("button", { name: "Job details" }).click();
    d = page.getByRole("dialog", { name: "Export job details" });
    await d.getByText("job-" + starts[1].args.jobId, { exact: true }).waitFor();
    await d.getByRole("button", { name: "Done" }).click();
    assert.equal((await calls("export_start")).length, 0);
  } finally {
    await page.close();
  }
}
