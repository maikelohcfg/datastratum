import assert from "node:assert/strict";

// The page asks the native host for its number before it sends any command. The harness
// stands in for the host's answer (`window.__pageHost`); this mock is the rest of the host.
function host() {
  window.isTauri = true;
  window.calls = [];
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  window.__TAURI_INTERNALS__ = {
    async invoke(command, args, options) {
      window.calls.push({ command, page: options?.headers?.["datastratum-page"] ?? null });
      if (command === "workbench_context") return { state: "disconnected" };
      if (command === "sqlserver_launcher") return false;
      if (command.endsWith("_list")) return [];
      return null;
    },
    transformCallback() { return 0; },
  };
  const fault = sessionStorage.getItem("page-fault");
  if (fault) window.__pageHost.fault = fault;
}

const failed = page => page.getByRole("main", { name: "Window start" });
// Tauri's own plugin commands (event listeners) go to its plugins, not through the page gate.
const appCalls = page => page.evaluate(() => window.calls.filter(call => !call.command.startsWith("plugin:")));

export async function verifyPageStart(browser, origin, watch) {
  // A page whose number is refused shows that it could not start and offers a reload.
  // No command reaches the host from it.
  const refused = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  watch(refused);
  await refused.addInitScript(() => { if (!sessionStorage.getItem("page-reloaded")) sessionStorage.setItem("page-fault", "refuse"); });
  await refused.addInitScript(host);
  await refused.goto(origin);
  await failed(refused).getByRole("heading", { name: "This window could not start" }).waitFor();
  await failed(refused).getByRole("alert").filter({ hasText: "could not confirm this window’s page" }).waitFor();
  assert.deepEqual(await appCalls(refused), [], "no command reached the host");
  assert.equal(await refused.getByText("No active session").count(), 0);
  // Reload starts a new page, which gets its number and works.
  await refused.evaluate(() => { sessionStorage.setItem("page-reloaded", "1"); sessionStorage.removeItem("page-fault"); });
  await failed(refused).getByRole("button", { name: "Reload window" }).click();
  await refused.getByText("No active session").waitFor();
  assert.equal(await failed(refused).count(), 0);
  const calls = await refused.evaluate(() => window.calls);
  assert.ok(calls.some(call => call.command === "workbench_context"));
  // Tauri's own plugin commands (event listeners) do not pass through the page gate.
  const app = calls.filter(call => !call.command.startsWith("plugin:"));
  assert.ok(app.length > 3 && app.every(call => call.page === "1"), JSON.stringify(calls));
  await refused.close();

  // A host that never answers: the page waits 10 s, then shows the same failure in place
  // of the workbench. The commands that waited for the number are refused in the page.
  const silent = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  watch(silent);
  await silent.clock.install();
  await silent.addInitScript(() => sessionStorage.setItem("page-fault", "silent"));
  await silent.addInitScript(host);
  await silent.goto(origin);
  await silent.clock.fastForward(9_000);
  assert.equal(await failed(silent).count(), 0, "still starting before 10 s");
  await silent.clock.fastForward(1_100);
  await failed(silent).getByRole("heading", { name: "This window could not start" }).waitFor();
  assert.deepEqual(await appCalls(silent), [], "no command reached the host");
  await silent.close();

  // Browser preview: no native host, so no number is asked for and nothing fails.
  const preview = await browser.newPage({ viewport: { width: 1280, height: 800 } });
  watch(preview);
  await preview.goto(origin);
  await preview.getByText("No active session").waitFor();
  assert.equal(await failed(preview).count(), 0);
  await preview.close();
}
