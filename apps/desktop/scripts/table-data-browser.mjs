import assert from "node:assert/strict";
import { assertVisibleRows } from "../tests/compact-grid-browser.mjs";

// The real packaged WebKit test checks the PostgreSQL path. This bridge also
// gives the renderer deterministic access to response loss and conflict states.
export async function verifyTableData(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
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
      foreignKeys: [],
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
    assert.equal(await page.getByRole("region", { name: "Staged changes" }).count(), 0);
    await page.setViewportSize({ width: 1440, height: 900 });
    await grid.getByText("68.8100", { exact: true }).click();
    await page.keyboard.press("F2");
    const amount = page.getByRole("textbox", {name:"Value for total", exact:true});
    await amount.fill("oops");
    await page.getByRole("tab", {name:"Structure",exact:true}).click();
    await page.getByRole("tab", {name:"Data",exact:true}).click();
    assert.equal(await amount.inputValue(),"oops");
    await amount.press("Escape");
    await amount.waitFor({state:"hidden"});
    assert.equal(await page.evaluate(() => window.tableCalls.filter(call => call.command === "table_stage").length),0);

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
    await grid.getByRole("checkbox", { name: "Select row 1", exact: true }).check();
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
    assert.equal(calls.find(c => c.command === "table_stage").args.edit.fields[0].column, 2);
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
  } finally {
    await page.close();
  }
}
