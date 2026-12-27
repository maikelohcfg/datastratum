import { chromium, webkit } from "playwright-core";

// Keep CI on its installed Chrome and allow the same guide and help tests on WebKit.
export function launchTestBrowser() {
  if (process.env.DATASTRATUM_TEST_WEBKIT === "1") return webkit.launch({ headless: true });
  return chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN });
}
