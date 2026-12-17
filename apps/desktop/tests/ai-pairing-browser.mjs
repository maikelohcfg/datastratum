import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";

// The host announces a pairing request only after an assistant asks for data.
// This fixture plays the host's part at the renderer's real entry point. It
// checks the code typed by the operator and never sends one to the renderer.
function pairingFixture() {
  const native = window.__TAURI_INTERNALS__, base = native.invoke.bind(native);
  const key = n => "c".repeat(58) + String(n).padStart(6, "0");
  const f = window.pairFixture = {
    pending: [], clients: [], activity: [], outcomes: null, calls: [], codes: 0, showCodeFails: false, access: {}, sql: {}, paused: {},
    request(id, label, extra = {}) {
      const existing = f.pending.find(p => p.id === id);
      if (existing) Object.assign(existing, { remainingSeconds: 90, ...extra });
      else f.pending.push({ id, label, keyFingerprint: key(f.pending.length + f.clients.length + 1), clientKeyFingerprint: null,
        remainingSeconds: 90, attemptsLeft: 3, ...extra });
    },
    end(id, outcome) {
      const p = f.pending.find(item => item.id === id);
      f.pending = f.pending.filter(item => item.id !== id);
      if (outcome) f.outcomes = [...(f.outcomes ?? []), { id, label: p.label, outcome }];
      if (outcome === "confirmed" || outcome === "paired-elsewhere")
        f.clients.push({ id, label: p.label, keyFingerprint: p.keyFingerprint, clientKeyFingerprint: p.clientKeyFingerprint, connected: true, status: "paired", grant: null });
    },
    poll() { window.dispatchEvent(new Event("focus")); },
  };
  const state = () => structuredClone({ configuration: null, message: "", pending: f.pending, clients: f.clients, persistent: [], activity: f.activity,
    changeReceipts: [], ...(f.outcomes && { pairingOutcomes: f.outcomes }) });
  const summary = c => ({ clientId: c.id, clientLabel: c.label, paused: !!f.paused[c.id], queryCount: 0, sessionAllowances: [], verificationKey: c.keyFingerprint,
    contextRequests: 0, catalog: null, access: f.access[c.id] ?? [], sets: [], sql: f.sql[c.id] ?? [], pendingSql: 0, requests: [] });
  native.invoke = async (cmd, a = {}) => {
    if (cmd === "mcp_inbox") return { paired: f.clients.filter(c => c.connected).length, pending: f.pending.length,
      clients: f.clients.filter(c => c.connected).map(summary) };
    if (cmd === "mcp_clients_state") return state();
    if (cmd === "mcp_preferences_list") return [];
    if (cmd === "mcp_pairing_show_code") {
      f.calls.push({ cmd, ...a });
      if (f.showCodeFails) throw "The companion is unavailable.";
      const p = f.pending.find(item => item.id === a.requestId);
      if (!p) throw "Request ended";
      p.codeShown = true;
      return state();
    }
    if (cmd === "mcp_clients_confirm" || cmd === "mcp_clients_decline") {
      // Record only that a code arrived, never its digits.
      f.calls.push({ cmd, requestId: a.requestId, ...(cmd === "mcp_clients_confirm" && { code: /^\d{6}$/.test(a.code) }) });
      const p = f.pending.find(item => item.id === a.requestId);
      if (!p) throw "Request ended";
      if (cmd === "mcp_clients_decline") { f.pending = f.pending.filter(item => item !== p); return state(); }
      if (a.code !== "135790") {
        p.attemptsLeft--;
        if (!p.attemptsLeft) f.pending = f.pending.filter(item => item !== p);
        throw "The code did not match. " + p.attemptsLeft + " attempts remain.";
      }
      f.codes++;
      f.end(p.id, "confirmed");
      f.outcomes = null;
      return state();
    }
    if (cmd === "mcp_client_pause") { f.calls.push({ cmd, ...a }); f.paused[a.clientId] = a.paused; return; }
    if (cmd === "mcp_clients_revoke") {
      f.calls.push({ cmd, ...a });
      const c = f.clients.find(item => item.id === a.clientId);
      c.status = "revoked"; c.connected = false; f.activity.push("registration revoked");
      return state();
    }
    return base(cmd, a);
  };
}

const install = { content: [installSqlFixture, pairingFixture].map(fn => "(" + fn.toString() + ")();").join("") };

