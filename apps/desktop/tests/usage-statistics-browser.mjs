import assert from "node:assert/strict";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";

// Stands in for the host's usage statistics commands. The decision lives in sessionStorage
// so a reload sees what the host would remember; every call is recorded.
function usageHost(start) {
  const key = "usage-host";
  const saved = JSON.parse(sessionStorage.getItem(key) ?? "null") ?? { ...start, calls: [] };
  const save = () => sessionStorage.setItem(key, JSON.stringify(saved));
  const sent = [
    { event: "app_started", properties: { app_version: "0.1.0", os: "macos", os_major_version: 15, arch: "aarch64" } },
    { event: "connection_opened", properties: { engine: "postgresql", server_major_version: null } },
  ];
  window.usageHost = saved;
  window.__pageHost.usage = (command, args) => {
    saved.calls.push({ command, args: args ?? null });
    save();
    const view = () => ({ available: saved.available, decision: saved.decision, ask: saved.available && saved.decision === "undecided" && saved.ask });
    if (command === "usage_statistics_state") return view();
    if (command === "usage_statistics_decide") {
      saved.decision = args.share ? "on" : "off";
      save();
      return view();
    }
    if (command === "usage_statistics_sent") return saved.decision === "on" ? { sent, waiting: 1 } : { sent: [], waiting: 0 };
    if (command === "usage_statistics_open_docs") return null;
    throw new Error("unexpected " + command);
  };
}

async function open(browser, origin, watch, start, options = {}) {
  const context = await browser.newContext({ viewport: { width: 1240, height: 800 }, colorScheme: options.scheme ?? "light" });
  const page = await context.newPage();
  watch(page);
  await page.addInitScript({ content: "(" + installSqlFixture.toString() + ")();" });
  await page.addInitScript(usageHost, start);
  await page.goto(origin);
  return { context, page };
}

const calls = (page, command) => page.evaluate(command => window.usageHost.calls.filter(call => call.command === command), command);

