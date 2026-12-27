import assert from "node:assert/strict";
import { closeReviewHost } from "../scripts/table-data-browser.mjs";

// Native integration covers parsing and PostgreSQL. This bridge drives delivery races
// at the real Explorer, Table Data, and Import rows entry points.
export function installBridge() {
  window.isTauri = true;
  const state = (window.importFixture = {
    calls: [],
    mode: "",
    verify: "verified_match",
    grants: new Map(),
    reviews: new Map(),
  });
  const sessionId = crypto.randomUUID(),
    tabId = crypto.randomUUID();
  const scope = { connectionId: "profile", connectionRevision: 4, schema: "public" };
  const target = {
    ...scope,
    sessionId,
    connectionName: "Development",
    environment: "Local",
    database: "fixture",
    host: "127.0.0.1",
    port: 15432,
    engine: "PostgreSQL 16",
    transaction: "Idle",
  };
  const types = ["bigint", "numeric(38,18)", "text", "text"];
  const fields = ["id", "amount", "note", "label"];
  const column = (name, i) => ({
    number: i + 1,
    name,
    nativeType: types[i],
    nullable: i !== 0,
    hasDefault: false,
    primary: i === 0,
    canMap: true,
    comparable: true,
    generated: false,
    identity: false,
    insertable: true,
    updatable: true,
  });
  const targets = fields.map(column),
    table = {
      ...scope,
      tabId,
      name: "type_cases",
      kind: "table",
      role: "writer",
      columns: targets,
      keyColumns: [1],
      foreignKeys: [],
      canInsert: true,
      canUpdate: true,
      canDelete: true,
      readOnlyReason: null,
    };
  const values = [
    [
      { kind: "int64", value: "9007199254740993" },
      { kind: "decimal", value: "12345678901234567890.012345678901234567" },
      { kind: "null" },
      { kind: "text", value: "Empty text" },
    ],
    [
      { kind: "int64", value: "9007199254740994" },
      { kind: "decimal", value: "0.000000000000000001" },
      { kind: "text", value: "" },
      { kind: "text", value: "SQL NULL" },
    ],
  ];
  let saved = JSON.parse(sessionStorage.getItem("import-receipts") ?? "[]");
  for (const j of saved)
    if (["commit_unknown", "verification_pending", "verified_mixed"].includes(j.phase)) j.requiresSource = true;
  function save() {
    sessionStorage.setItem("import-receipts", JSON.stringify(saved));
  }
  function job(id) {
    const j = saved.find((r) => r.id === id);
    if (!j) throw "This import job belongs to a different target or review.";
    return j;
  }
  state.update = (phase, problem = null) => {
    const j = saved[0];
    Object.assign(j, { phase, problem });
    save();
  };
  const problem = (message, row = null, field = null, sqlstate = null) => ({ message, row, field, sqlstate });
  const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  window.__TAURI_INTERNALS__ = {
    async invoke(command, args) {
      state.calls.push({ command, args });
      if (command === "workbench_context") return { state: "connected", target };
      if (command === "schema_objects")
        return {
          context: { ...scope, sessionId, operationId: "read" },
          schema: "public",
          nextAfter: null,
          objects: [{ name: "type_cases", kind: "BASE TABLE" }],
        };
      if (command === "profiles_list" || command === "export_list") return [];
      if (command === "shell_ready") return;
      if (args.sessionId !== sessionId) throw Error("Wrong database session");
      if (command === "table_open") return table;
      if (args.tabId !== tabId) throw Error("Wrong table session");
      if (command === "table_close") return;
      if (command === "table_page")
        return {
          rows: saved.some((j) => j.phase === "committed")
            ? values.map((v, i) => ({ rowId: "row-" + i, values: v, hasEditIdentity: true }))
            : [],
          hasMore: false,
          nextCursor: null,
        };
      if (command === "table_draft") return { version: 0, changes: [] };
      if (command === "import_list") return structuredClone(saved);
      if (command === "import_pick") {
        if (state.mode === "cancel-pick") {
          state.mode = "";
          return null;
        }
        if (state.mode === "stuck-pick") {
          state.mode = "";
          state.stopping = "file";
          await new Promise((stop) => (state.stop = stop));
          throw problem("Reading the file was stopped.");
        }
        const token = crypto.randomUUID(),
          format = args.format;
        const file = {
          token,
          fileName: "rows." + format,
          format,
          rows: 2,
          fields: fields.map((name, i) => ({
            name,
            nativeType: format === "parquet" ? ["INT64", "DECIMAL(38,18)", "UTF8", "UTF8"][i] : "UTF-8",
          })),
          targets,
          mapping: [1, 2, 3, 4],
        };
        state.grants.set(token, file);
        if (state.mode === "slow-pick") {
          state.mode = "";
          await delay(350);
        }
        return file;
      }
      if (command === "import_release") {
        state.grants.delete(args.token);
        return;
      }
      if (command === "import_review") {
        const file = state.grants.get(args.token);
        if (!file) throw Error("Selection expired.");
        const mapping = args.mapping,
          chosen = mapping.filter((n) => n !== null);
        const error = !chosen.includes(1)
          ? problem("Map every primary key before review.")
          : new Set(chosen).size !== chosen.length
            ? problem("Two source fields use the same target.")
            : mapping[2] === 2
              ? problem("The value exceeds the native scale.", 2, "note")
              : state.mode === "invalid"
                ? problem("Decimal scale is too large.", 2, "amount")
                : null;
        const columns = chosen.map((n) => ({
          name: targets[n - 1].name,
          nativeType: targets[n - 1].nativeType,
          nullable: n !== 1,
        }));
        const preview = values.map((row) => row.filter((_, i) => mapping[i] !== null));
        const reviewId = error ? null : crypto.randomUUID(),
          r = {
            reviewId,
            rows: file.rows,
            columns,
            preview,
            keyPreview: values.map((v) => v[0].value),
            problem: error,
          };
        if (reviewId) state.reviews.set(reviewId, { file, r });
        if (state.mode === "slow-review") {
          state.mode = "";
          await delay(400);
        }
        return r;
      }
      if (command === "import_start") {
        const existing = saved.find((j) => j.id === args.jobId);
        if (existing) return structuredClone(existing);
        if (state.mode === "expired-review") {
          state.mode = "";
          throw problem("The import file or review changed. Choose the file and review the mapping again.");
        }
        if (state.mode === "send-lost") {
          state.mode = "";
          throw "Transport response unavailable";
        }
        const input = state.reviews.get(args.reviewId);
        if (!input) throw problem("Review expired.");
        const j = {
          ...scope,
          id: args.jobId,
          format: input.file.format,
          fileName: input.file.fileName,
          table: table.name,
          rows: 2,
          sent: 1,
          phase: "inserting",
          problem: null,
          requiresSource: false,
          matched: 0,
          absent: 0,
          different: 0,
          observations: [],
        };
        if (state.mode === "stale") {
          j.phase = "rejected";
          j.problem = problem("File contents changed. Select the file again.");
        }
        saved = [j, ...saved];
        save();
        if (state.mode === "ack-lost") {
          state.mode = "";
          throw "The original response was lost.";
        }
        return structuredClone(j);
      }
      if (command === "import_status") return structuredClone(job(args.jobId));
      if (command === "import_cancel") {
        const j = job(args.jobId);
        j.phase = "cancelling";
        save();
        return structuredClone(j);
      }
      if (command === "import_stop") {
        if (args.kind !== state.stopping) throw Error("Wrong stop kind " + args.kind);
        state.stop?.();
        state.stop = null;
        return;
      }
      if (command === "import_verify") {
        const j = job(args.jobId);
        if (state.mode === "stuck-verify") {
          state.mode = "";
          state.stopping = "verification";
          await new Promise((stop) => (state.stop = stop));
          j.phase = "verification_pending";
          j.problem = problem("The verification was stopped. Verify again to finish it.");
          save();
          return structuredClone(j);
        }
        if (j.requiresSource && !state.grants.has(args.token)) throw problem("Select the original file.");
        if (state.mode === "wrong-file") {
          state.mode = "";
          throw problem("The verification file differs from the reviewed input.");
        }
        j.phase = state.verify;
        j.requiresSource = false;
        j.matched = j.phase === "verified_match" ? 2 : j.phase === "verified_mixed" ? 1 : 0;
        j.absent = j.phase === "verified_absent" ? 2 : 0;
        j.different = j.phase === "verified_mixed" ? 1 : 0;
        j.observations = j.phase.startsWith("verified_")
          ? values.map((v, i) => ({
              key: v[0].value,
              outcome: j.absent ? "absent" : j.different && i === 1 ? "different" : "matched",
            }))
          : [];
        save();
        return structuredClone(j);
      }
      throw Error("Unexpected fixture command " + command);
    },
  };
}