async function open(browser, origin, watch, viewport = { width: 1240, height: 780 }) {
  const p = await browser.newPage({ viewport });
  watch(p);
  await p.addInitScript(install);
  await p.goto(origin);
  return p;
}
const notices = p => p.getByRole("region", { name: "Assistant requests" });
const notice = (p, label) => p.locator(".ai-request-notice").filter({ hasText: label + " is requesting access to DataStratum." });
const review = p => p.getByRole("dialog", { name: /^Review request from/ });
const calls = (p, cmd) => p.evaluate(c => window.pairFixture.calls.filter(call => call.cmd === c), cmd);
const fixture = (p, fn, arg) => p.evaluate(fn, arg);
const announced = p => p.locator('.ai-inbox-announcement[aria-live="polite"]').innerText();

async function editor(p) {
  await p.getByRole("button", { name: "New SQL editor", exact: true }).click();
  const input = p.locator(".sql-document:visible textarea.inputarea").first();
  await input.focus();
  await p.keyboard.insertText("SELECT 1");
  return input;
}
async function focusedInEditor(p) {
  return p.evaluate(() => !!document.activeElement?.matches(".sql-document textarea.inputarea"));
}

export async function verifyAssistantRequestNotices(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    const input = await editor(p);
    // Zero notices on start: nothing appears and nothing asks for a code.
    await p.waitForTimeout(1500);
    await fixture(p, () => window.pairFixture.poll());
    await p.waitForTimeout(300);
    assert.equal(await notices(p).count(), 0);
    assert.equal(await p.getByRole("dialog").count(), 0);
    assert.deepEqual(await calls(p, "mcp_pairing_show_code"), []);
    assert(await focusedInEditor(p));

    // First request: one notice, announced politely, focus stays in the editor.
    await fixture(p, () => { window.pairFixture.request("r1", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").waitFor();
    assert.equal(await p.locator(".ai-request-notice").count(), 1);
    assert(await focusedInEditor(p), "the notice must not take focus");
    await p.keyboard.insertText(" + 41");
    await p.locator(".sql-document:visible .view-lines").filter({ hasText: "SELECT 1 + 41" }).waitFor();
    assert(await focusedInEditor(p));
    assert.equal(await announced(p), "Codex is requesting access to DataStratum.");
    assert.deepEqual(await calls(p, "mcp_pairing_show_code"), [], "the code is shown only after Review request");
    const box = await notices(p).boundingBox(), work = await p.locator(".sql-document:visible").boundingBox();
    assert(work.y + work.height <= box.y + 1, "the notice must sit below the work area, not over it");
    assert(box.y + box.height <= 780 + 1);

    // A retry of the same request neither duplicates nor re-announces it.
    await fixture(p, () => { window.pairFixture.request("r1", "Codex"); window.pairFixture.poll(); });
    await p.waitForTimeout(400);
    assert.equal(await p.locator(".ai-request-notice").count(), 1);
    assert.equal(await notice(p, "Codex").getByText("2 requests").count(), 0);
    await fixture(p, () => { window.dispatchEvent(new Event("focus")); });
    assert(await focusedInEditor(p));

    // Several requests from one label share one notice; another label has its own.
    await fixture(p, () => { window.pairFixture.request("r2", "Codex"); window.pairFixture.request("r3", "Claude Code"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByText("2 requests").waitFor();
    await notice(p, "Claude Code").waitFor();
    assert.equal(await p.locator(".ai-request-notice").count(), 2);
    assert(await focusedInEditor(p));

    // Dismiss hides the notice only. The request still waits in AI integrations.
    await notice(p, "Claude Code").getByRole("button", { name: "Dismiss", exact: true }).click();
    await notice(p, "Claude Code").waitFor({ state: "hidden" });
    assert.equal(await p.evaluate(() => window.pairFixture.pending.some(r => r.id === "r3")), true);
    assert.deepEqual(await calls(p, "mcp_clients_decline"), []);
    await p.getByRole("button", { name: "AI integrations", exact: true }).first().click();
    const inbox = p.getByRole("region", { name: "Approvals inbox" });
    await inbox.locator(".ai-request").filter({ hasText: "Claude Code" }).getByRole("button", { name: "Review request" }).waitFor();
    assert.equal(await inbox.getByRole("button", { name: "Review request" }).count(), 3);

    // Grouped requests keep separate reviews and decisions. Reject ends one;
    // Close leaves the other waiting.
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).waitFor();
    await notices(p).getByText("Codex is requesting access").waitFor({ state: "hidden" });
    const choice = review(p).getByRole("group", { name: "2 requests from Codex" });
    await choice.getByRole("radio").first().waitFor();
    assert(await choice.getByRole("radio").first().isChecked());
    await p.waitForFunction(() => window.pairFixture.calls.filter(c => c.cmd === "mcp_pairing_show_code").length === 1);
    await choice.getByRole("radio").nth(1).check();
    await p.waitForFunction(() => window.pairFixture.calls.filter(c => c.cmd === "mcp_pairing_show_code").length === 2);
    assert.deepEqual((await calls(p, "mcp_pairing_show_code")).map(c => c.requestId), ["r1", "r2"]);
    await review(p).getByRole("button", { name: "Reject request" }).click();
    await review(p).getByRole("status").getByText("Request from Codex rejected. The assistant can ask again later.").waitFor();
    assert.deepEqual(await calls(p, "mcp_clients_decline"), [{ cmd: "mcp_clients_decline", requestId: "r2" }]);
    assert.equal(await choice.count(), 0, "one request remains");
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    await review(p).waitFor({ state: "hidden" });
    await notice(p, "Codex").waitFor();
    assert.equal(await notice(p, "Codex").getByText("2 requests").count(), 0);
    assert.deepEqual((await calls(p, "mcp_clients_decline")).length, 1, "Close is not a rejection");
    assert.deepEqual(await p.evaluate(() => window.pairFixture.pending.map(r => r.id).sort()), ["r1", "r3"]);
    console.log("Assistant request notices passed · none on start, one per assistant, quiet retry, dismiss versus reject, grouped decisions, editor focus kept.");
  } finally { await p.close(); }
}

export async function verifyAssistantRequestReview(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    await editor(p);
    await fixture(p, () => { window.pairFixture.request("r1", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").waitFor();

    // Keyboard only: reach the notice, review, enter a wrong and a right code.
    // Shift+Tab from the editor walks back through the window and wraps to the
    // notice, which is the last part of the page.
    let reached = false;
    for (let i = 0; i < 300 && !reached; i++) {
      await p.keyboard.press("Shift+Tab");
      reached = await p.evaluate(() => document.activeElement?.textContent === "Review request");
    }
    assert(reached, "Review request is reachable from the keyboard");
    await p.keyboard.press("Enter");
    await review(p).waitFor();
    const code = review(p).getByLabel("Six-digit code");
    assert(await code.evaluate(e => e === document.activeElement));
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    await review(p).getByText(/3 attempts left · \d:\d\d left/).waitFor();
    assert(await review(p).getByRole("button", { name: "Reject request" }).isEnabled());
    assert(await review(p).getByRole("button", { name: "Close", exact: true }).isEnabled());
    await p.keyboard.type("000000");
    await p.keyboard.press("Enter");
    await review(p).getByRole("alert").getByText("The code did not match. 2 attempts remain.").waitFor();
    await review(p).getByText(/2 attempts left/).waitFor();
    await p.waitForFunction(() => document.activeElement?.getAttribute("inputmode") === "numeric");
    assert.equal(await code.inputValue(), "");
    await p.keyboard.type("13579x0");
    assert.equal(await code.inputValue(), "135790");
    await p.keyboard.press("Enter");
    await review(p).waitFor({ state: "hidden" });
    await notices(p).getByText("Codex is paired. It has no database access until you grant it in AI integrations.").waitFor();
    assert.equal(await notice(p, "Codex").count(), 0);
    assert.equal(await p.evaluate(() => document.body.innerHTML.includes("135790")), false);
    assert.deepEqual(await calls(p, "mcp_pairing_show_code"), [{ cmd: "mcp_pairing_show_code", requestId: "r1" }]);
    assert.deepEqual(await calls(p, "mcp_clients_confirm"), [
      { cmd: "mcp_clients_confirm", requestId: "r1", code: true }, { cmd: "mcp_clients_confirm", requestId: "r1", code: true }]);
    assert(await p.evaluate(() => document.activeElement?.textContent?.includes("AI integrations")), "focus returns to AI integrations");

    // Escape closes the review and keeps the request.
    await fixture(p, () => { window.pairFixture.request("r2", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).waitFor();
    await p.keyboard.press("Escape");
    await review(p).waitFor({ state: "hidden" });
    await notice(p, "Codex").waitFor();
    assert.deepEqual(await calls(p, "mcp_clients_decline"), []);

    // The review closes itself on each outcome, reported by the host or inferred.
    const outcomes = [
      ["host-rejected", { outcome: "rejected" }, "Request from Codex rejected. The assistant can ask again later."],
      ["host-expired", { outcome: "expired" }, "The request from Codex expired. The assistant can ask again."],
      ["host-disconnected", { outcome: "disconnected" }, "Codex disconnected before pairing finished."],
      ["host-confirmed", { outcome: "confirmed" }, "Codex is paired. It has no database access until you grant it in AI integrations."],
      ["clock-expired", { remainingSeconds: 2 }, "The request from Codex expired. The assistant can ask again."],
      ["dropped", {}, "Codex disconnected before pairing finished."],
      ["paired-elsewhere", { outcome: "paired-elsewhere" }, "Codex is paired. It has no database access until you grant it in AI integrations."],
    ];
    await fixture(p, () => { window.pairFixture.end("r2"); window.pairFixture.poll(); });
    await notice(p, "Codex").waitFor({ state: "hidden" });
    for (const [id, how, message] of outcomes) {
      await fixture(p, ([id, how]) => { window.pairFixture.request(id, "Codex", how.remainingSeconds ? { remainingSeconds: how.remainingSeconds } : {}); window.pairFixture.poll(); }, [id, how]);
      await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
      await review(p).waitFor();
      await p.waitForFunction(id => window.pairFixture.calls.some(c => c.cmd === "mcp_pairing_show_code" && c.requestId === id), id);
      if (id === "clock-expired") await review(p).getByText(/0:00 left/).waitFor();
      await fixture(p, ([id, outcome]) => {
        const f = window.pairFixture;
        if (outcome === "paired-elsewhere") f.end(id, outcome); else f.end(id, outcome);
        if (outcome === "paired-elsewhere") f.outcomes = null;
        f.poll();
      }, [id, how.outcome]);
      await review(p).waitFor({ state: "hidden" });
      await notices(p).getByText(message, { exact: true }).waitFor();
      await fixture(p, () => { window.pairFixture.outcomes = null; });
    }

    // A failed request to show the code can be retried; nothing is decided.
    await fixture(p, () => { window.pairFixture.showCodeFails = true; window.pairFixture.request("r9", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByText("DataStratum could not ask the assistant to show its code.").waitFor();
    await fixture(p, () => { window.pairFixture.showCodeFails = false; });
    await review(p).getByRole("button", { name: "Show the code again" }).click();
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    assert.equal(await p.evaluate(() => window.pairFixture.pending.some(r => r.id === "r9")), true);
    console.log("Assistant request review passed · keyboard-only review, attempts and time, Escape keeps the request, closes on confirm, reject, expiry and disconnect, no code in the renderer.");
  } finally { await p.close(); }
}

export async function verifyAssistantDashboard(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    await fixture(p, () => {
      const f = window.pairFixture, verified = "a".repeat(64), expiresAt = new Date(Date.now() + 3600000).toISOString();
      f.clients.push(
        { id: "codex-old", label: "Codex", keyFingerprint: "d".repeat(58) + "old001", clientKeyFingerprint: verified, connected: false, status: "disconnected", grant: null },
        { id: "codex-now", label: "Codex", keyFingerprint: "d".repeat(58) + "now002", clientKeyFingerprint: verified, connected: true, status: "paired", grant: null },
        { id: "claude", label: "Claude Code", keyFingerprint: "e".repeat(58) + "cla003", clientKeyFingerprint: null, connected: false, status: "disconnected", grant: null },
      );
      f.access["codex-now"] = [{ id: "grant-sales", clientId: "codex-now", sqlGrantId: "sql-sales", expiresAt, operations: ["list_objects", "execute_read_query"],
        scope: { connectionName: "Warehouse", database: "sales", engine: "postgresql", environment: "development", role: "reader" },
        options: { capabilities: ["schema", "sql"], objects: null, automaticRelease: false, minutes: 60 } }];
      f.sql["codex-now"] = [{ id: "sql-sales", clientId: "codex-now", expiresAt, status: "active", automaticRelease: false }];
      f.activity.push("assistant paired", "database access granted");
      f.request("p1", "Cursor");
    });
    await p.getByRole("button", { name: "AI integrations", exact: true }).first().click();
    const page = p.locator(".ai-integrations");
    for (const name of ["Pending requests", "Installed assistants · 2", "Active sessions · 1", "Trusted assistants", "Database grants · 1", "Recent activity"])
      await page.getByRole("heading", { name, exact: true }).waitFor();
    const codex = page.getByRole("article", { name: "Codex" });
    const fact = async (name, value) => assert.equal(await codex.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: name }) }).locator("dd").innerText(), value);
    await fact("Connection", "Connected · 1 active session");
    assert.match(await codex.locator("dd").nth(1).innerText(), /^Not trusted/);
    await fact("Databases", "Warehouse / sales");
    await fact("Permissions", "Schema · Read-only SQL");
    await fact("Result sharing", "Held for your review");
    const claude = page.getByRole("article", { name: "Claude Code" });
    await claude.getByText("Offline · No active sessions").waitFor();
    assert.equal(await claude.getByRole("button", { name: "Pause access" }).count(), 0, "an offline assistant has nothing to pause");
    assert.equal(await page.getByRole("button", { name: /trust/i }).count(), 0, "no trust controls until trust exists");
    await page.getByRole("region", { name: "Approvals inbox" }).getByText("Cursor").waitFor();

    const sessions = codex.getByRole("list", { name: "Sessions" });
    assert(await sessions.isHidden());
    await codex.getByRole("button", { name: "View sessions" }).click();
    assert.equal(await codex.getByRole("button", { name: "View sessions" }).getAttribute("aria-expanded"), "true");
    assert.equal(await sessions.getByRole("listitem").count(), 2);
    await sessions.getByText("Session …now002 · Connected").waitFor();
    await sessions.getByText("Session …old001 · Ended").waitFor();

    await codex.getByRole("button", { name: "Pause access" }).click();
    await codex.getByRole("button", { name: "Resume access" }).waitFor();
    assert.deepEqual(await calls(p, "mcp_client_pause"), [{ cmd: "mcp_client_pause", clientId: "codex-now", paused: true }]);
    await codex.getByRole("button", { name: "Resume access" }).click();
    await codex.getByRole("button", { name: "Pause access" }).waitFor();

    for (const [width, height] of [[760, 500], [1240, 780]]) {
      await p.setViewportSize({ width, height });
      const fits = await p.locator(".mcp-scroll").evaluate(e => e.scrollWidth <= e.clientWidth + 1 && document.documentElement.scrollWidth <= window.innerWidth + 1);
      assert(fits, "AI integrations overflow at " + width);
    }
    await p.setViewportSize({ width: 760, height: 500 });

    await codex.getByRole("button", { name: "Forget assistant…" }).click();
    const forget = p.getByRole("dialog", { name: "Forget assistant?" });
    assert(await forget.getByRole("button", { name: "Cancel" }).evaluate(e => e === document.activeElement));
    await forget.getByRole("button", { name: "Cancel" }).click();
    assert.deepEqual(await calls(p, "mcp_clients_revoke"), []);
    await codex.getByRole("button", { name: "Forget assistant…" }).click();
    await forget.getByRole("button", { name: "Forget assistant" }).click();
    await page.getByRole("status").getByText("Codex was forgotten. Its sessions and grants ended. It must ask and pair again to connect.").waitFor();
    assert.deepEqual(await calls(p, "mcp_clients_revoke"), [{ cmd: "mcp_clients_revoke", clientId: "codex-now" }]);
    await page.getByRole("heading", { name: "Active sessions · 0", exact: true }).waitFor();

    await page.getByRole("button", { name: "Claude Code · Manage permissions" }).click();
    await page.getByRole("button", { name: "← All assistants" }).click();
    await page.getByRole("heading", { name: "Installed assistants · 2", exact: true }).waitFor();

    // At 760 by 500 the notice stays below the work, and the review fits.
    await page.getByRole("region", { name: "Approvals inbox" }).getByRole("button", { name: "Review request" }).click();
    await review(p).waitFor();
    const dialogBox = await review(p).boundingBox();
    assert(dialogBox.x >= 0 && dialogBox.y >= 0 && dialogBox.x + dialogBox.width <= 760 + 1 && dialogBox.y + dialogBox.height <= 500 + 1);
    await review(p).getByRole("button", { name: "Confirm pairing" }).scrollIntoViewIfNeeded();
    assert(await review(p).getByRole("button", { name: "Confirm pairing" }).isVisible());
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    await notice(p, "Cursor").waitFor();
    const box = await notices(p).boundingBox();
    assert(box.y + box.height <= 500 + 1 && box.width <= 760 + 1);
    assert(await p.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1 && document.documentElement.scrollHeight <= window.innerHeight + 1));
    const content = await p.locator(".mcp-scroll").boundingBox();
    assert(content.y + content.height <= box.y + 1, "the notice must not cover AI integrations");
    console.log("Assistant dashboard passed · assistants first, trust placeholder without controls, sessions, grants, pause, forget and 760 by 500.");
  } finally { await p.close(); }
}
