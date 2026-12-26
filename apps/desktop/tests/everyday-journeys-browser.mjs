import assert from "node:assert/strict";
import { multiHost } from "./multi-connection-browser.mjs";
import { checkSqlRoom } from "./sql-room.mjs";

export async function verifyEverydayJourneys(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 900, height: 650 } });
  watch(page);
  const button = (parent, name) => parent.getByRole("button", { name, exact: true });
  const dialog = name => page.getByRole("dialog", { name, exact: true });
  const rail = page.getByRole("navigation", { name: "Workbench areas" });
  const home = page.getByRole("region", { name: "Connected Home" });
  const tree = page.getByRole("complementary", { name: "Explorer" });
  const strip = page.getByRole("tablist", { name: "Workspace documents" });
  const server = name => tree.getByRole("list", { name: "Connections", exact: true }).locator(":scope > li")
    .filter({ has: page.getByRole("button", { name: new RegExp("^" + name) }) });
  const tab = name => strip.getByRole("tab", { name, selected: true });
  const calls = cmd => page.evaluate(cmd => window.host.calls.filter(c => c.cmd === cmd), cmd);
  const commands = dialog("Command palette");
  const search = commands.getByLabel("Search commands", { exact: true });
  const finder = dialog("Find data");
  const filter = finder.getByLabel("Search loaded objects");
  const switcher = dialog("Switch tabs");
  try {
    await page.addInitScript({ content: "window.hostNavigationFixture = true; (" + multiHost.toString() + ")();" });
    await page.goto(origin);
    await button(home, "Browse tables").waitFor();
    await button(tree, "Find data").click();
    await finder.getByText("No objects loaded yet.").waitFor();
    assert.equal((await calls("table_open")).length, 0);
    await button(finder, "Find a table").click();
    await home.getByRole("searchbox").waitFor();
    await button(home, "Open data for items").waitFor();
    assert.equal((await calls("table_open")).length, 0);
    await button(rail, "Tools").click();
    const tools = dialog("Tools");
    await button(tools, "Backup & restore").waitFor();
    await tools.getByLabel("Search tools").fill("recent statements");
    await button(tools, "Query history").waitFor();
    await page.keyboard.press("Escape");
    assert.equal(await button(rail, "Tools").evaluate(b => b === document.activeElement), true);

    await button(page, "Find a command").click();
    await search.fill("connect");
    assert.equal(await button(commands, "Disconnect").count(), 0);
    await search.fill("export csv");
    await button(commands, "Export…").waitFor();
    await search.fill("new query");
    await search.press("Enter");
    await tab(/query-1\.sql.*Orders dev/).waitFor();
    await checkSqlRoom(page, true);
    const editor = page.getByRole("textbox", { name: "SQL editor query-1.sql" });
    await editor.fill("select 42");
    await button(rail, "Home").click();
    await button(home, "New SQL").click();
    await tab(/query-2\.sql.*Orders dev/).waitFor();
    await button(page, "Switch tabs").click();
    await button(switcher, "query-1.sql").waitFor();
    await switcher.getByLabel("Find an open tab").fill("query-1");
    await page.keyboard.press("Enter");
    await tab(/query-1\.sql.*Orders dev/).waitFor();
    assert.equal(await editor.inputValue(), "select 42");
    assert.equal((await calls("editor_start")).length, 0);

    await button(rail, "Home").click();
    await button(home, "Browse tables").click();
    await button(server("Orders dev"), "items").waitFor();
    const prod = server("Orders prod");
    await prod.getByRole("button", { name: /^Orders prod/ }).click();
    await button(prod, "orders").click();
    const schema = button(prod, "public");
    await schema.waitFor();
    if (await schema.getAttribute("aria-expanded") === "false") await schema.click();
    await button(prod, "items").waitFor();
    const previous = (await calls("schema_objects")).length;
    await button(tree, "Find data").click();
    await filter.fill("items");
    assert.equal(await button(finder, "items").count(), 2);
    for (const scope of ["development", "production"]) {
      assert.equal(await button(finder, "items").filter({ hasText: new RegExp(scope, "i") }).count(), 1);
    }
    await finder.getByText("Production", { exact: true }).waitFor();
    await filter.press("Enter");
    await finder.waitFor();
    assert.equal((await calls("table_open")).length, 0);
    assert.equal((await calls("schema_objects")).length, previous);
    assert.equal(await filter.evaluate(el => document.activeElement === el), true);
    await finder.getByText(/Keep typing to narrow/).waitFor();
    await page.keyboard.type(" dev");
    assert.equal(await filter.inputValue(), "items dev");
    await page.keyboard.press("Enter");
    await tab(/items.*Orders dev/).waitFor();
    await page.waitForFunction(() => window.host.calls.some(c => c.cmd === "table_page"));
    assert.equal((await calls("table_open")).length, 1);
    await page.getByText("No rows on this page.", { exact:true }).waitFor();
    await button(tree, "Find data").click();
    await filter.fill("items");
    await page.keyboard.press("ArrowDown");
    const both = button(finder, "items");
    assert.equal(await both.first().evaluate(el => el === document.activeElement), true);
    if (!/production/i.test(await both.first().innerText())) await page.keyboard.press("ArrowDown");
    assert.match(await page.locator(":focus").innerText(), /production/i);
    await page.keyboard.press("Enter");
    await tab(/items.*Orders prod/).waitFor();
    await button(page, "Switch tabs").click();
    await button(switcher, "items").filter({ hasText: "Production" }).waitFor();
    await page.keyboard.press("Escape");

    // Include rows that have no DOM node in the virtualized tree.
    await button(server("Orders dev"), "reporting").click();
    await button(button(server("Orders dev"), "reporting").locator("../.."), "sales").click();
    await button(server("Orders dev"), "table_000").waitFor();
    await button(tree, "Find data").click();
    await filter.fill("table_");
    await finder.getByText(/First 50/).waitFor();
    await filter.fill("z_item");
    await filter.press("Enter");
    await tab(/z_item.*Orders dev.*reporting/).waitFor();
    await page.setViewportSize({ width: 760, height: 500 });
    await button(page, "Switch tabs").click();
    assert.equal(await switcher.evaluate(d => d.scrollWidth > d.clientWidth || d.offsetHeight > innerHeight), false);
    await switcher.getByLabel("Find an open tab").fill("Orders dev reporting");
    await button(switcher, "z_item").waitFor();
    await page.keyboard.press("Escape");
    await button(rail, "Home").click();
    await button(home, "All connections").click();
    await page.getByRole("region", { name: "Home", exact: true }).waitFor();
    assert.equal((await calls("editor_start")).length, 0);
  } finally {
    await page.close();
  }
}
