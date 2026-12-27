import assert from "node:assert/strict";
import topics from "../src/help-topics.json" with { type: "json" };
import { journeys } from "../scripts/docs-journeys.mjs";

// Test the real F1 handler, nested dialogs and command palette. The mock only
// records a launch request. No external browser or live server is involved.
export async function verifyContextHelp(browser, origin, watch) {
  for (const [scene, expected] of [
    ["home", "home"], ["connection-test", "sqlserver"], ["ssh", "security"], ["first-launch", "privacy"],
    ["postgresql", "tables"], ["mysql", "mysql"], ["mariadb", "mysqlTable"], ["sql-server", "sqlserver"],
    ["mongodb-edit", "editDocument"], ["redis-add", "keys"], ["hash", "hash"], ["sqlite-open", "sqlite"],
    ["duckdb", "duckdb"], ["parquet", "duckTable"], ["export", "exportTable"], ["activity", "activity"],
    ["recovery", "recovery"], ["parameters", "parameters"], ["estimate", "estimate"],
    ["connection-error", "connectionError"], ["file-error", "fileHelp"], ["tsql", "tsql"],
    ["saved-profiles", "connections"], ["appearance", "appearance"], ["assistant-access", "clients"],
  ]) {
    const page = await browser.newPage({ viewport: { width: 1360, height: 830 } });
    watch(page);
    const button = name => page.getByRole("button", { name, exact: true });
    const guide = page.getByRole("dialog", { name: "Workbench guide" });
    const select = guide.getByLabel("Help topic");
    const opened = () => page.evaluate(() => window.guideCalls);
    try {
      await journeys[scene](page, button, origin);
      await page.evaluate(() => {
        const host = window.__TAURI_INTERNALS__;
        const invoke = host.invoke;
        window.guideCalls = [];
        host.invoke = async (command, args, options) => {
          if (command !== "open_user_guide") return invoke(command, args, options);
          window.guideCalls.push(args);
          if (args.topic === "recovery") throw new Error("Synthetic browser unavailable");
        };
        window.previousControl = document.activeElement;
      });
      if (scene === "home") await button("Help").click();
      else await page.keyboard.press("F1");
      await guide.waitFor();
      assert.equal(await select.inputValue(), expected, scene);
      assert.ok(await select.evaluate(el => el === document.activeElement), scene);
      assert.ok((await guide.locator("code").innerText()).endsWith("/" + topics[expected].path), scene);
      await page.keyboard.press("F1");
      assert.equal(await guide.count(), 1);
      assert.deepEqual(await opened(), []);
      if (scene === "home") {
        for (const [width, height] of [[1440, 900], [760, 500], [390, 640], [320, 560]]) {
          await page.setViewportSize({ width, height });
          assert.ok(await guide.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.offsetHeight <= innerHeight), String(width));
          assert.ok(await button("Open guide in browser").evaluate(el => {
            const rect = el.getBoundingClientRect();
            return rect.left >= 0 && rect.top >= 0 && rect.right <= innerWidth && rect.bottom <= innerHeight;
          }), "Guide action at " + width);
        }
        assert.equal(await select.locator("option").count(), Object.keys(topics).length);
        await select.selectOption("string");
        await button("Open guide in browser").click();
        await button("Troubleshooting and recovery").click();
        await button("Open guide in browser").click();
        await guide.getByRole("alert").waitFor();
        assert.deepEqual(await opened(), [{ topic: "string" }, { topic: "recovery" }]);
        await select.selectOption("mongodb");
        assert.equal(await guide.getByRole("alert").count(), 0);
      }
      await page.keyboard.press("Escape");
      await guide.waitFor({ state: "detached" });
      if (["connection-test", "ssh", "mongodb-edit", "redis-add"].includes(scene)) {
        assert.ok(await page.evaluate(() => document.activeElement === window.previousControl), "Focus restored in " + scene);
      }
      if (scene === "redis-add") assert.equal(await page.getByRole("textbox", { name: "Value", exact: true }).inputValue(), "West");
      if (scene === "home") {
        await page.setViewportSize({ width: 1200, height: 780 });
        await button("Find a command").click();
        const search = page.getByLabel("Search commands");
        await search.fill("documentation");
        await page.keyboard.press("F1");
        await guide.waitFor();
        await page.keyboard.press("Control+k");
        await page.keyboard.press("Meta+k");
        await page.keyboard.press("Escape");
        await guide.waitFor({ state: "detached" });
        assert.equal(await search.inputValue(), "documentation");
        assert.ok(await search.evaluate(el => el === document.activeElement));
        await button("Workbench guide").click();
        assert.equal(await select.inputValue(), "home");
      }
      if (["sql-server", "tsql", "hash", "postgresql", "parquet"].includes(scene)) {
        await button("Find a command").click();
        const command = button("Workbench guide");
        await command.waitFor();
        assert.equal(await command.count(), 1);
        await command.click();
        assert.equal(await select.inputValue(), expected);
        assert.deepEqual(await opened(), []);
      }
      console.log("Context help passed · " + scene);
    } finally {
      await page.close();
    }
  }
}
