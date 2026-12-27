import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {installSqlFixture} from "../scripts/sql-workspace-browser.mjs";

// The catalog the host returns, read from the documentation table that a Rust test keeps
// equal to the Rust list, so the stand-in cannot drift from what the host would answer.
function documentedCatalog() {
  const page = readFileSync(new URL("../../../docs/usage-statistics.md", import.meta.url), "utf8").replace(/\r\n/g, "\n");
  const table = page.slice(page.indexOf("<!-- usage-catalog:start -->"), page.indexOf("<!-- usage-catalog:end -->"));
  const rows = table.split("\n").filter(line => line.startsWith("| `")).map(line => {
    const [event, property, allowed] = line.slice(2, -2).split(" | ");
    const values = allowed.startsWith("`") ? allowed.split(", ").map(value => value.slice(1, -1)) : [];
    return { event: event.slice(1, -1), property: property.slice(1, -1), values, description: values.length ? null : allowed };
  });
  assert(rows.length > 15);
  return { rows, address: "https://github.com/maikelohcfg/datastratum/blob/main/docs/usage-statistics.md" };
}

// Stands in for the host's usage statistics commands. The decision lives in sessionStorage
// so a reload sees what the host would remember; every call is recorded.
export function usageHost(start) {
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
    // The ID follows the decision as the host's does: made on On, deleted on Off.
    const view = () => ({ available: saved.available, decision: saved.decision, ask: saved.available && saved.decision === "undecided" && saved.ask, installationId: saved.id ?? null });
    if (command === "usage_statistics_state") return view();
    if (command === "usage_statistics_decide") {
      if (args.share && saved.decision !== "on") saved.id = crypto.randomUUID();
      if (!args.share) saved.id = null;
      saved.decision = args.share ? "on" : "off";
      save();
      return view();
    }
    if (command === "usage_statistics_reset") {
      if (saved.decision === "on") saved.id = crypto.randomUUID();
      save();
      return view();
    }
    if (command === "usage_statistics_sent") return saved.decision === "on" ? { sent, waiting: 1 } : { sent: [], waiting: 0 };
    if (command === "usage_statistics_catalog") return saved.catalog;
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

// The catalog view: every event, property and value, and the address as plain text.
async function verifyCatalog(page, dialog, link, catalog) {
  const opener = dialog.getByRole("button", { name: link });
  await opener.click();
  const view = dialog.getByRole("region", { name: "Exactly what is sent" });
  await view.waitFor();
  const back = dialog.getByRole("button", { name: "Back" });
  assert(await back.evaluate(el => el === document.activeElement), "Back takes the focus");
  const events = [...new Set(catalog.rows.map(row => row.event))];
  assert.deepEqual(await view.getByRole("heading", { level: 4 }).allTextContents(), events);
  for (const row of catalog.rows) {
    const shown = (await view.getByRole("region", { name: row.event }).locator("dl > div").filter({ has: page.locator("dt", { hasText: new RegExp("^" + row.property + "$") }) }).locator("dd").textContent());
    assert.equal(shown, row.description ?? row.values.join(""), row.event + "." + row.property);
  }
  // The view says what PostHog does with the IP address and how long events are kept.
  await view.getByText("PostHog receives your IP address with each request, uses it only to work out the country and does not store it. Events are kept for 1 year.").waitFor({ timeout: 2000 });
  const address = view.getByText(catalog.address, { exact: true });
  assert.equal(await address.evaluate(el => el.tagName), "SPAN", "the address is text, not a link");
  assert.equal(await view.getByRole("link").count(), 0);
  // The list scrolls by keyboard, and Back returns to where it was opened.
  assert.equal(await view.getByRole("group", { name: "Events and allowed values" }).getAttribute("tabindex"), "0");
  await back.click();
  await view.waitFor({ state: "detached" });
  assert(await opener.evaluate(el => el === document.activeElement), "focus returns to " + link);
}

const calls = (page, command) => page.evaluate(command => window.usageHost.calls.filter(call => call.command === command), command);

export async function verifyUsageStatistics(browser, origin, watch) {
  const catalog = documentedCatalog();
  const undecided = { available: true, decision: "undecided", ask: true, catalog };

  // First launch, keep sharing on: nothing is decided until Continue.
  {
    const { context, page } = await open(browser, origin, watch, undecided);
    try {
      const dialog = page.getByRole("dialog", { name: "Usage statistics" });
      await dialog.waitFor();
      // Continue takes the focus when the question opens.
      assert(await dialog.getByRole("button", { name: "Continue" }).evaluate(el => el === document.activeElement));
      await dialog.getByText("DataStratum shares usage statistics so we can see which engines and features matter. They carry a random ID, not your name or your data. You can turn this off now, or later under Privacy.").waitFor();
      assert.equal(await page.getByText(/anonymous/i).count(), 0, "a stable ID is not anonymous");
      const sentList = dialog.getByRole("region", { name: "Sent", exact: true });
      const neverList = dialog.getByRole("region", { name: "Never sent" });
      assert.deepEqual(await sentList.getByRole("listitem").allTextContents(), ["A random ID for this installation, which you can reset", "App version and operating system", "Country, worked out by PostHog from your connection", "Database engine and major version", "Which features are opened", "Operation size and time, in ranges", "Error classes"]);
      assert.deepEqual(await neverList.getByRole("listitem").allTextContents(), ["SQL or query text", "Server, database, table or column names", "Hosts, user names, file paths", "Row data or error messages", "Your name, email, or any ID taken from this computer"]);
      const share = dialog.getByRole("switch", { name: "Share usage statistics" });
      assert(await share.isChecked());
      await dialog.getByText("Nothing is sent until you choose Continue.").waitFor();
      // Side by side at the default width.
      const [a, b] = [await sentList.boundingBox(), await neverList.boundingBox()];
      assert(Math.abs(a.y - b.y) < 2 && b.x > a.x + a.width - 1);
      await verifyCatalog(page, dialog, "See exactly what is sent", catalog);
      assert.equal((await calls(page, "usage_statistics_catalog")).length, 1);
      assert.equal((await calls(page, "usage_statistics_decide")).length, 0);
      // The question is as it was, switch included.
      assert(await share.isChecked());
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
      await privacy.getByText("On. Sent to PostHog in the United States under the random ID below. PostHog keeps your country, not your IP address.").waitFor();
      // The ID, in the monospace font, as the host holds it; Reset ID replaces it.
      const idText = privacy.getByLabel("Installation ID");
      const firstId = await page.evaluate(() => window.usageHost.id);
      assert.match(firstId, /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
      assert.equal(await idText.textContent(), firstId);
      assert.equal(await idText.evaluate(el => getComputedStyle(el).fontFamily), await page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--mono").trim()));
      await privacy.getByRole("button", { name: "Reset ID" }).click();
      await page.waitForFunction(old => window.usageHost.id !== old, firstId);
      const resetId = await page.evaluate(() => window.usageHost.id);
      await privacy.getByText(resetId, { exact: true }).waitFor();
      assert.equal((await calls(page, "usage_statistics_reset")).length, 1);
      const listed = privacy.getByRole("region", { name: "Sent in this launch" }).getByRole("listitem");
      assert.equal(await listed.count(), 2);
      assert.match(await listed.nth(0).textContent(), /^app_startedapp_version: 0\.1\.0, os: macos, os_major_version: 15, arch: aarch64$/);
      assert.match(await listed.nth(1).textContent(), /connection_opened.*engine: postgresql, server_major_version: unknown/);
      await privacy.getByText("1 event is waiting to be sent.").waitFor();
      await verifyCatalog(page, privacy, "Read what DataStratum collects", catalog);
      await privacy.getByRole("region", { name: "Sent in this launch" }).waitFor();
      const privacySwitch = privacy.getByRole("switch", { name: "Share usage statistics" });
      assert(await privacySwitch.isChecked());
      await privacySwitch.uncheck();
      await privacy.getByText("Off. DataStratum makes no further connection to PostHog. The ID was deleted from this computer and events still waiting were discarded.").waitFor();
      await privacy.getByText("Nothing has been sent in this launch.").waitFor();
      assert.equal(await privacy.getByLabel("Installation ID").count(), 0, "no ID while off");
      assert.equal(await privacy.getByRole("button", { name: "Reset ID" }).count(), 0);
      assert.equal(await page.evaluate(() => window.usageHost.id), null);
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
      await dialog.getByRole("switch", { name: "Share usage statistics" }).uncheck();
      await dialog.getByRole("button", { name: "Continue" }).click();
      await dialog.waitFor({ state: "detached" });
      assert.deepEqual((await calls(page, "usage_statistics_decide")).map(call => call.args), [{ share: false }]);
      await page.getByRole("button", { name: "Privacy", exact: true }).click();
      const privacy = page.getByRole("dialog", { name: "Privacy" });
      await privacy.getByText("Off. DataStratum makes no further connection to PostHog. The ID was deleted from this computer and events still waiting were discarded.").waitFor();
      assert(!(await privacy.getByRole("switch").isChecked()));
      assert.equal(await privacy.getByLabel("Installation ID").count(), 0);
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
      assert.equal(await page.getByRole("dialog", { name: "Privacy" }).getByLabel("Installation ID").count(), 0, "no ID while undecided");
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
      assert.equal(await privacy.getByRole("button", { name: "Read what DataStratum collects" }).count(), 0);
      assert.equal(await page.getByRole("dialog", { name: "Usage statistics" }).count(), 0);
    } finally {
      await context.close();
    }
  }
  console.log("Usage statistics passed the first-launch question (on, off, dismissed, one window), the Privacy switch, status, installation ID, Reset ID and sent list, the catalog of every event and value, and an inert build.");
}
