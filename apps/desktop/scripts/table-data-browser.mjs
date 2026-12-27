import { assertColumnLookup } from "../tests/compact-grid-browser.mjs";
import assert from "node:assert/strict";
import { assertVisibleRows } from "../tests/compact-grid-browser.mjs";

// Register before an engine fixture. It answers the window event bridge so the shell
// reports unfinished work through workbench_window_changes, and lets a check raise a
// native close request. Fixtures may replace the bridge or chain its invoke.
export function closeReviewHost() {
  const handlers = new Map();
  let callbackId = 0;
  const review = window.closeReview = {
    calls: [],
    pending: () => review.calls.filter(call => call.cmd === "workbench_window_changes").at(-1)?.args.pending,
    decisions: () => review.calls.filter(call => call.cmd === "workbench_window_decide").map(call => call.args),
    trigger: payload => handlers.get(review.handler)({ event: "workbench-close-review", payload }),
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  const bind = next => async function (cmd, args = {}, options) {
    if (cmd === "plugin:event|listen" || cmd === "plugin:event|unlisten") {
      // Other event fixtures keep their own listeners; a fixture without events still gets a handle.
      if (cmd === "plugin:event|listen" && args.event === "workbench-close-review") review.handler = args.handler;
      try { await next.call(this, cmd, args, options); } catch { /* No event support in this fixture. */ }
      return cmd === "plugin:event|listen" ? args.handler : undefined;
    }
    if (cmd === "workbench_window_changes" || cmd === "workbench_window_decide" || cmd === "workbench_window_acknowledge") {
      review.calls.push({ cmd, args: structuredClone(args) });
      if (cmd === "workbench_window_acknowledge" && review.refuseAcknowledge) throw "Command workbench_window_acknowledge not allowed";
      return;
    }
    return next.call(this, cmd, args, options);
  };
  const wrap = internals => {
    if (!internals || typeof internals !== "object" || internals.closeReviewBridge) return internals;
    internals.metadata ??= { currentWindow: { label: "main" }, currentWebview: { label: "main" } };
    let inner = internals.invoke, register = internals.transformCallback;
    Object.defineProperty(internals, "invoke", { configurable: true, get: () => bind(inner), set: next => { inner = next; } });
    Object.defineProperty(internals, "transformCallback", { configurable: true, set: next => { register = next; },
      get: () => callback => {
        const id = register ? register(callback) : ++callbackId;
        handlers.set(id, callback);
        return id;
      } });
    internals.closeReviewBridge = true;
    return internals;
  };
  const owner = Object.getOwnPropertyDescriptor(window, "__TAURI_INTERNALS__");
  if (owner?.get && owner.set) {
    // A host registered earlier (the harness's page host) owns the property: hand it each
    // bridged object instead of replacing it.
    Object.defineProperty(window, "__TAURI_INTERNALS__", { configurable: true, get: owner.get, set: next => owner.set(wrap(next)) });
    return;
  }
  let current = wrap(window.__TAURI_INTERNALS__);
  Object.defineProperty(window, "__TAURI_INTERNALS__", { configurable: true, get: () => current, set: next => { current = wrap(next); } });
}

// The real packaged WebKit test checks the PostgreSQL path. This bridge also
// gives the renderer deterministic access to response loss and conflict states.
export async function verifyTableData(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(closeReviewHost);
  await page.addInitScript(() => {
    window.isTauri = true;
    const production = sessionStorage.getItem("test-production") === "true";
    const target = {
      connectionId: "connection",
      connectionRevision: 3,
      sessionId: "catalog",
      connectionName: "Development",
      environment: production ? "Production" : "Development",
      database: "commerce",
      schema: "public",
      host: "127.0.0.1",
      port: 15432,
      engine: "PostgreSQL 16",
      transaction: "Idle",
    };
    const column = (number, name, nativeType) => ({
      number,
      name,
      nativeType,
      comparable: true,
      nullable: true,
      hasDefault: false,
      generated: false,
      identity: false,
      insertable: true,
      updatable: true,
    });
    const table = {
      tabId: "orders-session",
      connectionId: target.connectionId,
      connectionRevision: 3,
      schema: "public",
      name: "orders",
      kind: "table",
      role: "fixture_writer",
      columns: [column(1, "id", "bigint"), column(2, "status", "text"), column(3, "total", "numeric(18,2)")],
      keyColumns: [1],
      foreignKeys: [{ id: 1, name: "orders_summary_fk", columns: [1], targetSchema: "public", targetTable: "order_summary" }],
      canInsert: true,
      canUpdate: true,
      canDelete: true,
      readOnlyReason: null,
    };
    const disabled = {
      ...table,
      columns: Array.from({ length: 85 }, (_, i) => column(i + 1, "field_" + i, "text")),
      tabId: "view-session",
      name: "order_summary",
      kind: "view",
      canDelete: false,
      canInsert: false,
      canUpdate: false,
      keyColumns: [],
      readOnlyReason: "This view is read-only.",
    };
    const original = [
      { kind: "int64", value: "9007199254740993" },
      { kind: "text", value: "open" },
      { kind: "decimal", value: "68.8100" },
    ];
    const row = { rowId: "original-row", values: original, hasEditIdentity: true };
    let draft = { version: 0, changes: [] },
      review,
      receipt,
      applyCount = 0;
    window.tableCalls = [];
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args) {
        window.tableCalls.push({ command, args });
        if (command === "workbench_context") return { state: "connected", target };
        if (command === "profiles_list") return [];
        if (command === "export_list") return [];
        if (command === "shell_ready" || command === "table_close") return;
        if (command === "schema_objects")
          return {
            context: {
              connectionId: target.connectionId,
              connectionRevision: 3,
              sessionId: target.sessionId,
              operationId: "catalog-read",
            },
            schema: "public",
            nextAfter: null,
            objects: [
              { kind: "BASE TABLE", name: "orders" },
              { kind: "VIEW", name: "order_summary" },
            ],
          };
        if (args.sessionId !== "catalog") throw Error("wrong owner");
        if (command === "table_open") return args.name === "orders" ? table : disabled;
        if (command === "table_page" && args.tabId === disabled.tabId && args.count)
          return { rows: [], hasMore: false, nextCursor: null, rowCount: "200" };
        if (command === "table_page" && args.tabId === disabled.tabId)
          return {
            rows: Array.from({ length: args.query.limit }, (_, index) => {
              const n = index + (args.after ? args.query.limit : 0);
              return {
                rowId: "sample-" + n,
                hasEditIdentity: false,
                values: disabled.columns.map(c => ({ kind: "text", value: c.name + "/" + n })),
              };
            }),
            hasMore: !args.after,
            nextCursor: args.after ? null : "view-next",
            previousCursor: args.after ? "view-previous" : undefined,
            atStart: !args.after,
            paging: "offset",
          };
        if (command === "table_page") {
          const rows = [{ ...row, values: original }];
          if (args.query.limit === 1000) {
            rows.unshift({ ...row, rowId: "neighbor", values: [{ kind: "int64", value: "9007199254740992" }, original[1], original[2]] });
            rows[1].rowId = "resized-row-handle";
          }
          return { rows, hasMore: false, nextCursor: null };
        }
        if (command === "table_draft")
          return args.tabId === table.tabId ? structuredClone(draft) : { version: 0, changes: [] };
        if (command === "table_stage") {
          if (args.version !== draft.version || args.edit.rowId !== row.rowId) throw Error("stale draft");
          draft = {
            version: draft.version + 1,
            changes: [{ id: row.rowId, action: "update", fields: args.edit.fields, original, defaultValues: false }],
          };
          if (window.holdCellStage) await new Promise(resolve => { window.releaseCellStage = resolve; });
          return structuredClone(draft);
        }
        if (command === "table_review") {
          review = {
            id: "review-" + draft.version,
            version: draft.version,
            tabId: table.tabId,
            statements: [
              {
                changeId: row.rowId,
                sql: 'UPDATE ONLY "public"."orders" SET "status" = $1 WHERE "id" = $2 AND xmin = $3',
                parameters: [
                  { label: window.wrongReviewField ? "total" : "status", nativeType: "text", value: draft.changes[0].fields[0].value },
                  { label: "original id", nativeType: "bigint", value: original[0].value },
                  { label: "original xmin", nativeType: "xid", value: "721" },
                ],
              },
            ],
          };
          return review;
        }
        if (command === "table_apply") {
          if (args.reviewId !== review.id || ++applyCount > 2) throw Error("unexpected dispatch");
          if (production) {
            original[1].value = draft.changes[0].fields[0].value;
            draft = { version: draft.version + 1, changes: [] };
            return {
              reviewId: review.id, state: "committed", affectedRows: ["1"], changeId: null, sqlstate: null,
              originalVersion: null, matchedRows: null, currentRead: false, currentVersion: null,
              message: null, auditRecorded: true, currentRow: null,
            };
          }
          receipt = {
            reviewId: review.id,
            state: applyCount === 1 ? "conflict" : "commit_unknown",
            affectedRows: [],
            changeId: row.rowId,
            sqlstate: null,
            originalVersion: "721",
            matchedRows: applyCount === 1 ? "0" : null,
            currentRead: applyCount === 1,
            currentVersion: applyCount === 1 ? "726" : null,
            message: "Fixture receipt",
            auditRecorded: true,
            currentRow: applyCount === 1 ? [original[0], { kind: "text", value: "shipped" }, original[2]] : null,
          };
          if (applyCount === 1) await new Promise(() => {});
          throw "Original IPC response unavailable";
        }
        if (command === "table_receipt") return receipt;
        if (command === "table_rebase") {
          draft = { version: draft.version + 1, changes: [{ ...draft.changes[0], original: receipt.currentRow }] };
          return structuredClone(draft);
        }
        if (command === "table_verify")
          return {
            reviewId: review.id,
            sessionId: "fresh-verifier",
            observations: [
              {
                changeId: row.rowId,
                keyDescription: "Original key",
                checked: true,
                current: [original[0], { kind: "text", value: "paid" }, original[2]],
              },
            ],
          };
        throw Error("unexpected fixture operation");
      },
    };
  });
  try {
    await page.goto(origin);
    await page.getByRole("button", { name: "orders", exact: true }).click();
    const grid = page.getByRole("grid", { name: "Table data" });
    await grid.getByText("9007199254740993", { exact: true }).waitFor();
    await grid.getByText("68.8100", { exact: true }).waitFor();
    await page.setViewportSize({ width: 760, height: 500 });
    await assertVisibleRows(grid, { rows: ".td-grid-row", header: ".td-grid-head" });
    await assertColumnLookup(page, "total");
    assert.equal(await page.getByRole("region", { name: "Staged changes" }).count(), 0);
    await page.setViewportSize({ width: 1440, height: 900 });
    await grid.getByRole("separator", { name: "Resize id", exact: true }).dblclick();
    await grid.getByText("68.8100", { exact: true }).click();
    // Hovering an unselected numeric cell reveals its menu beside the relationship arrow.
    const relationship = grid.getByRole("button", { name: "Follow relationship from id", exact: true }).first();
    for (const viewport of [{ width: 760, height: 500 }, { width: 1440, height: 900 }]) {
      await page.setViewportSize(viewport);
      await page.mouse.move(0, 0);
      await relationship.hover();
      assert.ok(await grid.getByText("9007199254740993", { exact: true })
        .evaluate(value => value.scrollWidth <= value.clientWidth), "Fit leaves the full ID visible beside the relationship arrow");
      await relationship.click({ trial: true });
      await grid.getByRole("button", { name: "Cell actions for id, row 1", exact: true }).click({ trial: true });
    }
    await page.keyboard.press("F2");
    const amount = page.getByRole("textbox", {name:"Value for total", exact:true});
    await amount.fill("oops");
    await page.getByRole("tab", {name:"Structure",exact:true}).click();
    await page.getByRole("tab", {name:"Data",exact:true}).click();
    assert.equal(await amount.inputValue(),"oops");
    // The open editor names the table, column and row key it targets.
    await page.getByRole("region", { name: "public.orders Data workspace", exact: true })
      .getByRole("region", { name: "total", exact: true }).getByText("id = 9007199254740993", { exact: true }).waitFor();
    // Paging, filtering and relationship navigation wait for the open cell.
    for (const control of [page.getByRole("button", { name: "Filter", exact: true }), page.getByRole("combobox", { name: "Rows per page", exact: true }),
      page.getByRole("textbox", { name: "Page number", exact: true }), page.getByRole("button", { name: "Next row page", exact: true })])
      assert.equal(await control.isDisabled(), true);
    assert.equal(await grid.getByRole("button", { name: "Follow relationship from id", exact: true }).count(), 0);
    await page.waitForFunction(() => window.closeReview.pending() === true);
    await page.evaluate(() => window.closeReview.trigger({ ticket: "open-cell", quit: false, windows: 1 }));
    await page.getByRole("dialog", { name: "Close this window?", exact: true }).getByRole("button", { name: "Keep editing", exact: true }).click();
    assert.deepEqual(await page.evaluate(() => window.closeReview.decisions()), [{ ticket: "open-cell", discard: false }]);
    // A running table export: closing the window lets it finish; quitting stops it.
    await page.evaluate(() => window.closeReview.trigger({ ticket: "export-close", stopped: "An export started in this window keeps running and saves its file after the window closes.", action: "Close window", quit: false, windows: 1, exports: 1, edits: false }));
    const exportClose = page.getByRole("dialog", { name: "Close this window?", exact: true });
    assert.equal(await exportClose.locator("p").first().innerText(), "An export started in this window keeps running and saves its file after the window closes.");
    await exportClose.getByRole("button", { name: "Close window", exact: true }).waitFor();
    await exportClose.getByRole("button", { name: "Keep window open", exact: true }).click();
    await page.evaluate(() => window.closeReview.trigger({ ticket: "backup-close", stopped: "A backup or restore started in this window keeps running after the window closes.", action: "Close window", quit: false, windows: 1, exports: 0, backups: 1, edits: false }));
    const backupClose = page.getByRole("dialog", { name: "Close this window?", exact: true });
    assert.equal(await backupClose.locator("p").first().innerText(), "A backup or restore started in this window keeps running after the window closes.");
    await backupClose.getByRole("button", { name: "Keep window open", exact: true }).click();
    // A running import keeps going after its window closes; quitting cancels it.
    await page.evaluate(() => window.closeReview.trigger({ ticket: "import-close", stopped: "An import started in this window keeps running after the window closes. Its Cancel import is in a Data tab on the same table, from the same saved connection.", action: "Close window", quit: false, windows: 1, exports: 0, backups: 0, imports: 1, edits: false }));
    const importClose = page.getByRole("dialog", { name: "Close this window?", exact: true });
    assert.equal(await importClose.locator("p").first().innerText(), "An import started in this window keeps running after the window closes. Its Cancel import is in a Data tab on the same table, from the same saved connection.");
    await importClose.getByRole("button", { name: "Close window", exact: true }).waitFor();
    await importClose.getByRole("button", { name: "Keep window open", exact: true }).click();
    await page.evaluate(() => window.closeReview.trigger({ ticket: "import-last", stopped: "Quitting cancels the running imports, and PostgreSQL rolls them back. An import already at its commit step is given up to 10 seconds to finish.", action: "Stop and quit", quit: false, last: true, windows: 1, exports: 0, backups: 0, imports: 2, edits: false }));
    const importLast = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.equal(await importLast.locator("p").first().innerText(), "Closing the last window quits DataStratum. Quitting cancels the running imports, and PostgreSQL rolls them back. An import already at its commit step is given up to 10 seconds to finish.");
    await importLast.getByRole("button", { name: "Keep running", exact: true }).click();
    await page.evaluate(() => window.closeReview.trigger({ ticket: "export-quit", stopped: "Quitting stops the running exports. Their files are not saved unless they are already being saved. Quitting stops a running backup, and a restore that has not reached its commit step. A restore at its commit step is left to finish.", action: "Discard and quit", quit: true, windows: 1, exports: 2, backups: 1, edits: true }));
    const exportQuit = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.match(await exportQuit.locator("p").first().innerText(), /unfinished work in one window\..* Quitting stops the running exports\. Their files are not saved unless they are already being saved\. Quitting stops a running backup, and a restore that has not reached its commit step\. A restore at its commit step is left to finish\.$/);
    await exportQuit.getByRole("button", { name: "Discard and quit", exact: true }).waitFor();
    await exportQuit.getByRole("button", { name: "Keep editing", exact: true }).click();
    // Closing the last workbench window quits DataStratum, so it is asked as a quit.
    await page.evaluate(() => window.closeReview.trigger({ ticket: "export-last", stopped: "Quitting stops the running export. Its file is not saved unless it is already being saved.", action: "Stop and quit", quit: false, last: true, windows: 1, exports: 1, backups: 0, edits: false }));
    const exportLast = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.equal(await exportLast.locator("p").first().innerText(), "Closing the last window quits DataStratum. Quitting stops the running export. Its file is not saved unless it is already being saved.");
    await exportLast.getByRole("button", { name: "Stop and quit", exact: true }).waitFor();
    await exportLast.getByRole("button", { name: "Keep running", exact: true }).click();
    // Work that quitting neither stops nor waits for: DataStratum words it, and the page
    // shows it after the notes about the work quitting stops.
    const unstopped = "Quitting does not stop the running transfer. It ends with DataStratum, and at the next start it shows as paused, or with one chunk to verify if a chunk was being written.";
    await page.evaluate(text => window.closeReview.trigger({ ticket: "unstopped-quit", stopped: "Quitting stops a running backup, and a restore that has not reached its commit step. A restore at its commit step is left to finish.", action: "Stop and quit", quit: true, windows: 1, exports: 0, backups: 1, imports: 0, unstopped: text, edits: false }), unstopped);
    const unstoppedQuit = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.equal(await unstoppedQuit.locator("p").first().innerText(), "Quitting stops a running backup, and a restore that has not reached its commit step. A restore at its commit step is left to finish. " + unstopped);
    await unstoppedQuit.getByRole("button", { name: "Stop and quit", exact: true }).waitFor();
    await unstoppedQuit.getByRole("button", { name: "Keep running", exact: true }).click();
    // Only work that quitting does not stop: the button only quits.
    await page.evaluate(text => window.closeReview.trigger({ ticket: "unstopped-only", quit: true, windows: 1, exports: 0, backups: 0, imports: 0, stopped: "", unstopped: text, action: "Quit", edits: false }), unstopped);
    const unstoppedOnly = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.equal(await unstoppedOnly.locator("p").first().innerText(), unstopped);
    await unstoppedOnly.getByRole("button", { name: "Quit", exact: true }).waitFor();
    assert.equal(await unstoppedOnly.getByRole("button", { name: "Stop and quit", exact: true }).count(), 0);
    await unstoppedOnly.getByRole("button", { name: "Keep running", exact: true }).click();
    // A Run and export: quitting asks the database to cancel its statement too.
    const statement = "Quitting stops the running export. Its file is not saved unless it is already being saved. Quitting asks the database to cancel the Run and export's statement. A write it completed before the cancel arrived keeps its effect if it was committed; one in a transaction that is still open is rolled back.";
    await page.evaluate(text => window.closeReview.trigger({ ticket: "statement-quit", quit: true, windows: 1, exports: 1, backups: 0, imports: 0, stopped: text, action: "Stop and quit", edits: false }), statement);
    const statementQuit = page.getByRole("dialog", { name: "Quit DataStratum?", exact: true });
    assert.equal(await statementQuit.locator("p").first().innerText(), statement);
    await statementQuit.getByRole("button", { name: "Stop and quit", exact: true }).waitFor();
    await statementQuit.getByRole("button", { name: "Keep running", exact: true }).click();
    assert.deepEqual(await page.evaluate(() => window.closeReview.decisions()), [{ ticket: "open-cell", discard: false },
      { ticket: "export-close", discard: false }, { ticket: "backup-close", discard: false },
      { ticket: "import-close", discard: false }, { ticket: "import-last", discard: false }, { ticket: "export-quit", discard: false },
      { ticket: "export-last", discard: false }, { ticket: "unstopped-quit", discard: false },
      { ticket: "unstopped-only", discard: false }, { ticket: "statement-quit", discard: false }]);
    assert.equal(await amount.inputValue(),"oops");
    await page.getByRole("button", { name: "Find a command", exact: true }).click();
    await page.getByRole("dialog", { name: "Command palette" }).getByRole("textbox").fill("Disconnect current session");
    await page.keyboard.press("Enter");
    await page.getByRole("dialog", { name: "Disconnect this session?", exact: true }).getByRole("button", { name: "Keep editing", exact: true }).click();
    assert.equal(await amount.inputValue(),"oops");
    assert.equal(await page.evaluate(() => window.tableCalls.filter(call => /disconnect/.test(call.command)).length), 0);
    await amount.press("Escape");
    await amount.waitFor({state:"hidden"});
    assert.equal(await page.evaluate(() => window.tableCalls.filter(call => call.command === "table_stage").length),0);
    await page.waitForFunction(() => window.closeReview.pending() === false);
    assert.ok(await grid.getByRole("button", { name: "Follow relationship from id", exact: true }).count() > 0);

    const column = name => grid.getByRole("columnheader").filter({
      has: page.getByRole("button", { name: "Column actions for " + name, exact: true }),
    });
    const headingButton = name => column(name).getByRole("button");
    const menuAction = name => page.getByRole("menuitem", { name, exact: true });
    await headingButton("status").focus();
    await page.keyboard.press("Alt+ArrowLeft");
    assert.equal(await column("id").getAttribute("aria-colindex"), "2");
    assert.equal(await column("status").getAttribute("aria-colindex"), "3");
    await page.keyboard.press("Alt+ArrowRight");
    assert.equal(await column("total").getAttribute("aria-colindex"), "3");
    const dragColumn = async (from, to) => {
      const a = await column(from).boundingBox(), b = await column(to).boundingBox();
      await page.mouse.move(a.x + 12, a.y + 32);
      await page.mouse.down();
      await page.mouse.move(b.x + 12, b.y + 32, { steps: 8 });
      await page.mouse.up();
    };
    await dragColumn("status", "total");
    assert.equal(await column("status").getAttribute("aria-colindex"), "3");
    await dragColumn("total", "status");
    assert.equal(await column("total").getAttribute("aria-colindex"), "3");
    assert.equal(await column("status").getAttribute("aria-colindex"), "4");
    await grid.getByText("68.8100", { exact: true }).click();
    await page.keyboard.press("ArrowRight");
    assert.equal(await grid.locator('[role=gridcell]:focus').getAttribute("data-cell"), "0-1");
    await grid.getByText("open", { exact: true }).click({ button: "right" });
    await menuAction("Filter by this value…").click();
    let filterDialog = page.getByRole("dialog", { name: "Filter status" });
    assert.equal(await filterDialog.getByRole("textbox", { name: "Filter value 1" }).inputValue(), "open");
    await filterDialog.getByRole("button", { name: "Apply filter" }).click();
    await page.getByRole("button", { name: "Edit filter status = open" }).click();
    filterDialog = page.getByRole("dialog", { name: "Filter status" });
    await filterDialog.getByRole("textbox", { name: "Filter value 1" }).fill("paid");
    await filterDialog.getByRole("button", { name: "Apply filter" }).click();
    await page.getByRole("button", { name: "Remove filter status = paid" }).click();
    await headingButton("total").focus();
    await page.keyboard.press("Shift+F10");
    await menuAction("Sort descending").click();
    await headingButton("status").click();
    await menuAction("Sort ascending").click();
    await page.getByRole("button", { name: "Edit sort 2 status ascending" }).click();
    const sortDialog = page.getByRole("dialog", { name: "Sort rows" });
    await sortDialog.getByRole("button", { name: "Raise sort priority 2" }).click();
    await sortDialog.getByRole("button", { name: "Apply sort" }).click();
    assert.equal(await column("status").getAttribute("aria-sort"), "ascending");
    assert.equal(await column("total").getAttribute("aria-sort"), null);
    const queryHistory = await page.evaluate(() => window.tableCalls.filter(call => call.command === "table_page").map(call => call.args.query));
    assert.ok(queryHistory.some(query => query?.filters.some(filter => filter.column === 2 && filter.value?.value === "paid")));
    assert.deepEqual(queryHistory.at(-1).order.map(sort => sort.column), [2, 3]);
    await page.reload();
    await page.getByRole("button", { name: "orders", exact: true }).click();
    await grid.getByText("open", { exact: true }).waitFor();
    assert.equal(await column("total").getAttribute("aria-colindex"), "3");
    assert.equal(await page.getByRole("group", { name: "Active filters and sorts" }).count(), 0);
    const sizes = page.getByRole("combobox", { name: "Rows per page", exact: true });
    assert.equal(await sizes.inputValue(), "100");
    const status = grid.getByText("open", { exact: true });
    await status.click();
    const firstRow = grid.getByRole("checkbox", { name: "Select row 1", exact: true });
    await firstRow.check();
    assert.equal(await grid.locator('[role=gridcell][aria-selected=true]').getAttribute("data-cell"), "0-1");
    assert.equal(await firstRow.evaluate(input => input === document.activeElement), true);
    await page.keyboard.press("Space");
    assert.equal(await firstRow.isChecked(), false);
    await page.keyboard.press("Space");
    assert.equal(await firstRow.isChecked(), true);
    await sizes.selectOption("1000");
    await grid.getByText("9007199254740992", { exact: true }).waitFor();
    assert.equal(await grid.locator('[role=gridcell][aria-selected=true]').getAttribute("data-cell"), "1-1");
    assert.equal(await grid.getByRole("checkbox", { name: "Select row 2", exact: true }).isChecked(), true);
    await sizes.selectOption("25");
    await grid.getByText("9007199254740992", { exact: true }).waitFor({ state: "hidden" });
    await page.reload();
    await page.getByRole("button", { name: "orders", exact: true }).click();
    await status.waitFor();
    assert.equal(await sizes.inputValue(), "25");
    const pagePreferences = await page.evaluate(() => Object.keys(localStorage).filter(key => key.startsWith("datastratum.grid-page.v1:")));
    assert.equal(pagePreferences.length, 1);
    assert.match(pagePreferences[0], /^datastratum\.grid-page\.v1:[a-z\d]+\.[a-z\d]+$/);
    await page.getByRole("button", { name: "Edit row", exact: true }).click();
    let dialog = page.getByRole("dialog", { name: "Edit row" });
    await dialog.getByRole("button", { name: "Cancel" }).click();
    const cellValue = page.getByRole("textbox", { name: "Value for status" });
    const writes = () => page.evaluate(() => window.tableCalls.filter(call => call.command === "table_stage" || call.command === "table_apply"));
    await status.dblclick();
    await cellValue.fill("preview only");
    await cellValue.press("Enter");
    await cellValue.press("Tab");
    await page.getByRole("button", { name: "order_summary", exact: true }).click();
    await page.getByRole("tab", { name: "public.orders", exact: true }).click();
    assert.equal(await cellValue.inputValue(), "preview only\n");
    await cellValue.press("Escape");
    await cellValue.waitFor({ state: "hidden" });
    assert.equal((await writes()).length, 0);
    await status.click();
    await page.keyboard.press("F2");
    await cellValue.fill("paid");
    await page.getByRole("tab", { name: "Data", exact: true }).focus();
    await page.keyboard.press("Control+s");
    await cellValue.focus();
    for (const modifiers of [{ shiftKey: true }, { altKey: true }, { metaKey: true }, { repeat: true }, { isComposing: true }]) {
      await cellValue.dispatchEvent("keydown", { key: "Enter", ctrlKey: true, ...modifiers });
    }
    assert.equal((await writes()).length, 0);
    await page.evaluate(() => { window.holdCellStage = true; });
    await cellValue.press("Control+Enter");
    await page.waitForFunction(() => !!window.releaseCellStage);
    await page.getByRole("tab", { name: "public.order_summary", exact: true }).click();
    await page.evaluate(() => { window.holdCellStage = false; window.releaseCellStage(); });
    await page.getByRole("tab", { name: "public.orders", exact: true }).click();
    assert.equal((await writes()).length, 1);
    assert.equal(await cellValue.inputValue(), "paid");
    await cellValue.press("Meta+s");
    async function apply() {
      await page.getByRole("button", { name: "Review changes", exact: true }).click();
      const review = page.getByRole("dialog", { name: "Review staged changes" });
      const values = review.getByRole("table", { name: "Values to save" });
      await values.getByText("status", { exact: true }).waitFor();
      await values.getByText("paid", { exact: true }).waitFor();
      await review.getByText("SQL and parameters", { exact: true }).click();
      await review.getByText(/^UPDATE ONLY/).waitFor();
      await review.getByText("original xmin", { exact: true }).waitFor();
      await review.getByRole("button", { name: "Apply 1 change" }).click();
    }
    await page.getByRole("button", { name: "Resolve conflict" }).click();
    dialog = page.getByRole("dialog", { name: "Resolve changed row" });
    await dialog.getByText("shipped", { exact: true }).waitFor();
    await dialog.getByRole("button", { name: "Rebase draft" }).click();
    await apply();
    await page.getByRole("button", { name: "Verify on fresh session" }).click();
    dialog = page.getByRole("dialog", { name: "Verify current rows" });
    await dialog.getByText("fresh-verifier", { exact: true }).waitFor();
    await dialog.getByText("The original commit outcome remains unknown.").waitFor();
    await dialog.getByRole("button", { name: "Archive checked batch" }).click();
    const calls = await page.evaluate(() => window.tableCalls);
    assert.deepEqual(
      calls.filter(c => c.command === "table_apply").map(c => c.args.reviewId),
      ["review-1", "review-2"]
    );
    // Save cell stages one change bound to the captured row handle and draft version. The
    // native draft keeps the original values and the review guards on the original key and xmin.
    const cellStage = calls.find(c => c.command === "table_stage").args;
    assert.deepEqual([cellStage.version, cellStage.edit], [0, { kind: "update", rowId: "original-row", fields: [{ column: 2, value: "paid" }] }]);
    assert.ok(calls.findIndex(c => c.command === "table_review") > calls.findIndex(c => c.command === "table_stage"));
    assert.ok(calls.filter(c => c.command === "table_receipt").length >= 2);
    await page.getByRole("button", { name: "order_summary", exact: true }).click();
    await grid.waitFor();
    await page.getByText("This view is read-only.", { exact: false }).first().waitFor();
    assert.equal(await page.getByRole("button", { name: "Edit row", exact: true }).isEnabled(), false);
    await grid.getByText("field_0/0", { exact: true }).waitFor();
    assert.equal(await column("field_0").getAttribute("aria-colindex"), "2");
    assert.ok((await grid.getByRole("row").count()) < 40);
    assert.ok((await grid.getByRole("columnheader").count()) < 30);
    await page.getByText("Best-effort paging", { exact: true }).waitFor();
    // Paging by position offers no Last and no page number, even after a count.
    const viewPager = page.getByRole("group", { name: "Table pagination", exact: true });
    const noJumps = async () => {
      assert.equal(await viewPager.getByRole("button", { name: "Last row page", exact: true }).count(), 0);
      assert.equal(await viewPager.getByRole("textbox", { name: "Page number", exact: true }).count(), 0);
    };
    await noJumps();
    await viewPager.getByRole("button", { name: "Count matching rows", exact: true }).click();
    await viewPager.getByText("1–100 of 200", { exact: true }).waitFor();
    await noJumps();
    assert.equal(await sizes.inputValue(), "100");
    await page.getByRole("button", { name: "Next row page", exact: true }).click();
    await grid.getByText("field_0/100", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Next row page", exact: true }).isEnabled(), false);
    await page.getByRole("button", { name: "Previous row page", exact: true }).click();
    await grid.getByText("field_0/0", { exact: true }).waitFor();
    await page.getByRole("button", { name: "Next row page", exact: true }).click();
    await grid.getByText("field_0/100", { exact: true }).waitFor();
    await sizes.selectOption("50");
    await grid.getByText("field_0/0", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Previous row page", exact: true }).isEnabled(), false);
    const resized = await page.evaluate(() => window.tableCalls.filter(call => call.command === "table_page").at(-1).args);
    assert.equal(resized.after, null);
    assert.equal(resized.query.limit, 50);
    for (const width of [760, 390]) {
      await page.setViewportSize({ width, height: 500 });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.evaluate(() => sessionStorage.setItem("test-production", "true"));
    await page.reload();
    await page.getByRole("button", { name: "orders", exact: true }).click();
    await status.dblclick();
    await cellValue.fill("paid");
    await page.evaluate(() => { window.wrongReviewField = true; });
    const saveCell = page.getByRole("button", { name: "Review cell change", exact: true });
    await saveCell.click();
    await page.getByText("The native review does not match the requested cell.", { exact: true }).waitFor();
    assert.equal((await writes()).length, 1);
    await page.evaluate(() => { window.wrongReviewField = false; });
    await saveCell.click();
    const productionReview = page.getByRole("dialog", { name: "Review staged changes" });
    await productionReview.getByText(/Production ·/).waitFor();
    assert.equal((await writes()).length, 1);
    await productionReview.getByRole("button", { name: "Back to data" }).click();
    assert.equal(await cellValue.inputValue(), "paid");
    await saveCell.click();
    await productionReview.getByRole("button", { name: "Apply 1 change" }).click();
    await page.getByText("Saved 1 row.", { exact: true }).waitFor();
    await grid.getByText("paid", { exact: true }).waitFor();
    assert.equal((await writes()).length, 2);
    assert.equal(await page.getByRole("region", { name: "Staged changes" }).count(), 0);
    // Control and bidi characters in a value are shown escaped in the review, as catalog views do.
    await grid.getByText("paid", { exact: true }).dblclick();
    await cellValue.fill("pa\u202Eid");
    await saveCell.click();
    await productionReview.getByText(/Production ·/).waitFor();
    await productionReview.getByRole("table", { name: "Values to save" }).getByText('"pa\\u{202E}id"', { exact: true }).waitFor();
    assert.equal(await productionReview.evaluate(node => /\u202E/.test(node.textContent)), false);
    await productionReview.getByRole("button", { name: "Back to data" }).click();
  } finally {
    await page.close();
  }
  await verifyLargeTable(browser, origin, watch);
}

// A 50-million-row keyed table: the estimate, Last and Previous without a count, Go to a
// key value, and a slow read that offers Keep waiting and Cancel.
async function verifyLargeTable(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.clock.install();
  await page.addInitScript(() => {
    window.isTauri = true;
    const target = { connectionId: "connection", connectionRevision: 3, sessionId: "catalog", connectionName: "Development",
      environment: "Development", database: "commerce", schema: "public", host: "127.0.0.1", port: 15432,
      engine: "PostgreSQL 16", transaction: "Idle" };
    const column = (number, name, nativeType) => ({ number, name, nativeType, comparable: true, nullable: number !== 1,
      hasDefault: false, generated: false, identity: false, insertable: true, updatable: true });
    const table = { tabId: "events-session", connectionId: "connection", connectionRevision: 3, schema: "public", name: "events",
      kind: "table", role: "fixture_reader", columns: [column(1, "id", "bigint"), column(2, "label", "text")], keyColumns: [1],
      foreignKeys: [], canInsert: false, canUpdate: false, canDelete: false, readOnlyReason: "Read-only fixture." };
    const rows = (from, count) => Array.from({ length: count }, (_, i) => ({ rowId: "r" + (from + i), hasEditIdentity: false,
      values: [{ kind: "int64", value: String(from + i) }, { kind: "text", value: "label-" + (from + i) }] }));
    const total = 50_000_000;
    window.largeCalls = [];
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args) {
        window.largeCalls.push({ command, args });
        if (command === "workbench_context") return { state: "connected", target };
        if (command === "profiles_list" || command === "export_list") return [];
        if (command === "shell_ready" || command === "table_close") return;
        if (command === "schema_objects")
          return { context: { connectionId: "connection", connectionRevision: 3, sessionId: "catalog", operationId: "catalog-read" },
            schema: "public", nextAfter: null, objects: [{ kind: "BASE TABLE", name: "events" }] };
        if (command === "table_open") return table;
        if (command === "table_draft") return { version: 0, changes: [] };
        if (command === "table_cancel") {
          window.rejectHeld?.({ kind: "read_failed", message: "The read was cancelled on the server. The rows shown are unchanged." });
          return;
        }
        if (command === "table_page") {
          const limit = args.query.limit;
          if (window.holdNextRead) {
            window.holdNextRead = false;
            return new Promise((_, reject) => { window.rejectHeld = reject; });
          }
          const page = (from, extra) => ({ rows: rows(from, Math.min(limit, total - from + 1)), hasMore: from + limit <= total,
            nextCursor: from + limit <= total ? "after-" + (from + limit - 1) : null,
            previousCursor: from > 1 ? "before-" + from : undefined, atStart: from === 1, paging: "key", ...extra });
          if (args.last) return { ...page(total - limit + 1), hasMore: false, nextCursor: null };
          if (args.key != null) return /^\d+$/.test(args.key) && Number(args.key) <= total ? page(Number(args.key))
            : { rows: [], hasMore: false, nextCursor: null, atStart: false, paging: "key" };
          if (args.seek != null) return page(args.seek + 1);
          if (args.before && window.splitBefore) {
            // A backward read cut by the page byte limit: only the rows nearest the cursor.
            const end = Number(args.before.slice(7)) - 1, count = window.splitBefore;
            window.splitBefore = 0;
            return { ...page(end - count + 1), rows: rows(end - count + 1, count) };
          }
          if (args.before) return page(Math.max(1, Number(args.before.slice(7)) - limit));
          if (args.after) return page(Number(args.after.slice(6)) + 1);
          return page(1, { estimate: String(total) });
        }
        throw Error("unexpected fixture operation " + command);
      },
    };
  });
  try {
    await page.goto(origin);
    await page.getByRole("button", { name: "events", exact: true }).click();
    const pager = page.getByRole("group", { name: "Table pagination", exact: true });
    const button = name => pager.getByRole("button", { name, exact: true });
    const grid = page.getByRole("grid", { name: "Table data" });
    await grid.getByText("label-1", { exact: true }).waitFor();
    await pager.getByText("about 50,000,000 rows", { exact: true }).waitFor();
    // A large estimate does not start a count.
    assert.equal(await page.evaluate(() => window.largeCalls.filter(call => call.command === "table_page" && call.args.count).length), 0);
    await button("Last row page").click();
    await grid.getByText("label-49999901", { exact: true }).waitFor();
    await pager.getByText("Last 100 rows", { exact: true }).waitFor();
    assert.equal(await pager.getByRole("textbox", { name: "Page number", exact: true }).inputValue(), "");
    assert.equal(await button("Next row page").isDisabled(), true);
    assert.equal(await button("Last row page").isDisabled(), true);
    await button("Previous row page").click();
    await grid.getByText("label-49999801", { exact: true }).waitFor();
    const calls = await page.evaluate(() => window.largeCalls.filter(call => call.command === "table_page").map(call => call.args));
    assert.equal(calls.at(-2).last, true);
    assert.equal(calls.at(-1).before, "before-49999901");
    assert.equal(calls.at(-1).count, undefined);
    await button("Next row page").click();
    await grid.getByText("label-49999901", { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.largeCalls.filter(call => call.command === "table_page").at(-1).args.after), "after-49999900");
    // Go to a key value. The text is sent as typed.
    const key = pager.getByRole("textbox", { name: "Go to id", exact: true });
    await key.fill("4000000");
    await key.press("Enter");
    await grid.getByText("label-4000000", { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.largeCalls.filter(call => call.command === "table_page").at(-1).args.key), "4000000");
    await button("Previous row page").click();
    await grid.getByText("label-3999900", { exact: true }).waitFor();
    await key.fill("90000000");
    await key.press("Enter");
    await pager.getByRole("alert").getByText("No row matches that key value with the current filters.").waitFor();
    await grid.getByText("label-3999900", { exact: true }).waitFor();
    // A typed page number far past 500,000 rows is sent as one page read.
    const number = pager.getByRole("textbox", { name: "Page number", exact: true });
    await number.fill("250000");
    await number.press("Enter");
    await grid.getByText("label-24999901", { exact: true }).waitFor();
    assert.equal(await page.evaluate(() => window.largeCalls.filter(call => call.command === "table_page").at(-1).args.seek), 24_999_900);
    // A slow read: Keep waiting, then Cancel keeps the rows shown and the tab usable.
    await page.evaluate(() => { window.holdNextRead = true; });
    await button("First row page").click();
    // The prompt appears after 5 seconds, as on every engine.
    await page.clock.fastForward(4_000);
    assert.equal(await button("Keep waiting").count(), 0);
    await page.clock.fastForward(2_000);
    await pager.getByRole("timer").getByText(/^Reading rows… [56] s$/).waitFor();
    await button("Keep waiting").click();
    assert.equal(await button("Keep waiting").count(), 0);
    await button("Cancel").click();
    await page.getByText("Read cancelled. The rows shown are from before it.", { exact: true }).waitFor();
    await grid.getByText("label-24999901", { exact: true }).waitFor();
    assert.equal(await pager.getByRole("timer").count(), 0);
    assert.ok(await page.evaluate(() => window.largeCalls.some(call => call.command === "table_cancel")));
    await button("First row page").click();
    await grid.getByText("label-1", { exact: true }).waitFor();
    // A Previous cut by the byte limit starts where its rows start, not a full page back.
    await button("Next row page").click();
    await grid.getByText("label-101", { exact: true }).waitFor();
    await button("Next row page").click();
    await grid.getByText("label-201", { exact: true }).waitFor();
    await pager.getByText("201–300", { exact: true }).waitFor();
    await page.evaluate(() => { window.splitBefore = 40; });
    await button("Previous row page").click();
    await grid.getByText("label-161", { exact: true }).waitFor();
    await pager.getByText("161–200", { exact: true }).waitFor();
  } finally {
    await page.close();
  }
}
