import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";
import { multiHost } from "./multi-connection-browser.mjs";
import { closeReviewHost } from "../scripts/table-data-browser.mjs";

// The host announces a pairing request only after an assistant asks for data.
// This fixture plays the host's part at the renderer's real entry point. It
// checks the code typed by the operator and never sends one to the renderer.
function pairingFixture() {
  const native = window.__TAURI_INTERNALS__, base = native.invoke.bind(native);
  const key = n => "c".repeat(58) + String(n).padStart(6, "0");
  // In the cross-window check, pages of one browser context share the host
  // state through storage, like the windows of one desktop app.
  const shared = "pair-fixture-host", sharing = !!window.pairFixtureShared;
  const f = window.pairFixture = {
    sequence: 0,
    load() { if (sharing) Object.assign(f, JSON.parse(localStorage.getItem(shared) ?? "{}")); },
    save() { if (sharing) localStorage.setItem(shared, JSON.stringify({ pending: f.pending, ended: f.ended, clients: f.clients, activity: f.activity, calls: f.calls, sequence: f.sequence })); },
    pending: [], ended: [], persistent: [], clients: [], activity: [], calls: [], reviewFails: false, access: {}, sql: {}, paused: {},
    request(id, label, extra = {}) {
      f.load();
      const existing = f.pending.find(p => p.id === id);
      if (existing) Object.assign(existing, { remainingSeconds: 300, ...extra });
      else f.pending.push({ id, label, keyFingerprint: key(f.pending.length + f.clients.length + 1), clientKeyFingerprint: null,
        remainingSeconds: 300, attemptsLeft: 3, codes: 0, phase: "waiting", codeRemainingSeconds: null, group: "label:" + label, sequence: f.sequence++, dismissed: false, ...extra });
      f.save();
    },
    // The host reports how a request ended, unless `outcome` is null.
    end(id, pairedElsewhere = false, outcome = pairedElsewhere ? "confirmed" : "disconnected") {
      const p = f.pending.find(item => item.id === id);
      f.pending = f.pending.filter(item => item.id !== id);
      if (outcome) f.ended.push({ requestId: id, outcome, clientId: outcome === "confirmed" ? id : null });
      if (pairedElsewhere) f.clients.push({ id, label: p.label, keyFingerprint: p.keyFingerprint, clientKeyFingerprint: p.clientKeyFingerprint, connected: true, status: "paired", grant: null });
      f.save();
    },
    poll() { window.dispatchEvent(new Event("focus")); },
  };
  const state = () => structuredClone({ configuration: null, message: "", pending: f.pending, clients: f.clients, persistent: f.persistent.map(item => ({ ...item, paused: !!f.paused[item.clientId] })), activity: f.activity, changeReceipts: [] });
  const summary = c => ({ clientId: c.id, clientLabel: c.label, paused: !!f.paused[c.id], queryCount: 0, sessionAllowances: [], verificationKey: c.keyFingerprint,
    contextRequests: 0, catalog: null, access: f.access[c.id] ?? [], sets: [], sql: f.sql[c.id] ?? [], pendingSql: 0, requests: [] });
  const pairingActions = new Set(["mcp_clients_review", "mcp_clients_reject", "mcp_clients_dismiss", "mcp_clients_confirm"]);
  const mutations = new Set([...pairingActions, "mcp_client_pause", "mcp_access_forget", "mcp_clients_revoke"]);
  f.load();
  native.invoke = async (cmd, a = {}) => {
    if (cmd.startsWith("mcp_")) f.load();
    // A poll can finish after another window changes the shared host.
    // Persist explicit actions (including failed attempts), never a poll.
    try { return await host(cmd, a); } finally { if (mutations.has(cmd)) f.save(); }
  };
  async function host(cmd, a) {
    if (cmd === "mcp_inbox") {
      const inbox = { paired: f.clients.filter(c => c.connected).length, pending: f.pending.length,
        clients: f.clients.filter(c => c.connected).map(summary), pairing: structuredClone(f.pending),
        pairingEnded: structuredClone(f.ended).reverse().slice(0, 16) };
      if (f.holdNextInbox) {
        f.holdNextInbox = false;
        await new Promise(resolve => { f.releaseInbox = resolve; });
      }
      return inbox;
    }
    if (cmd === "mcp_clients_state") {
      // As the host: a revoke that failed while it ended a conversation is finished at the next read.
      const retiring = f.clients.find(item => item.status === "retiring");
      if (retiring) {
        retiring.status = "revoked";
        f.persistent = f.persistent.filter(item => item.clientId !== retiring.id);
        f.save();
      }
      return state();
    }
    if (cmd === "mcp_preferences_list") return [];
    if (cmd === "mcp_assistants_state") return { endpoint: { status: "off", port: null, url: null, message: null, warning: null }, logins: [], trusts: [], ended: [], storeError: null };
    if (pairingActions.has(cmd)) {
      // Record only that a code arrived, never its digits.
      f.calls.push({ cmd, requestId: a.requestId, ...(cmd === "mcp_clients_confirm" && { code: /^\d{6}$/.test(a.code) }) });
      const p = f.pending.find(item => item.id === a.requestId);
      if (!p) throw "Request ended";
      // As the host: after 10 incorrect codes in 10 minutes, review and confirm refuse; requests stay.
      if (f.pairingPaused && (cmd === "mcp_clients_review" || cmd === "mcp_clients_confirm")) throw "Pairing is paused after 10 incorrect codes in 10 minutes. Try again once the oldest is 10 minutes old.";
      if (cmd === "mcp_clients_review") {
        if (f.reviewFails) throw "The companion is unavailable.";
        // As the host: three wrong codes per request in total, at most five
        // codes, and a code still shown is shown again rather than replaced.
        if (p.phase === "codeShown" && p.codeRemainingSeconds > 0) return state();
        if (p.codes >= 5) { f.end(p.id, false, "attemptsExhausted"); throw "This request has shown all its codes. Ask the assistant to request access again."; }
        p.codes++;
        Object.assign(p, { phase: "codeShown", codeRemainingSeconds: 60 });
      } else if (cmd === "mcp_clients_dismiss") p.dismissed = true;
      else if (cmd === "mcp_clients_reject") f.end(p.id, false, "rejected");
      else if (p.phase !== "codeShown") throw "No code is shown for this request.";
      else if (a.code !== "135790") {
        p.attemptsLeft--;
        if (p.attemptsLeft) throw "The code did not match. " + p.attemptsLeft + " attempts remain.";
        f.end(p.id, false, "attemptsExhausted");
        throw "This pairing request expired or ended. Start another bridge session.";
      } else f.end(p.id, true);
      return state();
    }
    if (cmd === "mcp_client_pause") { f.calls.push({ cmd, ...a }); f.paused[a.clientId] = a.paused; return; }
    if (cmd === "mcp_access_forget") {
      f.calls.push({ cmd, ...a });
      if (!f.persistent.some(item => item.id === a.id && item.clientId === a.clientId)) throw "Remembered access is no longer available.";
      f.persistent = f.persistent.filter(item => item.id !== a.id);
      return null;
    }
    if (cmd === "mcp_clients_revoke") {
      f.calls.push({ cmd, ...a });
      const c = f.clients.find(item => item.id === a.clientId);
      // As the host when a revoke cannot start, because an earlier store write that every
      // registry call retries first fails again: nothing changes, and nothing retries it.
      if (f.failStart === a.clientId) throw "The private MCP registration store is unavailable.";
      if (f.failRevoke === a.clientId) {
        // As the host when a store write fails while it ends the conversation: its sessions
        // and grants have ended already, and the revoke is finished at the next read.
        f.failRevoke = null;
        Object.assign(c, { status: "retiring", connected: false });
        throw "The private MCP registration store is unavailable.";
      }
      // As the host: a revoke removes the conversation's remembered access.
      f.persistent = f.persistent.filter(item => item.clientId !== a.clientId);
      c.status = "revoked"; c.connected = false; f.activity.push("registration revoked");
      // The revoke answers nothing; Forget reads the state once after its revokes.
      return null;
    }
    return base(cmd, a);
  }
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
    assert.deepEqual(await calls(p, "mcp_clients_review"), []);
    assert(await focusedInEditor(p));

    // First request: one notice, announced politely, focus stays in the editor.
    await fixture(p, () => { window.pairFixture.request("r1", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").waitFor();
    assert.equal(await p.locator(".ai-request-notice").count(), 1);
    assert(await focusedInEditor(p), "the notice must not take focus");
    await p.keyboard.insertText(" + 41");
    await p.locator(".sql-document:visible .view-lines").filter({ hasText: "SELECT 1 + 41" }).waitFor();
    assert(await focusedInEditor(p));
    await p.waitForFunction(() => document.querySelector('.ai-inbox-announcement[aria-live="polite"]')?.textContent === "Codex is requesting access to DataStratum.");
    assert.deepEqual(await calls(p, "mcp_clients_review"), [], "a code is created only after Review request");
    const box = await notices(p).boundingBox(), work = await p.locator(".sql-document:visible").boundingBox();
    assert(work.y + work.height <= box.y + 1, "the notice must sit below the work area, not over it");
    assert(box.y + box.height <= 780 + 1);
    const solo = await p.locator(".workbench > .rail").boundingBox(), words = await notice(p, "Codex").locator("p").boundingBox();
    assert(words.x >= solo.x + solo.width, "the rail continues beside the notice");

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
    assert.equal(await p.evaluate(() => window.pairFixture.pending.some(r => r.id === "r3" && r.dismissed)), true);
    assert.deepEqual(await calls(p, "mcp_clients_dismiss"), [{ cmd: "mcp_clients_dismiss", requestId: "r3" }]);
    assert.deepEqual(await calls(p, "mcp_clients_reject"), []);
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
    await p.waitForFunction(() => window.pairFixture.calls.filter(c => c.cmd === "mcp_clients_review").length === 1);
    await choice.getByRole("radio").nth(1).check();
    await p.waitForFunction(() => window.pairFixture.calls.filter(c => c.cmd === "mcp_clients_review").length === 2);
    assert.deepEqual((await calls(p, "mcp_clients_review")).map(c => c.requestId), ["r1", "r2"]);
    await review(p).getByRole("button", { name: "Reject request" }).click();
    await review(p).getByRole("status").getByText("Request from Codex rejected. The assistant can ask again later.").waitFor();
    assert.deepEqual(await calls(p, "mcp_clients_reject"), [{ cmd: "mcp_clients_reject", requestId: "r2" }]);
    assert.equal(await choice.count(), 0, "one request remains");
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    await review(p).waitFor({ state: "hidden" });
    await notice(p, "Codex").waitFor();
    assert.equal(await notice(p, "Codex").getByText("2 requests").count(), 0);
    assert.deepEqual((await calls(p, "mcp_clients_reject")).length, 1, "Close is not a rejection");
    assert.deepEqual(await p.evaluate(() => window.pairFixture.pending.map(r => r.id).sort()), ["r1", "r3"]);
    // In a connection window the notice sits beside the full-height rail and
    // below the workspace, also at 760 by 500.
    const shell = await browser.newPage({ viewport: { width: 760, height: 500 } });
    watch(shell);
    try {
      await shell.addInitScript({ content: [multiHost, pairingFixture].map(fn => "(" + fn.toString() + ")();").join("") });
      await shell.goto(origin);
      await shell.locator(".connection-shell").waitFor();
      await shell.locator(".connection-pane:not([hidden]) .workbench").waitFor();
      await fixture(shell, () => { window.pairFixture.request("s1", "Codex"); window.pairFixture.poll(); });
      await notice(shell, "Codex").waitFor();
      const strip = await notices(shell).boundingBox(), text = await notice(shell, "Codex").locator("p").boundingBox();
      const rail = await shell.locator(".rail:visible").first().boundingBox();
      const pane = await shell.locator(".connection-pane:not([hidden])").boundingBox();
      assert(text.x >= rail.x + rail.width, "the rail must not cover the notice text");
      assert(pane.y + pane.height <= strip.y + 1, "the notice must sit below the workspace");
      assert(strip.y + strip.height <= 500 + 1);
      assert(await shell.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth + 1));
    } finally { await shell.close(); }
    console.log("Assistant request notices passed · none on start, one per assistant, quiet retry, dismiss versus reject, grouped decisions, editor focus kept.");
  } finally { await p.close(); }
}

// Two windows of one app. Headless Chromium reports every page as focused,
// so the check sets which window the operator is using, as the OS would.
const windowInstall = { content: "window.pairFixtureShared = true; window.inUse = true;"
  + "Document.prototype.hasFocus = function () { return window.inUse; };" + install.content };
async function use(active, idle) {
  await idle.evaluate(() => { window.inUse = false; window.dispatchEvent(new Event("blur")); });
  if (active) await active.evaluate(() => { window.inUse = true; window.dispatchEvent(new Event("focus")); });
}
const quiet = async (...pages) => {
  await pages[0].waitForTimeout(800);
  for (const p of pages) assert.equal(await announced(p), "", "only the window in use announces");
};
const heard = (p, words) => p.waitForFunction(w => document.querySelector('.ai-inbox-announcement[aria-live="polite"]')?.textContent === w, words);

export async function verifyAssistantRequestWindows(browser, origin, watch) {
  const context = await browser.newContext({ viewport: { width: 1240, height: 780 } });
  try {
    const a = await context.newPage(), b = await context.newPage();
    for (const p of [a, b]) {
      watch(p);
      await p.addInitScript(windowInstall);
      await p.goto(origin);
      await p.getByRole("button", { name: "New SQL editor", exact: true }).waitFor();
    }
    const pollBoth = () => Promise.all([a, b].map(p => fixture(p, () => window.pairFixture.poll())));

    // An old inbox read in the idle window finishes after the request
    // arrives. It must not write its empty snapshot back to the shared host.
    await use(a, b);
    await fixture(b, () => { window.pairFixture.holdNextInbox = true; window.pairFixture.poll(); });
    await b.waitForFunction(() => typeof window.pairFixture.releaseInbox === "function");
    await fixture(a, () => window.pairFixture.request("w1", "Codex"));
    await fixture(b, () => window.pairFixture.releaseInbox());
    assert.deepEqual(await a.evaluate(() => {
      window.pairFixture.load();
      return window.pairFixture.pending.map(request => request.id);
    }), ["w1"], "Finishing a read erased a newer pairing request");

    // Both windows show the notice. Only the one in use announces it.
    await pollBoth();
    await notice(a, "Codex").waitFor();
    await notice(b, "Codex").waitFor();
    await heard(a, "Codex is requesting access to DataStratum.");
    await quiet(b);

    // Moving to the other window does not repeat what was already announced.
    await use(b, a);
    await quiet(a, b);

    // A request that arrives while the operator is in another app is
    // announced by the window they come back to, and only there.
    await use(null, b);
    await fixture(b, () => window.pairFixture.request("w2", "Claude Code"));
    await pollBoth();
    await notice(a, "Claude Code").waitFor();
    await notice(b, "Claude Code").waitFor();
    await quiet(a, b);
    await use(a, b);
    await heard(a, "Claude Code is requesting access to DataStratum.");
    await quiet(b);

    // A dismissal in one window removes the notice from the other at its next poll.
    await notice(a, "Claude Code").getByRole("button", { name: "Dismiss", exact: true }).click();
    await notice(a, "Claude Code").waitFor({ state: "hidden" });
    await fixture(b, () => window.pairFixture.poll());
    await notice(b, "Claude Code").waitFor({ state: "hidden" });
    assert(await b.evaluate(() => window.pairFixture.pending.some(r => r.id === "w2" && r.dismissed)), "the request still waits");

    // A decision in one window removes the notice from the other too. The
    // outcome is announced only where the decision was made.
    await notice(a, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(a).waitFor();
    await review(a).getByRole("button", { name: "Reject request" }).click();
    await review(a).waitFor({ state: "hidden" });
    await heard(a, "Request from Codex rejected. The assistant can ask again later.");
    await fixture(b, () => window.pairFixture.poll());
    await notice(b, "Codex").waitFor({ state: "hidden" });
    assert.equal(await notices(b).count(), 0);
    await quiet(b);
    assert.deepEqual((await calls(b, "mcp_clients_reject")).map(c => c.requestId), ["w1"]);
    console.log("Assistant request windows passed · shown in every window, announced once where the operator is, dismissal and decision cleared everywhere.");
  } finally { await context.close(); }
}

// A pending request is the assistant's, not unfinished work in the window:
// it never makes closing ask. When the window does ask, the close question
// sits above the pairing review, and neither hides the other or the notice.
export async function verifyAssistantRequestClose(browser, origin, watch) {
  const p = await browser.newPage({ viewport: { width: 1240, height: 780 } });
  watch(p);
  try {
    await p.addInitScript(closeReviewHost);
    await p.addInitScript(install);
    await p.goto(origin);
    await p.getByRole("button", { name: "New SQL editor", exact: true }).click();
    await fixture(p, () => { window.pairFixture.request("c1", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByLabel("Six-digit code").fill("135");
    await p.waitForTimeout(600);
    assert.notEqual(await p.evaluate(() => window.closeReview.pending()), true, "a pending request or a half-typed code does not block closing");

    // Unfinished SQL makes the window ask. The question opens above the review and takes focus.
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    const input = p.locator(".sql-document:visible textarea.inputarea").first();
    await input.focus();
    await p.keyboard.insertText("SELECT 1");
    await p.waitForFunction(() => window.closeReview.pending() === true);
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    const code = review(p).getByLabel("Six-digit code");
    await p.waitForFunction(() => document.activeElement?.getAttribute("inputmode") === "numeric");
    await fixture(p, () => window.closeReview.trigger({ ticket: "close-1", quit: false, windows: 1 }));
    const question = p.getByRole("dialog", { name: "Close this window?" });
    await question.waitFor();
    const top = async dialog => dialog.evaluate(d => {
      const r = d.getBoundingClientRect();
      return d.contains(document.elementFromPoint(r.x + r.width / 2, r.y + 12)) && d.contains(document.activeElement);
    });
    assert(await top(question), "the close question is on top and has focus");
    await question.getByRole("button", { name: "Keep editing" }).click();
    await question.waitFor({ state: "hidden" });
    assert.deepEqual(await p.evaluate(() => window.closeReview.decisions()), [{ ticket: "close-1", discard: false }]);
    assert(await top(review(p)), "the review is back on top with focus");
    assert(await code.evaluate(el => el === document.activeElement), "focus returns to the code");

    // A request that arrives while the question is open waits behind it.
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    await review(p).waitFor({ state: "hidden" });
    await fixture(p, () => window.closeReview.trigger({ ticket: "close-2", quit: true, windows: 2 }));
    const quit = p.getByRole("dialog", { name: "Quit DataStratum?" });
    await quit.waitFor();
    await fixture(p, () => { window.pairFixture.request("c2", "Claude Code"); window.pairFixture.poll(); });
    await notice(p, "Claude Code").waitFor();
    assert(await top(quit), "a new request does not cover the close question or take its focus");
    assert.equal(await review(p).count(), 0, "no review opens by itself");
    await quit.getByRole("button", { name: "Keep editing" }).click();
    await quit.waitFor({ state: "hidden" });

    // The close check warning takes its own row above the notices.
    await p.evaluate(() => {
      const warning = Object.assign(document.createElement("div"), { className: "window-work-warning", role: "alert", textContent: "Save your work before closing." });
      document.querySelector("#root").insertBefore(warning, document.querySelector("#root > .ai-request-notices"));
    });
    const warning = await p.locator(".window-work-warning").boundingBox(), row = await notices(p).boundingBox();
    assert(warning.y + warning.height <= row.y + 1, "the close warning does not cover the notices");
    assert(row.y + row.height <= 780 + 1);
    console.log("Assistant requests and closing passed · a pending request never blocks closing, the close question sits above the review and returns focus to it, the warning keeps its own row.");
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
    // A waiting request gets its code only now; focus moves to the code field.
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    await p.waitForFunction(() => document.activeElement?.getAttribute("inputmode") === "numeric");
    await review(p).getByText(/3 attempts left for this request · Code expires in \d:\d\d · Request ends in \d:\d\d/).waitFor();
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
    assert.deepEqual(await calls(p, "mcp_clients_review"), [{ cmd: "mcp_clients_review", requestId: "r1" }]);
    assert.deepEqual(await calls(p, "mcp_clients_confirm"), [
      { cmd: "mcp_clients_confirm", requestId: "r1", code: true }, { cmd: "mcp_clients_confirm", requestId: "r1", code: true }]);
    assert(await p.evaluate(() => document.activeElement?.textContent?.includes("AI integrations")), "focus returns to AI integrations");

    // Escape closes the review and keeps the request. Reopening a request whose
    // code is showing creates no new code until the operator asks for one.
    await fixture(p, () => { window.pairFixture.request("r2", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByText(/shows a six-digit code/).waitFor();
    await p.keyboard.press("Escape");
    await review(p).waitFor({ state: "hidden" });
    await notice(p, "Codex").waitFor();
    assert.deepEqual(await calls(p, "mcp_clients_reject"), []);
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByText(/shows a six-digit code/).waitFor();
    assert.equal((await calls(p, "mcp_clients_review")).filter(c => c.requestId === "r2").length, 1);
    await review(p).getByRole("button", { name: "Show the code again" }).click();
    await p.waitForFunction(() => window.pairFixture.calls.filter(c => c.cmd === "mcp_clients_review" && c.requestId === "r2").length === 2);
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    await fixture(p, () => { window.pairFixture.end("r2"); window.pairFixture.poll(); });
    await notice(p, "Codex").waitFor({ state: "hidden" });

    // The review closes itself on each outcome with a short message.
    const outcomes = [
      ["rejected", "Request from Codex rejected. The assistant can ask again later."],
      ["attempts", "The request from Codex ended after too many incorrect codes, or a new code was asked for too often."],
      ["expired", "The request from Codex expired. The assistant can ask again."],
      ["disconnected", "Codex disconnected before pairing finished."],
      ["paired-elsewhere", "Codex is paired. It has no database access until you grant it in AI integrations."],
      // Without a report from the host the review waits briefly, then says only that the request ended.
      ["unreported", "The request from Codex ended. The assistant can ask again."],
    ];
    for (const [id, message] of outcomes) {
      await fixture(p, id => { window.pairFixture.request(id, "Codex", id === "expired" ? { remainingSeconds: 3 } : {}); window.pairFixture.poll(); }, id);
      await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
      await review(p).getByText(/shows a six-digit code/).waitFor();
      if (id === "rejected") await review(p).getByRole("button", { name: "Reject request" }).click();
      else if (id === "attempts") for (const left of [2, 1, 0]) {
        await code.fill("111111");
        await review(p).getByRole("button", { name: "Confirm pairing" }).click();
        if (left) await review(p).getByRole("alert").getByText(`The code did not match. ${left} attempts remain.`).waitFor();
      }
      else if (id === "expired") {
        await review(p).getByText(/Request ends in 0:00/).waitFor();
        await fixture(p, () => { window.pairFixture.end("expired", false, "expired"); window.pairFixture.poll(); });
      } else await fixture(p, id => { window.pairFixture.end(id, id === "paired-elsewhere", id === "unreported" ? null : undefined); window.pairFixture.poll(); }, id);
      await review(p).waitFor({ state: "hidden" });
      await notices(p).getByText(message, { exact: true }).waitFor();
    }
    assert.deepEqual((await calls(p, "mcp_clients_reject")).map(c => c.requestId), ["rejected"]);

    // A failed request to show the code can be retried; nothing is decided.
    await fixture(p, () => { window.pairFixture.reviewFails = true; window.pairFixture.request("r9", "Codex"); window.pairFixture.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByText("DataStratum could not ask the assistant to show its code.").waitFor();
    assert(await review(p).getByRole("button", { name: "Close", exact: true }).evaluate(e => e === document.activeElement), "focus never starts on Reject");
    assert(await review(p).getByLabel("Six-digit code").isDisabled());
    await fixture(p, () => { window.pairFixture.reviewFails = false; });
    await review(p).getByRole("button", { name: "Show the code again" }).click();
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    assert.equal(await p.evaluate(() => window.pairFixture.pending.some(r => r.id === "r9")), true);

    // When the chosen request ends, nothing else is chosen under the pointer:
    // a click meant for its Reject button can never reject another request.
    await fixture(p, () => { const f = window.pairFixture; f.end("r9", false, "disconnected"); for (const id of ["g1", "g2", "g3"]) f.request(id, "Codex"); f.calls = []; f.poll(); });
    await notice(p, "Codex").getByRole("button", { name: "Review request" }).click();
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    const chosen = (await calls(p, "mcp_clients_review"))[0].requestId;
    const numbered = async () => (await review(p).locator(".ai-pairing-choice label").allInnerTexts()).map(t => t.trim());
    const before = await numbered();
    assert(before.length === 3 && before.every(label => /^Request \d+$/.test(label)), "requests carry the host's arrival number");
    // The typed code never reaches the DOM as an attribute or markup.
    await review(p).getByLabel("Six-digit code").pressSequentially("13579");
    assert.equal(await review(p).getByLabel("Six-digit code").getAttribute("value"), null);
    assert(!(await p.evaluate(() => document.body.innerHTML.includes("13579"))), "the typed code is not in the markup");
    const reject = review(p).getByRole("button", { name: "Reject request" }), at = await reject.boundingBox();
    await p.mouse.move(at.x + at.width / 2, at.y + at.height / 2);
    await fixture(p, id => { window.pairFixture.end(id, false, "expired"); window.pairFixture.poll(); }, chosen);
    await review(p).getByText("Choose a request to continue.").waitFor();
    await review(p).getByText("The request from Codex expired. The assistant can ask again.").waitFor();
    const left = review(p).getByRole("group", { name: "2 requests from Codex" });
    const after = await numbered();
    assert(after.length === 2 && after.every(label => before.includes(label)), "numbers stay the same when a request ends");
    assert.equal(await reject.count(), 0, "no request is chosen, so nothing can be rejected");
    assert.equal(await left.getByRole("radio", { checked: true }).count(), 0);
    assert(await left.getByRole("radio").first().evaluate(e => e === document.activeElement), "focus moves to the choice");
    await p.mouse.down(); await p.mouse.up();
    assert.deepEqual(await calls(p, "mcp_clients_reject"), []);
    await left.getByRole("radio").nth(1).check();
    await review(p).getByText(/A DataStratum window opened by Codex shows a six-digit code/).waitFor();
    await reject.click();
    const rejected = (await calls(p, "mcp_clients_reject")).map(c => c.requestId);
    assert.equal(rejected.length, 1);
    assert(rejected[0] !== chosen && ["g1", "g2", "g3"].includes(rejected[0]), "only the request the operator chose is rejected");
    await review(p).getByText("Choose a request to continue.").waitFor();
    assert.equal(await review(p).getByRole("group", { name: "1 request from Codex" }).getByRole("radio").count(), 1);
    await review(p).getByRole("button", { name: "Close", exact: true }).click();
    assert.equal(await p.evaluate(() => window.pairFixture.pending.length), 1);

    // While the host pauses pairing, its message is shown and the request stays.
    await fixture(p, () => { const f = window.pairFixture; f.pairingPaused = true; f.request("pz", "Zed"); f.poll(); });
    await notice(p, "Zed").getByRole("button", { name: "Review request" }).click();
    await review(p).getByRole("alert").getByText("Pairing is paused after 10 incorrect codes in 10 minutes. Try again once the oldest is 10 minutes old.", { exact: true }).waitFor();
    assert.equal(await p.evaluate(() => window.pairFixture.pending.some(r => r.id === "pz")), true);
    await fixture(p, () => { const f = window.pairFixture; f.pairingPaused = false; f.end("pz", false, "rejected"); f.poll(); });
    await review(p).waitFor({ state: "hidden" });

    // A request that has shown all its codes ends when asked for another.
    await fixture(p, () => { const f = window.pairFixture; f.request("c5", "Cursor", { codes: 5 }); f.poll(); });
    await notice(p, "Cursor").getByRole("button", { name: "Review request" }).click();
    await notices(p).getByText("The request from Cursor ended after too many incorrect codes, or a new code was asked for too often.").waitFor();
    await review(p).waitFor({ state: "hidden" });
    console.log("Assistant request review passed · keyboard-only review, attempts and time, Escape keeps the request, closes on confirm, reject, expiry and disconnect, no auto-choice after the chosen request ends, no code in the renderer or markup.");
  } finally { await p.close(); }
}

export async function verifyAssistantDashboard(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    await fixture(p, () => {
      const f = window.pairFixture, verified = "a".repeat(64), expiresAt = new Date(Date.now() + 3600000).toISOString();
      // Codex registered first and is connected; Claude Code is offline.
      f.clients.push(
        { id: "codex-old", label: "Codex", keyFingerprint: "d".repeat(58) + "old001", clientKeyFingerprint: verified, connected: false, status: "disconnected", grant: null },
        { id: "codex-now", label: "Codex", keyFingerprint: "d".repeat(58) + "now002", clientKeyFingerprint: verified, connected: true, status: "paired", grant: null },
        { id: "claude", label: "Claude Code", keyFingerprint: "e".repeat(58) + "cla003", clientKeyFingerprint: "b".repeat(64), connected: false, status: "disconnected", grant: null },
      );
      f.access["codex-now"] = [{ id: "grant-sales", clientId: "codex-now", sqlGrantId: "sql-sales", expiresAt, operations: ["list_objects", "execute_read_query"],
        scope: { connectionName: "Warehouse", database: "sales", engine: "postgresql", environment: "development", role: "reader" },
        options: { capabilities: ["schema", "sql"], objects: null, automaticRelease: false, minutes: 60 } }];
      f.sql["codex-now"] = [{ id: "sql-sales", clientId: "codex-now", expiresAt, status: "active", automaticRelease: false }];
      // Activity lines as the host writes them, with id prefixes only.
      const at = new Date(Date.now() - 120000).toISOString();
      // Claude Code keeps access remembered until revoked while it is offline.
      f.persistent.push({ id: "remember-claude", clientId: "claude", connectionName: "Warehouse", database: "sales", engine: "postgresql",
        environment: "development", active: false, paused: false, databases: [], future: false });
      f.activity.push("Retention removed 12 earlier activity row(s) and 3 SQL journal row(s), older than 30 days or beyond 4 MiB. Grant summaries keep their totals.",
        "Summary · Grant grant-sa · Client codex-no · 4 disclosure(s) · 1200 row(s) · 52428 bytes · first 2026-12-01T09:00:00.000Z · last 2026-12-16T18:30:00.000Z",
        "Summary · Grant 0ldgrant · Client gone0000 · 1 disclosure(s) · 1 row(s) · 64 bytes · first 2026-11-20T09:00:00.000Z · last 2026-11-20T09:05:00.000Z",
        at + " · Client codex-no · Pairing confirmed",
        at + " · Client codex-no · Reviewed catalog discovery approved · Grant grant-sa · Profile warehous r1 · 3 column(s)",
        "registration revoked");
      f.request("p1", "Cursor");
    });
    await p.getByRole("button", { name: "AI integrations", exact: true }).first().click();
    const page = p.locator(".ai-integrations");
    for (const name of ["Pending requests", "Assistants · 2", "Active sessions · 1", "Database grants · 1", "Recent activity"])
      await page.getByRole("heading", { name, exact: true }).waitFor();
    // Cards present when the list opens are ordered by name once; later
    // arrivals are added at the end, so nothing moves under the pointer.
    const order = () => page.locator("article.ai-assistant h3").allInnerTexts();
    assert.deepEqual(await order(), ["Claude Code", "Codex"]);
    // Assistant sign-in is off here: nobody is trusted, and no card says so.
    await page.getByRole("heading", { name: "Trusted assistants · 0", exact: true }).waitFor();
    assert.equal(await page.locator("article.ai-assistant").getByText(/trust/i).count(), 0, "a paired assistant is not a trusted one");
    const codex = page.getByRole("article", { name: "Codex" });
    const fact = async (name, value) => assert.equal(await codex.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: name }) }).locator("dd").innerText(), value);
    await fact("Active sessions", "1");
    await fact("Databases", "Warehouse / sales");
    await fact("Permissions", "Schema · Read-only SQL");
    await fact("Result sharing", "Held for your review");
    const claude = page.getByRole("article", { name: "Claude Code" });
    await claude.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Active sessions" }) }).getByText("None", { exact: true }).waitFor();
    assert.equal(await claude.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Remembered access" }) }).locator("dd").innerText(),
      "Warehouse / sales\nResumes without asking you when Claude Code reconnects with its saved key. Pause or Forget to stop that.", "remembered access is shown, not None");
    // Last activity comes from the host's recent activity lines for exactly
    // this assistant's client ids; without such a line the row says so.
    const lastActivity = card => card.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Last activity" }) }).locator("dd");
    const codexAt = await p.evaluate(() => window.pairFixture.activity.filter(line => /^\S+ · Client codex-no · /.test(line) && !line.startsWith("Summary")).at(-1).split(" · ")[0]);
    assert.equal(await lastActivity(codex).locator("time").getAttribute("datetime"), codexAt);
    assert.match(await lastActivity(codex).innerText(), /\d{1,2}:\d{2}/);
    assert.equal(await lastActivity(claude).innerText(), "None in recent activity");
    const before = await claude.evaluate(card => card.getBoundingClientRect().height);
    await fixture(p, () => { window.pairFixture.activity.push(new Date().toISOString() + " · Client claude · Assistant paused"); window.pairFixture.poll(); });
    await lastActivity(claude).locator("time").waitFor();
    assert.equal(await claude.evaluate(card => card.getBoundingClientRect().height), before, "the card keeps its height when activity appears");
    await fixture(p, () => { window.pairFixture.activity.pop(); window.pairFixture.poll(); });
    await lastActivity(claude).getByText("None in recent activity", { exact: true }).waitFor();
    // Remembered access can be paused while the assistant is offline.
    await claude.getByRole("button", { name: "Pause access" }).click();
    await claude.getByRole("button", { name: "Resume access" }).waitFor();
    await claude.getByText("Paused", { exact: true }).waitFor();
    await claude.getByRole("button", { name: "Resume access" }).click();
    await claude.getByRole("button", { name: "Pause access" }).waitFor();
    assert.deepEqual((await calls(p, "mcp_client_pause")).map(c => [c.clientId, c.paused]), [["claude", true], ["claude", false]]);
    await p.evaluate(() => { window.pairFixture.calls = []; });
    // The review's probe: the pointer rests on Claude Code's Pause access
    // while Claude Code connects. The card stays, so the click pauses it.
    const rows = await claude.locator(".ai-assistant-facts > div").count();
    const spot = await claude.getByRole("button", { name: "Pause access" }).boundingBox();

    await p.mouse.move(spot.x + spot.width / 2, spot.y + spot.height / 2);
    await fixture(p, () => { Object.assign(window.pairFixture.clients.find(c => c.id === "claude"), { connected: true, status: "paired" }); window.pairFixture.poll(); });
    await claude.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Active sessions" }) }).getByText("1", { exact: true }).waitFor();
    assert.deepEqual(await order(), ["Claude Code", "Codex"]);
    assert.equal(await claude.locator(".ai-assistant-facts > div").count(), rows, "a card keeps its rows when the assistant connects");
    const under = await p.evaluate(([x, y]) => { const e = document.elementFromPoint(x, y)?.closest("button");
      return e ? [e.closest(".ai-assistant")?.querySelector("h3")?.textContent, e.querySelector(".ai-steady > span")?.textContent ?? e.textContent] : null; }, [spot.x + spot.width / 2, spot.y + spot.height / 2]);
    assert.deepEqual(under, ["Claude Code", "Pause access"], "the pointer is still on the button it rested on");
    await p.mouse.down(); await p.mouse.up();
    await claude.getByRole("button", { name: "Resume access" }).waitFor();
    assert.deepEqual((await calls(p, "mcp_client_pause")).map(c => [c.clientId, c.paused]), [["claude", true]], "only the card under the pointer");
    await page.getByRole("status").getByText("Paused access for Claude Code. New conversations that you pair later are not paused.").waitFor();
    await claude.getByRole("button", { name: "Resume access" }).click();
    await claude.getByRole("button", { name: "Pause access" }).waitFor();
    await p.evaluate(() => { window.pairFixture.calls = []; });
    // A paused card keeps its height, so cards below do not move.
    const height = await claude.evaluate(card => card.getBoundingClientRect().height);
    await claude.getByRole("button", { name: "Pause access" }).click();
    await claude.getByRole("button", { name: "Resume access" }).waitFor();
    assert.equal(await claude.evaluate(card => card.getBoundingClientRect().height), height, "pausing keeps the card's height");
    await claude.getByRole("button", { name: "Resume access" }).click();
    await claude.getByRole("button", { name: "Pause access" }).waitFor();
    await p.evaluate(() => { window.pairFixture.calls = []; });

    // The review's insertion probe: an assistant whose name sorts first pairs
    // while the pointer rests on Codex's Pause access. It is added at the end.
    await codex.getByRole("button", { name: "Pause access" }).scrollIntoViewIfNeeded();
    const codexPause = await codex.getByRole("button", { name: "Pause access" }).boundingBox();
    await p.mouse.move(codexPause.x + codexPause.width / 2, codexPause.y + codexPause.height / 2);
    await fixture(p, () => { window.pairFixture.clients.push({ id: "aider", label: "Aider", keyFingerprint: "c".repeat(58) + "aid004", clientKeyFingerprint: null, connected: true, status: "paired", grant: null }); window.pairFixture.poll(); });
    const aider = page.getByRole("article", { name: "Aider" });
    await aider.waitFor();
    assert.deepEqual(await order(), ["Claude Code", "Codex", "Aider"], "a new assistant is added at the end");
    await p.mouse.down(); await p.mouse.up();
    await codex.getByRole("button", { name: "Resume access" }).waitFor();
    assert.deepEqual((await calls(p, "mcp_client_pause")).map(c => [c.clientId, c.paused]), [["codex-now", true]], "the click pauses the card under the pointer");
    await codex.getByRole("button", { name: "Resume access" }).click();
    await codex.getByRole("button", { name: "Pause access" }).waitFor();
    await p.evaluate(() => { window.pairFixture.calls = []; });
    // An assistant that leaves the host's list while the pointer is in the
    // list stays as an ended placeholder until the pointer and focus leave.
    await fixture(p, () => { const f = window.pairFixture; f.clients = f.clients.filter(c => c.id !== "aider"); f.poll(); });
    await page.getByRole("heading", { name: "Assistants · 2", exact: true }).waitFor();
    await aider.locator(".ai-access-tag").getByText("Ended", { exact: true }).waitFor();
    assert(await aider.getByRole("button", { name: /Manage permissions/ }).isDisabled());
    await p.mouse.move(2, 2);
    await p.evaluate(() => document.activeElement instanceof HTMLElement && document.activeElement.blur());
    await aider.waitFor({ state: "detached" });
    assert.deepEqual(await order(), ["Claude Code", "Codex"]);
    await fixture(p, () => { Object.assign(window.pairFixture.clients.find(c => c.id === "claude"), { connected: false, status: "disconnected" }); window.pairFixture.poll(); });
    await claude.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Active sessions" }) }).getByText("None", { exact: true }).waitFor();
    await page.getByRole("region", { name: "Approvals inbox" }).getByText("Cursor").waitFor();
    // Recent activity names the assistant, the database and the time.
    const events = page.locator("ol.ai-events > li");
    assert.equal(await events.count(), 3);
    assert.equal(await events.nth(0).innerText(), "registration revoked", "a line in another form is shown as it is");
    assert.match(await events.nth(1).innerText(), /^Reviewed catalog discovery approved\s+.*\d{1,2}:\d{2}.*\nCodex · Warehouse \/ sales · 3 columns$/);
    assert.match(await events.nth(2).innerText(), /^Pairing confirmed\s+.*\d{1,2}:\d{2}.*\nCodex$/);
    assert(await events.nth(2).locator("time[datetime]").count() === 1);
    // Totals and retention read without internal names.
    const totals = page.getByRole("list", { name: "What each assistant received" }).getByRole("listitem");
    assert.equal(await totals.count(), 2);
    assert.match(await totals.nth(0).innerText(), /^Codex\s+Dec 1 to Dec 16\nWarehouse \/ sales · Shared 4 times · 1,200 rows · 51\.2 KB$/);
    assert.match(await totals.nth(1).innerText(), /^An assistant that is no longer listed\s+Nov 20\nAccess that has ended · Shared 1 time · 1 row · 64 bytes$/);
    await page.getByText("History older than 30 days, or beyond 4 MiB, was removed: 12 events and 3 SQL result records. The totals above still include them.", { exact: true }).waitFor();
    assert.equal(await page.locator(".ai-integrations").getByText(/Retention removed|Summary ·|disclosure\(s\)|journal/).count(), 0);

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
    // A button acts only if the host still reports the state it was drawn
    // for: Codex was paused elsewhere just before the click.
    await p.evaluate(() => { window.pairFixture.calls = []; });
    await p.evaluate(() => {
      window.pairFixture.paused["codex-now"] = true;
      [...document.querySelectorAll(".ai-assistant")].find(card => card.querySelector("h3")?.textContent === "Codex")
        .querySelectorAll("button").forEach(button => { if (button.querySelector(".ai-steady > span")?.textContent === "Pause access") button.click(); });
    });
    await page.getByText("Codex changed before your click. Nothing was paused. Check its status and try again.").waitFor();
    assert.deepEqual(await calls(p, "mcp_client_pause"), [], "nothing is sent for a stale button");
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
    await page.getByRole("status").getByText("Codex was forgotten. Its sessions, grants and remembered access ended. To connect again it must ask, and you confirm a new code.").waitFor();
    // Focus returns to the card's heading after Forget.
    await p.waitForFunction(() => document.activeElement?.tagName === "H3" && document.activeElement.textContent === "Codex");
    // Every conversation of the assistant that is not revoked yet is revoked, connected or not.
    assert.deepEqual((await calls(p, "mcp_clients_revoke")).map(c => c.clientId), ["codex-old", "codex-now"]);
    const activeSessions = codex.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Active sessions" }) });
    await activeSessions.getByText("None", { exact: true }).waitFor();
    assert(await codex.getByRole("button", { name: "Pause access" }).isDisabled(), "with no session and nothing remembered there is nothing to pause");
    await page.getByRole("heading", { name: "Active sessions · 0", exact: true }).waitFor();

    // Three more conversations, and a revoke failing in each of the two places it can on the
    // host. codex-two's fails while saving the end of the conversation: its sessions and
    // grants have ended, and the next read finishes it. codex-four's never starts: it keeps
    // its session and remembered access, and nothing retries it. codex-three, disconnected
    // with remembered access, is revoked. The notice counts both failures, and the list shows
    // what is left: codex-four, still connected.
    await fixture(p, () => {
      const f = window.pairFixture, verified = "a".repeat(64);
      f.clients.push(
        { id: "codex-two", label: "Codex", keyFingerprint: "d".repeat(58) + "two004", clientKeyFingerprint: verified, connected: true, status: "paired", grant: null },
        { id: "codex-three", label: "Codex", keyFingerprint: "d".repeat(58) + "thr005", clientKeyFingerprint: verified, connected: false, status: "disconnected", grant: null },
        { id: "codex-four", label: "Codex", keyFingerprint: "d".repeat(58) + "fou006", clientKeyFingerprint: verified, connected: true, status: "paired", grant: null },
      );
      const remembered = (id, clientId) => ({ id, clientId, connectionName: "Warehouse", database: "orders", engine: "postgresql",
        environment: "development", active: false, paused: false, databases: [], future: false });
      f.persistent.push(remembered("remember-codex", "codex-three"), remembered("remember-four", "codex-four"));
      f.failRevoke = "codex-two";
      f.failStart = "codex-four";
      f.calls = f.calls.filter(c => c.cmd !== "mcp_clients_revoke");
      window.dispatchEvent(new Event("focus"));
    });
    await activeSessions.getByText("2", { exact: true }).waitFor();
    await codex.getByRole("button", { name: "Forget assistant…" }).click();
    await forget.getByRole("button", { name: "Forget assistant" }).click();
    await page.getByRole("status").getByText("Codex was not fully forgotten: 2 of 3 revokes failed. The list shows what is left. Choose Forget assistant again if anything is.", { exact: true }).waitFor();
    assert.deepEqual((await calls(p, "mcp_clients_revoke")).map(c => c.clientId), ["codex-two", "codex-three", "codex-four"]);
    assert.equal(await calls(p, "mcp_access_forget").then(list => list.length), 0);
    await activeSessions.getByText("1", { exact: true }).waitFor();
    const codexStates = () => fixture(p, () => window.pairFixture.clients.filter(c => ["codex-two", "codex-three", "codex-four"].includes(c.id)).map(c => [c.id, c.status, c.connected]));
    assert.deepEqual(await codexStates(), [["codex-two", "revoked", false], ["codex-three", "revoked", false], ["codex-four", "paired", true]]);
    assert.deepEqual(await fixture(p, () => window.pairFixture.persistent.map(item => item.id)), ["remember-claude", "remember-four"]);
    assert.equal(await page.getByText("Codex was forgotten.", { exact: false }).count(), 0);
    // Nothing retries codex-four's revoke: the person chooses Forget again, and nothing is left.
    await fixture(p, () => {
      const f = window.pairFixture;
      f.failStart = null;
      f.calls = f.calls.filter(c => c.cmd !== "mcp_clients_revoke");
    });
    await codex.getByRole("button", { name: "Forget assistant…" }).click();
    await forget.getByRole("button", { name: "Forget assistant" }).click();
    await page.getByRole("status").getByText("Codex was forgotten. Its sessions, grants and remembered access ended. To connect again it must ask, and you confirm a new code.").waitFor();
    assert.deepEqual((await calls(p, "mcp_clients_revoke")).map(c => c.clientId), ["codex-four"]);
    await activeSessions.getByText("None", { exact: true }).waitFor();
    assert.deepEqual(await codexStates(), [["codex-two", "revoked", false], ["codex-three", "revoked", false], ["codex-four", "revoked", false]]);
    assert.deepEqual(await fixture(p, () => window.pairFixture.persistent.map(item => item.id)), ["remember-claude"]);
    assert(await codex.getByRole("button", { name: "Forget assistant…" }).isDisabled(), "nothing of Codex is left to forget");
    await page.getByRole("heading", { name: "Active sessions · 0", exact: true }).waitFor();

    await page.getByRole("button", { name: "Claude Code · Manage permissions" }).click();
    await page.getByRole("button", { name: "← All assistants" }).click();
    await page.getByRole("heading", { name: "Assistants · 2", exact: true }).waitFor();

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
    console.log("Assistant dashboard passed · assistants first, nobody trusted while sign-in is off, sessions, grants, pause online and remembered offline, remembered access, stable order, activity totals, forget and 760 by 500.");
  } finally { await p.close(); }
}
