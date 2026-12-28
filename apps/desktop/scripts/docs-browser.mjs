// Exercise the deployed URL shape, including direct visits with fragments.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import topics from "../src/help-topics.json" with { type: "json" };
import { fileURLToPath } from "node:url";
import { launchTestBrowser } from "./launch-test-browser.mjs";
import { preview } from "vite";
import { base, engines, sections, youtube } from "../../../site/pages.mjs";

const server = await preview({
  base, configFile: false, logLevel: "silent", appType: "mpa",
  build: { outDir: fileURLToPath(new URL("../../../site/.vitepress/dist/", import.meta.url)) },
  preview: { host: "127.0.0.1", port: 0, strictPort: true },
});
const origin = "http://127.0.0.1:" + server.httpServer.address().port;
const root = origin + base;
const browser = await launchTestBrowser();
const errors = [];
const screenshots = process.env.DOCS_TEST_OUTPUT;
if (screenshots) await mkdir(screenshots, { recursive: true });

async function open(width, height, colorScheme = "light") {
  const page = await browser.newPage({ viewport: { width, height }, colorScheme, reducedMotion: "reduce" });
  page.setDefaultTimeout(8000);
  page.on("pageerror", error => errors.push(error.message));
  page.on("response", r => { if (r.status() >= 400) errors.push(r.url() + " " + r.status()); });
  await page.route("**/*", route => {
    const url = route.request().url();
    if (url.startsWith(root)) return route.continue();
    errors.push("Unexpected request: " + url);
    return route.abort();
  });
  return page;
}

async function size(page, label, save = false) {
  await page.evaluate(() => document.fonts.ready);
  const extra = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  assert.ok(extra <= 1, label + " overflows by " + extra + " pixels at " + page.viewportSize().width);
  if (screenshots && save) await page.screenshot({ path: screenshots + "/" + label + ".png" });
}

// Opening two topics on one article can reuse the browser tab. Native fragment
// navigation then positions the heading without going through the SPA router.
async function checkBookmarks(page, entries) {
  for (const { path } of entries) {
    await page.goto(root + path);
    assert.equal(page.url(), root + path);
    const fragment = new URL(path, root).hash;
    const selector = fragment || ".vp-doc h1";
    await page.locator(selector).first().waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.waitForFunction(target => {
      const heading = document.querySelector(target);
      const box = heading.getBoundingClientRect();
      return box.top >= 0 && box.bottom <= innerHeight + 1 &&
        heading.contains(document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2));
    }, selector).catch(error => {
      throw new Error(`Obscured heading at ${page.viewportSize().width}px on ${path}`, { cause: error });
    });
  }
}

async function checkThumbnails(page, mode) {
  await page.waitForFunction(theme => Array.from(document.querySelectorAll(".shot-thumbnail img"))
    .every(img => img.src.endsWith("-" + theme + ".png")), mode);
  const invalid = await page.locator(".shot-thumbnail img").evaluateAll(async photos => {
    await Promise.all(photos.map(img => {
      img.loading = "eager";
      return img.decode();
    }));
    return photos.filter(img => img.naturalWidth !== Number(img.getAttribute("width")) ||
      img.naturalHeight !== Number(img.getAttribute("height"))).map(img => img.src);
  });
  assert.deepEqual(invalid, [], "Screenshot dimensions must match their reserved space");
}

async function zoom(page, mode) {
  const image = page.locator(".shot-thumbnail img").first();
  await image.scrollIntoViewIfNeeded();
  await page.waitForFunction(theme => {
    const img = document.querySelector(".shot-thumbnail img");
    return img?.src.endsWith("-" + theme + ".png") && img.complete && img.naturalWidth > 0;
  }, mode);
  const button = page.locator(".shot-thumbnail").first();
  const picture = await image.boundingBox();
  const caption = await button.locator("span").boundingBox();
  assert.ok(caption.y >= picture.y + picture.height - 1, "Keep controls clear of the screenshot");
  await button.focus();
  await page.keyboard.press("Enter");
  const modal = page.getByRole("dialog", { name: "Enlarged screenshot" });
  await modal.getByRole("button", { name: "Actual size" }).click();
  await modal.getByRole("button", { name: "Fit to window" }).click();
  await page.keyboard.press("Escape");
  await modal.waitFor({ state: "hidden" });
  assert.ok(await button.evaluate(el => el === document.activeElement));
}

