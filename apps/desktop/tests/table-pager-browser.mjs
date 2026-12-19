import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { createServer } from "vite";

// Serves the pager alone through Vite's development transform, on loopback only.
const fixturePage = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Pager fixture</title></head>
<body><div id="root"></div><script type="module" src="/tests/table-pager-fixture.tsx"></script></body></html>`;

export async function verifyTablePager(browser, _origin, watch) {
  const root = fileURLToPath(new URL("../", import.meta.url));
  const server = await createServer({
    root, logLevel: "silent", clearScreen: false,
    server: { host: "127.0.0.1", port: 0, strictPort: true, hmr: false, watch: null },
    plugins: [{ name: "pager-fixture-page", configureServer(dev) {
      dev.middlewares.use("/pager.html", async (_request, response) => {
        response.setHeader("Content-Type", "text/html");
        response.end(await dev.transformIndexHtml("/pager.html", fixturePage));
      });
    } }],
  });
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  const page = await browser.newPage({ viewport: { width: 1200, height: 600 } });
  watch(page, origin);
  page.setDefaultTimeout(30000);
  try {
    await page.goto(origin + "/pager.html");
    await page.getByText("Waiting for props").waitFor();
    page.setDefaultTimeout(5000);
    const pager = page.getByRole("group", { name: "Table pagination", exact: true });
    const button = name => pager.getByRole("button", { name, exact: true });
    const calls = () => page.evaluate(() => window.pagerCalls.splice(0));
    const set = config => page.evaluate(config => window.pagerFixture(config), config);
    const status = () => pager.getByRole("status").first().textContent();

    // Without the new props the pager behaves as before: Last needs a count and seeks.
    await set({ rowStart: 0, callbacks: ["first", "seek", "count"], seekLimit: 500000 });
    assert.equal(await status(), "1–100");
    assert.equal(await button("Last row page").isDisabled(), true);
    assert.equal(await button("Last row page").getAttribute("title"), "Count matching rows to enable Last");
    assert.equal(await pager.getByText(/^about/).count(), 0);
    assert.equal(await pager.getByRole("textbox", { name: /^Go to/ }).count(), 0);
    assert.equal(await pager.getByRole("timer").count(), 0);
    await set({ rowStart: 0, total: "250", callbacks: ["first", "seek", "count"], seekLimit: 500000 });
    await button("Last row page").click();
    assert.deepEqual(await calls(), [{ name: "seek", args: [200] }]);

    // An estimate is labelled and never turned into a page count.
    await set({ rowStart: 0, estimate: "50000000", callbacks: ["seek", "count", "last"], seekLimit: 500000 });
    await pager.getByText("about 50,000,000 rows", { exact: true }).waitFor();
    assert.equal(await pager.getByText(/^of /).count(), 0);
    assert.ok(await button("Count matching rows").isVisible());
    // A count replaces the estimate.
    await set({ rowStart: 0, total: "49998812", estimate: "50000000", callbacks: ["seek", "last"] });
    assert.equal(await pager.getByText(/^about/).count(), 0);
    assert.equal(await status(), "1–100 of 49,998,812");
    // Malformed or missing estimates show nothing.
    for (const estimate of ["-1", "", "1e6", null]) {
      await set({ rowStart: 0, estimate, callbacks: ["seek"] });
      assert.equal(await pager.getByText(/^about/).count(), 0, String(estimate));
    }

    // Last reads from the end without a count; the page then has no number.
    await set({ rowStart: 0, estimate: "1", callbacks: ["seek", "last", "first"] });
    await pager.getByText("about 1 row", { exact: true }).waitFor();
    assert.equal(await button("Last row page").getAttribute("title"), null);
    await button("Last row page").click();
    assert.deepEqual(await calls(), [{ name: "last", args: [] }]);
    await set({ page: 7, rowCount: 37, fromEnd: true, canPrevious: true, canNext: false, rowStart: 600, callbacks: ["seek", "last", "first"] });
    assert.equal(await status(), "Last 37 rows");
    assert.equal(await pager.getByRole("textbox", { name: "Page number", exact: true }).inputValue(), "");
    assert.equal(await button("Last row page").isDisabled(), true);
    assert.equal(await button("Next row page").isDisabled(), true);
    await button("Previous row page").click();
    assert.deepEqual(await calls(), [{ name: "previous", args: [] }]);
    // An unknown position that is not the final page keeps Last and shows only the row count.
    await set({ page: 7, rowCount: 100, positionUnknown: true, canPrevious: true, canNext: true, rowStart: 600, callbacks: ["seek", "last", "first"] });
    assert.equal(await status(), "100 rows on this page");
    assert.equal(await pager.getByRole("textbox", { name: "Page number", exact: true }).inputValue(), "");
    assert.equal(await button("Last row page").isDisabled(), false);
    await button("Last row page").click();
    assert.deepEqual(await calls(), [{ name: "last", args: [] }]);
    await set({ page: 7, rowCount: 100, positionUnknown: true, canPrevious: true, canNext: true, callbacks: ["last"] });
    assert.equal(await pager.getByText(/^Page/).count(), 0);
    // Without direct page navigation there is no page label to show.
    await set({ rowCount: 1, fromEnd: true, canPrevious: true, canNext: false, callbacks: ["last"] });
    assert.equal(await status(), "Last 1 row");
    assert.equal(await pager.getByText(/^Page/).count(), 0);
    // An empty page number asks for a number and seeks nothing.
    await set({ page: 7, fromEnd: true, canPrevious: true, canNext: false, callbacks: ["seek", "last"], seekLimit: 500000 });
    await button("Go to page").click();
    await pager.getByRole("alert").getByText("Enter a positive page number.").waitFor();
    assert.deepEqual(await calls(), []);

    // Go to a key value passes the typed text unchanged; the database parses it.
    await set({ rowStart: 0, keyLabel: "id", callbacks: ["seek", "last"] });
    const key = pager.getByRole("textbox", { name: "Go to id", exact: true });
    await button("Go to key value").click();
    await pager.getByRole("alert").getByText("Enter a value for id.").waitFor();
    assert.equal(await key.getAttribute("aria-invalid"), "true");
    assert.equal(await pager.getByRole("textbox", { name: "Page number", exact: true }).getAttribute("aria-invalid"), "false");
    await key.fill(" 4000000 ");
    assert.equal(await pager.getByRole("alert").count(), 0);
    await key.press("Enter");
    assert.deepEqual(await calls(), [{ name: "goToKey", args: [" 4000000 "] }]);
    await set({ rowStart: 0, keyLabel: "id", disabled: true, callbacks: ["seek", "last"] });
    assert.equal(await key.isDisabled(), true);
    assert.equal(await button("Go to key value").isDisabled(), true);

    // A slow read shows elapsed time with Keep waiting and Cancel, even while navigation is disabled.
    const startedAt = await page.evaluate(() => Date.now() - 65000);
    await set({ rowStart: 0, disabled: true, counting: true, slow: { startedAt, keepWaiting: true }, callbacks: ["seek", "count", "cancelCount"] });
    await pager.getByRole("timer").getByText(/^Reading rows… 1 min 0[5-9] s$/).waitFor();
    assert.equal(await button("Cancel count").count(), 0);
    assert.equal(await button("Counting rows…").count(), 0);
    await button("Keep waiting").click();
    await button("Cancel").click();
    assert.deepEqual(await calls(), [{ name: "keepWaiting", args: [] }, { name: "cancelSlow", args: [] }]);
    await set({ rowStart: 0, disabled: true, slow: { startedAt: await page.evaluate(() => Date.now() - 2000), label: "Counting rows" }, callbacks: ["seek"] });
    await pager.getByRole("timer").getByText(/^Counting rows… [2-4] s$/).waitFor();
    assert.equal(await button("Keep waiting").count(), 0);
    await pager.getByRole("timer").getByText(/^Counting rows… [3-6] s$/).waitFor();
    // Focus on a slow-read control returns to the page number when the read ends.
    await button("Cancel").focus();
    await set({ rowStart: 0, callbacks: ["seek"] });
    assert.ok(await pager.getByRole("textbox", { name: "Page number", exact: true }).evaluate(node => node === document.activeElement));

    // Every control fits a narrow window.
    await set({ rowStart: 0, estimate: "50000000", keyLabel: "order_id", callbacks: ["first", "seek", "count", "last"],
      slow: { startedAt, keepWaiting: true } });
    for (const width of [760, 390]) {
      await page.setViewportSize({ width, height: 600 });
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth), String(width));
    }
  } finally {
    await page.close();
    await server.close();
  }
}