export async function verifyUsageStatistics(browser, origin, watch) {
  const undecided = { available: true, decision: "undecided", ask: true };

  // First launch, keep sharing on: nothing is decided until Continue.
  {
    const { context, page } = await open(browser, origin, watch, undecided);
    try {
      const dialog = page.getByRole("dialog", { name: "Usage statistics" });
      await dialog.waitFor();
      // Continue takes the focus when the question opens.
      assert(await dialog.getByRole("button", { name: "Continue" }).evaluate(el => el === document.activeElement));
      await dialog.getByText("DataStratum shares anonymous usage statistics so we can see which engines and features matter. You can turn this off now, or later under Privacy.").waitFor();
      const sentList = dialog.getByRole("region", { name: "Sent", exact: true });
      const neverList = dialog.getByRole("region", { name: "Never sent" });
      assert.deepEqual(await sentList.getByRole("listitem").allTextContents(), ["App version and operating system", "Database engine and major version", "Which features are opened", "Operation size and time, in ranges", "Error codes"]);
      assert.deepEqual(await neverList.getByRole("listitem").allTextContents(), ["SQL or query text", "Server, database, table or column names", "Hosts, user names, file paths", "Row data or error messages", "Any ID for you or this computer"]);
      const share = dialog.getByRole("switch", { name: "Share anonymous usage statistics" });
      assert(await share.isChecked());
      await dialog.getByText("Nothing is sent until you choose Continue.").waitFor();
      // Side by side at the default width.
      const [a, b] = [await sentList.boundingBox(), await neverList.boundingBox()];
      assert(Math.abs(a.y - b.y) < 2 && b.x > a.x + a.width - 1);
      await dialog.getByRole("button", { name: "See exactly what is sent" }).click();
      assert.equal((await calls(page, "usage_statistics_open_docs")).length, 1);
      assert.equal((await calls(page, "usage_statistics_decide")).length, 0);
      // Keyboard: Tab reaches the switch, and Space toggles it.
      await dialog.getByRole("button", { name: "See exactly what is sent" }).focus();
      await page.keyboard.press("Shift+Tab");
      assert(await share.evaluate(el => el === document.activeElement));
      await page.keyboard.press("Space");
      assert(!(await share.isChecked()));
      await page.keyboard.press("Space");
      assert(await share.isChecked());
      await dialog.getByRole("button", { name: "Continue" }).click();
      await dialog.waitFor({ state: "detached" });
      assert.deepEqual((await calls(page, "usage_statistics_decide")).map(call => call.args), [{ share: true }]);

      // Privacy: the same switch, the status and what this launch sent, read from the host.
      await page.getByRole("button", { name: "Privacy", exact: true }).click();
      const privacy = page.getByRole("dialog", { name: "Privacy" });
      await privacy.getByText("On. Sent to PostHog in the United States, with no IP address or location kept.").waitFor();
      const listed = privacy.getByRole("region", { name: "Sent in this launch" }).getByRole("listitem");
      assert.equal(await listed.count(), 2);
      assert.match(await listed.nth(0).textContent(), /^app_startedapp_version: 0\.1\.0, os: macos, os_major_version: 15, arch: aarch64$/);
      assert.match(await listed.nth(1).textContent(), /connection_opened.*engine: postgresql, server_major_version: unknown/);
      await privacy.getByText("1 event is waiting to be sent.").waitFor();
      await privacy.getByRole("button", { name: "Read what DataStratum collects" }).click();
      assert.equal((await calls(page, "usage_statistics_open_docs")).length, 2);
      const privacySwitch = privacy.getByRole("switch", { name: "Share anonymous usage statistics" });
      assert(await privacySwitch.isChecked());
      await privacySwitch.uncheck();
      await privacy.getByText("Off. DataStratum makes no connection to PostHog. Anything not yet sent was discarded.").waitFor();
      await privacy.getByText("Nothing has been sent in this launch.").waitFor();
      assert.deepEqual((await calls(page, "usage_statistics_decide")).map(call => call.args), [{ share: true }, { share: false }]);
      await privacy.getByRole("button", { name: "Done" }).click();
      await privacy.waitFor({ state: "detached" });
      // Decided: a reload does not ask again.
      await page.reload();
      await page.getByRole("button", { name: "Privacy", exact: true }).waitFor();
      await page.waitForFunction(() => window.usageHost.calls.filter(call => call.command === "usage_statistics_state").length >= 3);
      assert.equal(await page.getByRole("dialog", { name: "Usage statistics" }).count(), 0);
    } finally {
      await context.close();
    }
  }

  // First launch, switched off, in the dark theme.
  {
    const { context, page } = await open(browser, origin, watch, undecided, { scheme: "dark" });
    try {
      const dialog = page.getByRole("dialog", { name: "Usage statistics" });
      await dialog.getByRole("switch", { name: "Share anonymous usage statistics" }).uncheck();
      await dialog.getByRole("button", { name: "Continue" }).click();
      await dialog.waitFor({ state: "detached" });
      assert.deepEqual((await calls(page, "usage_statistics_decide")).map(call => call.args), [{ share: false }]);
      await page.getByRole("button", { name: "Privacy", exact: true }).click();
      const privacy = page.getByRole("dialog", { name: "Privacy" });
      await privacy.getByText("Off. DataStratum makes no connection to PostHog. Anything not yet sent was discarded.").waitFor();
      assert(!(await privacy.getByRole("switch").isChecked()));
      // Off sends nothing, so the page never asks for a list it would show as empty anyway.
      await privacy.getByText("Nothing has been sent in this launch.").waitFor();
    } finally {
      await context.close();
    }
  }

  // Closing the question any other way leaves it undecided; it returns at the next start.
  {
    const { context, page } = await open(browser, origin, watch, undecided);
    try {
      const dialog = page.getByRole("dialog", { name: "Usage statistics" });
      await dialog.waitFor();
      await page.keyboard.press("Escape");
      await dialog.waitFor({ state: "detached" });
      assert.equal((await calls(page, "usage_statistics_decide")).length, 0);
      await page.getByRole("button", { name: "Privacy", exact: true }).click();
      await page.getByRole("dialog", { name: "Privacy" }).getByText(/^Not decided\. Nothing is sent/).waitFor();
      await page.getByRole("dialog", { name: "Privacy" }).getByRole("button", { name: "Done" }).click();
      await page.reload();
      await page.getByRole("dialog", { name: "Usage statistics" }).waitFor();
      await page.getByRole("dialog", { name: "Usage statistics" }).getByRole("button", { name: "Close dialog" }).click();
      assert.equal((await calls(page, "usage_statistics_decide")).length, 0);
    } finally {
      await context.close();
    }
  }

  // Another window was asked first: this one does not show the question.
  {
    const { context, page } = await open(browser, origin, watch, { ...undecided, ask: false });
    try {
      await page.waitForFunction(() => window.usageHost.calls.some(call => call.command === "usage_statistics_state"));
      await page.getByRole("button", { name: "Privacy", exact: true }).waitFor();
      assert.equal(await page.getByRole("dialog", { name: "Usage statistics" }).count(), 0);
    } finally {
      await context.close();
    }
  }

  // A build without a key: no question, and Privacy says so with no switch. This is the
  // answer every other suite gets from the shared page host.
  {
    const context = await browser.newContext({ viewport: { width: 1240, height: 800 } });
    const page = await context.newPage();
    watch(page);
    try {
      await page.addInitScript({ content: "(" + installSqlFixture.toString() + ")();" });
      await page.goto(origin);
      await page.getByRole("button", { name: "Privacy", exact: true }).click();
      const privacy = page.getByRole("dialog", { name: "Privacy" });
      await privacy.getByText("This build does not share usage statistics.").waitFor();
      assert.equal(await privacy.getByRole("switch").count(), 0);
      assert.equal(await page.getByRole("dialog", { name: "Usage statistics" }).count(), 0);
    } finally {
      await context.close();
    }
  }
  console.log("Usage statistics passed the first-launch question (on, off, dismissed, one window), the Privacy switch, status and sent list, and an inert build.");
}