try {
  const desktop = await open(1440, 960);
  await desktop.goto(root);
  assert.equal(await desktop.locator(".engine-groups a").count(), engines.length);
  const channel = desktop.getByRole("link", { name: "Watch tutorials on YouTube" });
  assert.equal(await channel.getAttribute("href"), youtube);
  assert.equal(await channel.getAttribute("target"), "_blank");
  assert.equal(await desktop.locator(".VPNavBar .VPSocialLink[aria-label='DataStratum on YouTube']:visible").getAttribute("href"), youtube);
  await size(desktop, "home", true);
  const firstSteps = desktop.getByRole("button", { name: "First steps", exact: true });
  assert.equal(await firstSteps.locator("button, [role=button]").count(), 0);
  await firstSteps.press("Space");
  await desktop.getByRole("button", { name: "First steps", expanded: false }).waitFor();
  await firstSteps.press("Enter");
  await desktop.getByRole("button", { name: "First steps", expanded: true }).waitFor();
  await zoom(desktop, "light");
  await desktop.locator(".VPSwitchAppearance:visible").first().click();
  await zoom(desktop, "dark");
  await desktop.getByRole("link", { name: "Find and edit a Redis key" }).click();
  await desktop.locator("#edit-a-redis-or-valkey-string").waitFor();
  assert.ok(desktop.url().endsWith("documents-and-keys.html#edit-a-redis-or-valkey-string"));
  await desktop.locator("#edit-a-redis-or-valkey-string").scrollIntoViewIfNeeded();
  const demo = desktop.getByRole("link", { name: "Edit a Redis string in the key list" });
  assert.match(await demo.getAttribute("href"), /^https:\/\/www\.youtube\.com\/shorts\/[\w-]{11}$/);
  await size(desktop, "redis", true);
  const links = desktop.locator(".VPDocAsideOutline .outline-link");
  assert.ok(await links.count() > 0);
  assert.ok(await links.evaluateAll(items => items.every(a => a.scrollWidth <= a.clientWidth + 1)), "Show full task names in the outline");
  const openSearch = desktop.getByRole("button", { name: "Search", exact: true });
  await openSearch.click();
  const dialog = desktop.getByRole("dialog", { name: "Search" });
  const search = dialog.getByRole("combobox");
  await search.fill("Redis");
  const option = dialog.getByRole("option", { selected: true });
  await option.waitFor();
  await dialog.getByRole("option").nth(1).waitFor();
  const first = await option.getAttribute("id");
  await search.press("ArrowDown");
  assert.notEqual(await option.getAttribute("id"), first);
  assert.equal(await search.getAttribute("aria-activedescendant"), await option.getAttribute("id"));
  await search.press("Escape");
  await dialog.waitFor({ state: "hidden" });
  await desktop.waitForFunction(() => document.activeElement?.matches("#local-search button"));
  await firstSteps.focus();
  await desktop.keyboard.press("Control+k");
  await search.waitFor();
  await search.press("Escape");
  await dialog.waitFor({ state: "hidden" });
  await desktop.waitForFunction(() => document.activeElement?.textContent.trim() === "First steps");
  await openSearch.click();
  await search.fill("MongoDB aggregation");
  const match = desktop.locator(".VPLocalSearchBox a").filter({ hasText: /MongoDB aggregation/i }).first();
  await match.click();
  await desktop.waitForURL(/documents-and-keys.html#run-a-mongodb-aggregation/);
  await checkBookmarks(desktop, Object.values(topics));
  await desktop.close();

  const pages = sections.flatMap(([, items]) => items.map(([slug]) => slug + ".html"));
  for (const [width, height, mode] of [[320, 640, "light"], [390, 844, "dark"], [768, 1024, "light"], [960, 640, "light"], [1100, 720, "dark"]]) {
    const page = await open(width, height, mode);
    await page.goto(root);
    await zoom(page, mode);
    await size(page, "home-" + width, true);
    if (width < 768) {
      await page.getByRole("button", { name: "Search", exact: true }).click();
      const panel = page.getByRole("dialog", { name: "Search" });
      const input = panel.getByRole("combobox");
      await input.fill("Redis");
      await panel.getByRole("option", { selected: true }).waitFor();
      await input.press("Shift+Tab");
      const close = panel.getByRole("button", { name: "Close search" });
      assert.ok(await close.evaluate(el => el === document.activeElement));
      await page.keyboard.press("Enter");
      await panel.waitFor({ state: "hidden" });
      await page.waitForFunction(() => document.activeElement?.matches("#local-search button"));
      assert.equal(page.url(), root, "Closing mobile search must keep the current page");
      await page.getByRole("button", { name: "mobile navigation" }).click();
      await page.locator(".VPNavScreen").getByRole("link", { name: "Guide", exact: true }).click();
      await page.waitForURL(/guide\/tasks.html$/);
      // VitePress updates history before it finishes loading the page module.
      await page.locator(".vp-doc h1#desktop-guide").waitFor();
    }
    for (const path of width === 320 ? pages : ["engines/mongodb.html", "guide/connections.html", "getting-started.html"]) {
      const response = await page.goto(root + path);
      assert.equal(response.status(), 200, path);
      await page.locator(".vp-doc h1").first().waitFor();
      if (path.startsWith("engines/")) {
        const tutorial = page.locator('.vp-doc a[href^="https://www.youtube.com/watch?v="]');
        assert.equal(await tutorial.count(), 1, path + " needs a video walkthrough");
      }
      await checkThumbnails(page, mode);
      await size(page, path.replace("/", "-") + "-" + width, path === "engines/mongodb.html");
    }
    if (width === 320 || width === 960) {
      await checkBookmarks(page, [topics.keys, topics.string, topics.editDocument, topics.aggregation]);
    }
    await page.close();
  }
  assert.deepEqual(errors, []);
  console.log(`Guide search, deep links, zoom, both themes and 320–1440 px layouts passed on ${browser.browserType().name()} ${browser.version()}.`);
} finally {
  await browser.close();
  await server.close();
}
