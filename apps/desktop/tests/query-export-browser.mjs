import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";

export function queryExportHost() {
    const timer = setInterval(() => {
      const bridge = window.__TAURI_INTERNALS__;
      if (!bridge?.invoke) return;
      clearInterval(timer);
      const normal = bridge.invoke;
      const jobs = new Map();
      window.queryExportJobs = jobs;
      window.queryExportCalls = [];
      window.queryExportLimited = false;
      bridge.invoke = async (command, args, options) => {
        if (command === "export_job") {
          return jobs.get(args.jobId) ?? null;
        }
        if (!command.startsWith("query_export_")) return normal(command, args, options);
        window.queryExportCalls.push({ command, args });
        const { request, scope, format, jobId, destinationToken } = args;
        if (command === "query_export_options") return {
          formats: ["csv", "spreadsheet_csv", "json", "parquet"].map(format => ({ format, reason: format === "parquet" ? "No declared query schema." : null })),
          database: "fixture", role: "", rows: window.queryExportLimited ? null : "2", pageRows: "1",
          entireUnavailable: request.kind === "retained" && window.queryExportLimited ? "The complete result is outside editor retention." : null,
          pageUnavailable: null, reviewSql: request.kind === "run" ? request.source.sql : null,
        };
        if (command === "query_export_pick_destination") return { token: "native-choice", displayPath: "/fixture/export.csv" };
        if (command === "query_export_release_destination") return;
        if (command !== "query_export_start" || destinationToken !== "native-choice") throw "Native destination required.";
        if (request.kind === "run") {
          const source = request.source;
          await normal("editor_start", { source: source.sql, scope: "statement", start: source.start, end: source.end, bindings: source.bindings,
            previousRunId: source.previousRunId, requestId: jobId, editorId: source.editorId, sessionId: source.sessionId });
        }
        const job = { id: jobId, sourceTabId: request.source.editorId, format, phase: "queued", rows: "0", message: null };
        jobs.set(jobId, window.queryExportIdle
          ? { ...job, phase: "streaming", rows: "1", message: window.queryExportIdle }
          : { ...job, phase: "published", rows: scope === "page" ? "1" : "2" });
        if (window.loseExportReply) throw "Fixture transport lost after admission.";
        return job;
      };
    }, 0);
}

export async function verifyQueryExport(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(installSqlFixture);
  await page.addInitScript(queryExportHost);
  await page.goto(origin);
  const button = name => page.getByRole("button", { name, exact: true });
  const calls = () => page.evaluate(() => window.queryExportCalls);
  const runs = () => page.evaluate(() => window.sqlCalls.filter(({ command }) => command === "editor_start"));
  await button("New SQL editor").click();
  await page.getByRole("textbox", { name: "SQL editor query-1.sql" }).focus();
  await page.keyboard.insertText("select 41+1;");
  await button("Run all").click();
  await button("Export loaded rows…").click();
  const saved = page.getByRole("dialog", { name: "Export loaded rows" });
  await saved.getByText("Rows kept from the original run", { exact: true }).waitFor();
  await saved.getByRole("radio", { name: "Entire result · 2 rows" }).waitFor();
  assert.equal(await saved.getByRole("radio", { name: "Entire result · 2 rows" }).isChecked(), true);
  assert.equal(await saved.getByRole("button", { name: "Start export" }).isDisabled(), true);
  await saved.getByRole("button", { name: "Choose destination…" }).click();
  await saved.getByRole("button", { name: "Start export" }).click();
  await page.getByText("Exported 2 rows.", { exact: true }).waitFor();
  assert.equal((await runs()).length, 1);

  await button("Next result page").click();
  await page.getByText("Page 2 of 2", { exact: true }).waitFor();
  await page.evaluate(() => { window.queryExportLimited = true; });
  await button("Export loaded rows…").click();
  await saved.getByText("The complete result is outside editor retention.").waitFor();
  assert.equal(await saved.getByRole("radio", { name: "Entire result" }).isDisabled(), true);
  assert.equal(await saved.getByRole("button", { name: "Choose destination…" }).isDisabled(), true);
  await saved.getByRole("radio", { name: "Current page · 1 row" }).check();
  await saved.getByRole("combobox", { name: "File format" }).selectOption("csv");
  await saved.getByRole("button", { name: "Choose destination…" }).click();
  await saved.getByRole("button", { name: "Start export" }).click();
  await page.getByText("Exported 1 row.", { exact: true }).waitFor();
  const retained = (await calls()).filter(({command}) => command === "query_export_start").map(({args}) => args);
  assert.equal(retained[0].scope, "entire");
  assert.equal(retained[1].scope, "page");
  assert.deepEqual(retained[1].request.source.page, { index: 1, size: 50 });
  assert.equal(retained[1].request.source.runId, retained[0].request.source.runId);
  assert.equal((await runs()).length, 1);

  // No rows written for a while: the progress says so next to Cancel, and the
  // export goes on until it ends or the operator cancels it.
  const idle = "No rows written for 45 s. The statement may still be working: rows can wait in the database, or in a partly filled page, before they are written. Cancel stops it.";
  await page.evaluate(notice => { window.queryExportIdle = notice; }, idle);
  await button("Export loaded rows…").click();
  await saved.getByRole("radio", { name: "Current page · 1 row" }).check();
  await saved.getByRole("button", { name: "Choose destination…" }).click();
  await saved.getByRole("button", { name: "Start export" }).click();
  await page.getByText(`Export · 1 row written. ${idle}`, { exact: true }).waitFor();
  await button("Cancel export").waitFor();
  await page.evaluate(() => {
    window.queryExportIdle = null;
    const id = window.queryExportCalls.filter(({command}) => command === "query_export_start").at(-1).args.jobId;
    const job = window.queryExportJobs.get(id);
    window.queryExportJobs.set(id, { ...job, phase: "published", message: null });
  });
  await page.getByText("Exported 1 row.", { exact: true }).waitFor();

  const boundSql = "select :value::integer;";
  await page.evaluate(sql => {
    window.loseExportReply = true;
    window.sqlBindingCases = [{ text: sql, keys: [":value"], occurrences: [{ keyIndex: 0, from: 7, to: 13, cast: "integer" }] }];
  }, boundSql);
  await page.getByRole("textbox", { name: "SQL editor query-1.sql" }).focus();
  await page.keyboard.press("ControlOrMeta+a");
  await page.keyboard.insertText(boundSql);
  await button("Run options").click();
  await button("Run and export…").click();
  const binding = page.getByRole("textbox", { name: "Value for :value" });
  await binding.fill("42");
  assert.equal((await runs()).length, 1);
  await button("Review export").click();
  const run = page.getByRole("dialog", { name: "Run and export" });
  await run.getByText(boundSql, { exact: true }).waitFor();
  await run.getByText(/Any writes in the SQL will execute/).waitFor();
  assert.equal(await run.getByRole("button", { name: "Run and export", exact: true }).isDisabled(), true);
  assert.equal((await runs()).length, 1);
  await run.getByRole("button", { name: "Choose destination…" }).click();
  assert.equal((await runs()).length, 1);
  await run.getByRole("button", { name: "Run and export", exact: true }).click();
  await page.getByText("Exported 2 rows.", { exact: true }).waitFor();
  assert.equal((await runs()).length, 2);
  const explicit = (await calls()).filter(({command}) => command === "query_export_start").at(-1).args;
  assert.equal(explicit.request.kind, "run");
  assert.equal(explicit.request.source.previousRunId, retained[0].request.source.runId);
  assert.deepEqual(explicit.request.source.bindings, [{key:":value", value:"42"}]);
  await page.close();
}