export async function verifyPostgresImport(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(closeReviewHost);
  await page.addInitScript(installBridge);
  // A running or unconfirmed import is unfinished work for the window close check.
  const unfinished = (expected) =>
    page.waitForFunction((value) => !!window.closeReview.pending() === value, expected);
  const button = (name) => page.getByRole("button", { name, exact: true });
  const panel = page.getByRole("region", { name: "public.type_cases import workspace" });
  const startCalls = () =>
    page.evaluate(() => window.importFixture.calls.filter((c) => c.command === "import_start").map((c) => c.args));
  const setMode = (mode) =>
    page.evaluate((m) => {
      window.importFixture.mode = m;
    }, mode);
  const nextPhase = (phase, problem = null) =>
    page.evaluate(([p, e]) => window.importFixture.update(p, e), [phase, problem]);
  const receipt = (label) => panel.getByText(label, { exact: true }).waitFor();
  async function open() {
    await button("type_cases").click();
    await button("Import…").click();
    await panel.waitFor();
  }
  async function pick(format) {
    await button(format).click();
    await button("Choose file…").click();
    await button("Map columns").click();
  }
  async function review() {
    const reviewButton = panel.getByRole("button", { name: "Review import", exact: true, disabled: false });
    await reviewButton.focus();
    await reviewButton.press("Enter");
    const heading = panel.getByRole("heading", { name: "Review import" });
    await heading.waitFor();
    assert.ok(await heading.evaluate((e) => document.activeElement === e));
  }
  async function append() {
    await button("Append 2 rows").click();
  }
  try {
    await page.goto(origin);
    await open();
    await setMode("cancel-pick");
    await button("Choose file…").click();
    await receipt("File selection cancelled.");
    // A file read has no size or time limit; the person can stop it.
    await setMode("stuck-pick");
    await button("Choose file…").click();
    await button("Stop reading file").click();
    await receipt("Reading the file was stopped.");
    assert.equal(await button("Stop reading file").count(), 0);
    assert.ok(await button("Map columns").isDisabled());
    await setMode("slow-pick");
    await button("Choose file…").click();
    await page.getByRole("tab", { name: "public.type_cases" }).click();
    await page.waitForFunction(() => window.importFixture.calls.some((c) => c.command === "import_release"));
    await page.getByRole("tab", { name: "Import rows" }).click();
    assert.ok(await button("Map columns").isDisabled());
    await button("Choose file…").click();
    await button("JSON").click();
    assert.ok(await button("Map columns").isDisabled());
    for (const format of ["CSV", "JSON", "Parquet"]) {
      await pick(format);
      const grid = panel.getByRole("region", { name: "Typed row preview" });
      await grid.getByText("12345678901234567890.012345678901234567", { exact: true }).waitFor();
      await grid.getByText("9007199254740993", { exact: true }).waitFor();
      await grid.getByRole("cell", { name: "Empty text, zero characters", exact: true }).waitFor();
      assert.equal(await grid.locator("em").count(), 2);
      await grid.locator("code").getByText("Empty text", { exact: true }).waitFor();
      await grid.locator("code").getByText("SQL NULL", { exact: true }).waitFor();
      if (format === "CSV") {
        for (const [width, height] of [
          [1440, 900],
          [1100, 780],
          [850, 650],
          [720, 520],
          [680, 500],
          [390, 844],
          [360, 640],
        ]) {
          await page.setViewportSize({ width, height });
          const box = await button("Review import").boundingBox();
          assert.ok(
            box && box.y >= 0 && box.y + box.height <= height && box.x + box.width <= width,
            "footer at " + width,
          );
          assert.ok(
            await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
            "viewport at " + width,
          );
        }
        await page.setViewportSize({ width: 1440, height: 900 });
        const id = panel.getByRole("combobox", { name: "Target for id" }),
          note = panel.getByRole("combobox", { name: "Target for note" });
        await id.selectOption("");
        await receipt("Map every primary key before review.");
        assert.ok(await button("Review import").isDisabled());
        await id.selectOption("1");
        await note.selectOption("1");
        await receipt("Two source fields use the same target.");
        await setMode("invalid");
        await note.selectOption("3");
        await receipt("Row 2 · amount · Decimal scale is too large.");
        assert.ok(await button("Review import").isDisabled());
        await setMode("slow-review");
        await note.selectOption("");
        await page.waitForFunction(() => window.importFixture.mode === "");
        await id.selectOption("");
        await receipt("Map every primary key before review.");
        await page.waitForTimeout(430);
        assert.ok(await button("Review import").isDisabled());
        await id.selectOption("1");
        await grid.getByText("9007199254740993").waitFor();
        assert.equal(await grid.getByRole("columnheader", { name: /note/ }).count(), 0);
        await note.selectOption("3");
        await grid.getByRole("columnheader", { name: /note/ }).waitFor();
      }
      if (format !== "Parquet") {
        await button("Back").click();
      }
    }
    await review();
    assert.deepEqual(await startCalls(), []);
    await unfinished(false);
    await setMode("ack-lost");
    await append();
    await receipt("Appending rows");
    assert.equal((await startCalls()).length, 1);
    await page.getByRole("tab", { name: "public.type_cases" }).click();
    await nextPhase("committing");
    await page.getByRole("tab", { name: "Import rows" }).click();
    await receipt("Committing transaction");
    // A running append is counted by job in the native close and quit questions, not as
    // unfinished page work: closing a window does not stop it.
    await unfinished(false);
    assert.equal(await button("Cancel import").count(), 0);
    await nextPhase("committed");
    await receipt("Import committed");
    await unfinished(false);
    await button("Open Table Data").click();
    await page.getByRole("grid", { name: "Table data" }).getByText("9007199254740993", { exact: true }).waitFor();
    await button("Import…").click();
    await receipt("Import committed");
    await button("Choose another file").click();
    await pick("JSON");
    await review();
    await setMode("send-lost");
    await append();
    await receipt("Submission unconfirmed");
    assert.equal(await button("Choose another file").count(), 0);
    await button("Resubmit same reviewed request").click();
    await receipt("Appending rows");
    const starts = await startCalls();
    assert.deepEqual(starts[1], starts[2]);
    await button("Cancel import").click();
    await receipt("Cancellation requested");
    await nextPhase("cancelled");
    await receipt("Import cancelled");
    await button("Review file again").click();
    await pick("CSV");
    await review();
    await append();
    await receipt("Appending rows");
    await nextPhase("rolled_back", { row: 2, field: "id", message: "Duplicate key.", sqlstate: "23505" });
    await receipt("Import rolled back");
    await receipt("Row 2 · id · Duplicate key. · SQLSTATE 23505");
    await button("Review file again").click();
    await pick("CSV");
    await review();
    await setMode("stale");
    await append();
    await receipt("Import rejected");
    await receipt("File contents changed. Select the file again.");
    await setMode("");
    await button("Review file again").click();
    await pick("CSV");
    await review();
    await setMode("expired-review");
    await append();
    await receipt("The import file or review changed. Choose the file and review the mapping again.");
    await pick("CSV");
    await review();
    await append();
    await receipt("Appending rows");
    await nextPhase("commit_unknown");
    await receipt("Commit unconfirmed");
    await page.reload();
    await open();
    await receipt("Commit unconfirmed");
    assert.ok(await button("Verify in fresh session").isDisabled());
    await button("Choose verification file…").click();
    await setMode("wrong-file");
    await button("Verify in fresh session").click();
    await receipt("The verification file differs from the reviewed input.");
    await page.evaluate(() => (window.importFixture.verify = "verification_pending"));
    await button("Verify in fresh session").click();
    await receipt("Verification incomplete");
    // A verification compares every reviewed row with no time limit; it can be stopped.
    await setMode("stuck-verify");
    await button("Verify in fresh session").click();
    await button("Stop verification").click();
    await receipt("Verification incomplete");
    await button("Stop verification").waitFor({ state: "detached" });
    assert.equal(
      // The page reloaded since the stopped file read, which clears the calls.
      await page.evaluate(() => window.importFixture.calls.filter((c) => c.command === "import_stop").length),
      1,
    );
    await page.evaluate(() => (window.importFixture.verify = "verified_absent"));
    await button("Verify in fresh session").click();
    await receipt("All keys are absent");
    await panel.getByRole("region", { name: "Observed primary keys" }).getByText("9007199254740994").waitFor();
    await button("Review file again").click();
    await pick("Parquet");
    await review();
    await append();
    await receipt("Appending rows");
    await nextPhase("commit_unknown");
    await receipt("Commit unconfirmed");
    await page.evaluate(() => (window.importFixture.verify = "verified_match"));
    await button("Verify in fresh session").click();
    await receipt("All rows match");
    await panel.getByRole("region", { name: "Observed primary keys" }).getByText("9007199254740993").waitFor();
    await button("Choose another file").click();
    await pick("CSV");
    await review();
    await append();
    await receipt("Appending rows");
    await nextPhase("commit_unknown");
    await receipt("Commit unconfirmed");
    await page.evaluate(() => (window.importFixture.verify = "verified_mixed"));
    await button("Verify in fresh session").click();
    await receipt("Verification needs attention");
    await panel.getByRole("region", { name: "Observed primary keys" }).getByText("Mapped values differ").waitFor();
    assert.equal(await button("Choose another file").count(), 0);
    await button("Open Table Data").click();
    await page.reload();
    await open();
    await receipt("Verification needs attention");
    await button("Choose verification file…").click();
    await page.evaluate(() => (window.importFixture.verify = "verified_match"));
    await button("Verify in fresh session").click();
    await receipt("All rows match");
    assert.equal((await startCalls()).length, 0);
    await button("Choose another file").click();
    await panel.getByRole("heading", { name: "Source format" }).waitFor();
    console.log(
      "PostgreSQL import renderer passed source selection, exact mapping, seven viewports, explicit admissions, cancellation, duplicate rollback and recovered verification.",
    );
  } finally {
    await page.close();
  }
}
