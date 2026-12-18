import assert from "node:assert/strict";
import { installSqlFixture } from "../scripts/sql-workspace-browser.mjs";

// The host's part of assistant sign-in, at the renderer's real entry point.
// It checks the digits the operator typed, as the desktop does, and records
// only whether a code arrived, never its digits.
export function trustFixture() {
  const native = window.__TAURI_INTERNALS__, base = native.invoke.bind(native);
  const now = () => Math.floor(Date.now() / 1000);
  const f = window.trustFixture = {
    status: "off", message: null, warning: null, logins: [], trusts: [], ended: [], storeError: null,
    clients: [], access: {}, calls: [], fails: new Set(), unsaved: false, reads: 0,
    login(id, clientName, extra = {}) { f.logins.push({ id, clientName, redirectPort: 53122, remainingSeconds: 300, attemptsLeft: 3, ...extra }); },
    trust(id, clientName, trust, sessions = [], extra = {}) {
      f.trusts.push({ id, clientName, trust, createdAt: now() - 600, expiresAt: trust === "day" ? now() + 85800 : null,
        disabled: false, removalPending: false, restartRestores: false, sessions: [], ...extra });
      for (const s of sessions) f.session(id, s);
    },
    // Each session of a trust is its own client, paired and with no grant.
    session(trustId, id, { used = true } = {}) {
      const t = f.trusts.find(item => item.id === trustId);
      t.sessions.push({ id, openedAt: now() - 60, busy: false });
      if (used) f.clients.push({ id: "client-" + id, label: t.clientName, keyFingerprint: "f".repeat(58) + id.padStart(6, "0").slice(-6), clientKeyFingerprint: null,
        connected: true, status: "paired", grant: null, signedIn: { trustId, sessionId: id } });
    },
    endSession(id) {
      const t = f.trusts.find(item => item.sessions.some(s => s.id === id));
      if (!t) return false;
      t.sessions = t.sessions.filter(s => s.id !== id);
      f.clients = f.clients.filter(c => c.signedIn?.sessionId !== id);
      if (t.trust === "sessionOnly") f.trusts = f.trusts.filter(item => item !== t);
      return true;
    },
    poll() { window.dispatchEvent(new Event("focus")); },
  };
  const endpoint = () => ({ status: f.status, port: f.status === "off" ? null : 53121,
    url: f.status === "on" ? "http://127.0.0.1:53121/mcp" : null, message: f.message, warning: f.warning });
  native.invoke = async (cmd, a = {}) => {
    if (cmd === "mcp_assistants_state") {
      f.reads++;
      if (f.fails.has(cmd)) throw "unavailable";
      return structuredClone({ endpoint: endpoint(), logins: f.logins, trusts: f.trusts, ended: f.ended, storeError: f.storeError });
    }
    if (cmd.startsWith("mcp_assistants_")) {
      f.calls.push({ cmd, ...a, ...("typedCode" in a && { typedCode: /^\d{6}$/.test(a.typedCode) }) });
      if (f.fails.has(cmd)) throw "unavailable";
      if (cmd === "mcp_assistants_endpoint_set") {
        if (!a.enabled) { for (const t of f.trusts) for (const s of [...t.sessions]) f.endSession(s.id); f.logins = []; }
        Object.assign(f, { status: a.enabled ? f.next ?? "on" : "off", message: a.enabled ? f.nextMessage ?? null : null, warning: a.enabled ? f.nextWarning ?? null : null });
        return endpoint();
      }
      if (cmd === "mcp_assistants_end_session") return f.endSession(a.id);
      if (cmd === "mcp_assistants_login_deny") { f.logins = f.logins.filter(l => l.id !== a.id); return null; }
      if (cmd === "mcp_assistants_revoke_trust") {
        const t = f.trusts.find(item => item.id === a.id);
        if (!t) return null;
        for (const s of [...t.sessions]) f.endSession(s.id);
        if (f.unsaved) {
          Object.assign(t, { disabled: true, removalPending: true, restartRestores: true });
          throw "Revoked for now, but DataStratum could not save the revocation. Keep DataStratum open until it is removed, or it may return after a restart.";
        }
        f.trusts = f.trusts.filter(item => item !== t);
        f.ended.unshift({ trustId: t.id, sessionId: null, clientName: t.clientName, reason: "operator", at: now() });
        return null;
      }
      const l = f.logins.find(item => item.id === a.id);
      if (!l) return { kind: "ended" };
      if (a.typedCode !== "135790") {
        if (!--l.attemptsLeft) f.logins = f.logins.filter(item => item !== l);
        return { kind: "wrongCode", attemptsLeft: l.attemptsLeft };
      }
      f.logins = f.logins.filter(item => item !== l);
      f.trust("trust-" + l.id, l.clientName, a.trust);
      return { kind: "approved" };
    }
    const connected = f.clients.filter(c => c.connected);
    if (cmd === "mcp_inbox") return { paired: connected.length, pending: 0, pairing: [], pairingEnded: [], clients: connected.map(c => ({
      clientId: c.id, clientLabel: c.label, paused: false, queryCount: 0, sessionAllowances: [], verificationKey: c.keyFingerprint, contextRequests: 0,
      catalog: null, access: f.access[c.id] ?? [], sets: [], sql: [], pendingSql: 0, requests: [] })) };
    if (cmd === "mcp_clients_state") return structuredClone({ configuration: null, message: "", pending: [], clients: f.clients, persistent: [], activity: [], changeReceipts: [] });
    if (cmd === "mcp_preferences_list") return [];
    if (cmd === "mcp_clients_revoke") { f.calls.push({ cmd, ...a }); throw "not expected"; }
    return base(cmd, a);
  };
}

const install = { content: [installSqlFixture, trustFixture].map(fn => "(" + fn.toString() + ")();").join("") };
async function open(browser, origin, watch, viewport = { width: 1240, height: 780 }) {
  const p = await browser.newPage({ viewport });
  watch(p);
  await p.addInitScript(install);
  await p.goto(origin);
  return p;
}
const notices = p => p.getByRole("region", { name: "Assistant requests" });
const review = p => p.getByRole("dialog", { name: /^Review sign-in from/ });
const trusted = p => p.getByRole("region", { name: /^Trusted assistants/ });
const trustOf = (p, name) => trusted(p).getByRole("list", { name: "Trusted assistants" }).locator(":scope > li").filter({ hasText: name });
const calls = (p, cmd) => p.evaluate(c => window.trustFixture.calls.filter(call => call.cmd === c), cmd);
const host = (p, fn, arg) => p.evaluate(fn, arg);
const integrations = p => p.getByRole("button", { name: "AI integrations", exact: true }).first().click();

export async function verifyAssistantSignIn(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    // Off by default: nothing is turned on or asked for until the operator acts.
    await integrations(p);
    await trusted(p).getByText("Sign-in off", { exact: true }).waitFor();
    await trusted(p).getByText("No assistant is trusted. Each conversation pairs with a code.").waitFor();
    assert.deepEqual(await host(p, () => window.trustFixture.calls), []);
    assert.equal(await notices(p).count(), 0);
    await p.getByRole("button", { name: "Connect assistant" }).click();
    await p.getByRole("heading", { name: "Or sign in once" }).waitFor();
    assert.equal(await p.getByText("codex mcp login datastratum").count(), 0, "no login command while sign-in is off");
    await p.getByRole("button", { name: "Go to Trusted assistants" }).click();
    await trusted(p).getByRole("button", { name: "Turn on assistant sign-in" }).click();
    await trusted(p).getByText("Sign-in on", { exact: true }).waitFor();
    assert.deepEqual(await calls(p, "mcp_assistants_endpoint_set"), [{ cmd: "mcp_assistants_endpoint_set", enabled: true }]);
    await trusted(p).getByRole("button", { name: "Set up an assistant" }).click();
    await p.getByText('url = "http://127.0.0.1:53121/mcp"').waitFor();
    await p.getByText("codex mcp login datastratum").waitFor();

    // A sign-in shows one notice in any part of the app, without taking focus.
    await p.getByRole("button", { name: "New SQL editor", exact: true }).click();
    const editor = p.locator(".sql-document:visible textarea.inputarea").first();
    await editor.focus();
    await host(p, () => { window.trustFixture.login("l1", "Codex"); window.trustFixture.poll(); });
    const notice = notices(p).locator(".ai-request-notice").filter({ hasText: "Codex wants to sign in to DataStratum." });
    await notice.waitFor();
    assert(await editor.evaluate(e => e === document.activeElement), "the notice must not take focus");
    await p.waitForFunction(() => document.querySelector('.ai-inbox-announcement[aria-live="polite"]')?.textContent === "Codex wants to sign in to DataStratum.");
    assert.equal(await p.getByRole("dialog").count(), 0, "no review opens by itself");

    // Approving needs the typed code and a choice; nothing is chosen in advance.
    await notice.getByRole("button", { name: "Review sign-in" }).click();
    await review(p).getByText(/calls itself Codex/).waitFor();
    await review(p).getByText("No page with a code? DataStratum cannot show it here. Deny this sign-in, then start it again from the assistant.").waitFor();
    await p.waitForFunction(() => document.activeElement?.getAttribute("inputmode") === "numeric");
    const approve = review(p).getByRole("button", { name: "Trust app" });
    assert.equal(await review(p).getByRole("radio", { checked: true }).count(), 0, "no trust is chosen in advance");
    await p.keyboard.type("000000");
    assert(await approve.isDisabled(), "a code alone trusts nobody");
    await p.keyboard.press("Enter");
    assert.deepEqual(await calls(p, "mcp_assistants_login_approve"), []);
    await review(p).getByRole("radio", { name: /^Until I revoke it/ }).check();
    await approve.click();
    await review(p).getByRole("alert").getByText("That code does not match the sign-in page. 2 attempts left.").waitFor();
    const code = review(p).getByLabel("Six-digit code from the sign-in page");
    await p.waitForFunction(() => document.activeElement?.getAttribute("inputmode") === "numeric");
    assert.equal(await code.inputValue(), "");
    assert(await approve.isDisabled(), "a choice alone trusts nobody");
    await p.keyboard.type("13579x0");
    assert(!(await host(p, () => document.body.innerHTML.includes("135790"))), "the typed code is not in the markup");
    await p.keyboard.press("Enter");
    await review(p).waitFor({ state: "hidden" });
    await notices(p).getByText("Sign-in from Codex approved. It has no database access until you grant it in AI integrations.").waitFor();
    assert.deepEqual(await calls(p, "mcp_assistants_login_approve"), [1, 2].map(() =>
      ({ cmd: "mcp_assistants_login_approve", id: "l1", typedCode: true, trust: "untilRevoked" })));

    // Escape keeps the request, which stays listed after its notice is hidden.
    await host(p, () => { window.trustFixture.login("l2", "Claude Code"); window.trustFixture.poll(); });
    const second = notices(p).locator(".ai-request-notice").filter({ hasText: "Claude Code wants to sign in" });
    await second.getByRole("button", { name: "Review sign-in" }).click();
    await review(p).waitFor();
    await p.keyboard.press("Escape");
    await review(p).waitFor({ state: "hidden" });
    await second.getByRole("button", { name: "Dismiss" }).click();
    await second.waitFor({ state: "hidden" });
    assert.deepEqual(await calls(p, "mcp_assistants_login_deny"), []);
    await integrations(p);
    // The page is still where the operator left it, on the setup.
    await p.getByRole("button", { name: "← All assistants" }).click();
    const inbox = p.getByRole("region", { name: "Approvals inbox" });
    await inbox.getByText("Wants to sign in to DataStratum · Trust").waitFor();
    await p.getByRole("contentinfo", { name: "Assistant status" }).getByText("1 awaiting review").waitFor();
    await inbox.getByRole("button", { name: "Review sign-in" }).click();
    await review(p).getByRole("button", { name: "Deny sign-in" }).click();
    await notices(p).getByText("Sign-in from Claude Code denied. It can ask again later.").waitFor();
    assert.equal((await calls(p, "mcp_assistants_login_deny")).length, 1);

    // Three wrong codes cancel that request only.
    await host(p, () => { const f = window.trustFixture; f.login("l3", "Codex"); f.login("l4", "Cursor"); f.poll(); });
    await inbox.locator(".ai-request").filter({ hasText: "Codex" }).getByRole("button").click();
    await review(p).getByRole("radio", { name: /^This session only/ }).check();
    for (let n = 0; n < 3; n++) {
      await code.fill("111111");
      await approve.click();
      if (n < 2) await review(p).getByText(`${2 - n} ${n ? "attempt" : "attempts"} left.`).waitFor();
    }
    await notices(p).getByText("Too many incorrect codes. The sign-in from Codex was cancelled.").waitFor();
    assert.deepEqual(await host(p, () => window.trustFixture.logins.map(l => l.id)), ["l4"]);
    // A request that ends elsewhere closes its review and says so.
    await inbox.locator(".ai-request").filter({ hasText: "Cursor" }).getByRole("button").click();
    await review(p).waitFor();
    await host(p, () => { window.trustFixture.logins = []; window.trustFixture.poll(); });
    await notices(p).getByText(/^The sign-in from Cursor is no longer waiting\. It expired or was answered in another window\./).waitFor();
    await review(p).waitFor({ state: "hidden" });

    // The review fits the smallest window.
    await p.setViewportSize({ width: 760, height: 500 });
    await host(p, () => { window.trustFixture.login("l5", "W".repeat(128)); window.trustFixture.poll(); });
    await inbox.getByRole("button", { name: "Review sign-in" }).click();
    const box = await review(p).boundingBox();
    assert(box.x >= 0 && box.y >= 0 && box.x + box.width <= 761 && box.y + box.height <= 501);
    assert(await review(p).evaluate(e => e.scrollWidth <= e.clientWidth + 1));
    await approve.scrollIntoViewIfNeeded();
    console.log("Assistant sign-in passed · off until turned on, notice without focus, typed code and an explicit choice, deny, three attempts, ended requests and 760 by 500.");
  } finally { await p.close(); }
}

export async function verifyTrustedAssistants(browser, origin, watch) {
  const p = await open(browser, origin, watch);
  try {
    await host(p, () => {
      const f = window.trustFixture;
      f.status = "on";
      f.trust("a".repeat(26) + "c0de01", "Codex", "untilRevoked", ["s1", "s2"]);
      f.trust("b".repeat(26) + "c1a0de", "Claude Code", "day", ["s3"]);
      // Opened, but it has not asked for data, so it has no client yet.
      f.session(f.trusts[1].id, "s4", { used: false });
      // A companion that only uses the same name. It is paired, not trusted.
      f.clients.push({ id: "imitator", label: "Codex", keyFingerprint: "d".repeat(58) + "fake01", clientKeyFingerprint: null, connected: true, status: "paired", grant: null });
    });
    await integrations(p);
    const page = p.locator(".ai-integrations");
    await page.getByRole("heading", { name: "Trusted assistants · 2", exact: true }).waitFor();
    await trustOf(p, "Codex").getByText(/^Until revoked · Signed in .* · Trust …c0de01$/).waitFor();
    await trustOf(p, "Claude Code").getByText(/^Until .* · Trust …c1a0de$/).waitFor();
    await trustOf(p, "Claude Code").getByText(/Session without database access/).waitFor();

    // The name alone never earns trust: the companion has its own card.
    const cards = page.locator("article.ai-assistant").filter({ has: p.getByRole("heading", { name: "Codex", exact: true }) });
    assert.equal(await cards.count(), 2);
    const signedIn = cards.filter({ hasText: "Revoke trust…" }), imitator = cards.filter({ hasText: "Forget assistant…" });
    assert.equal(await signedIn.count(), 1);
    assert.equal(await imitator.count(), 1);
    assert.match(await signedIn.innerText(), /Trust\s+Until revoked\s+Connects without a code\. Each session starts without database access\./);
    assert.match(await signedIn.locator(".ai-assistant-facts > div").filter({ has: p.locator("dt", { hasText: "Databases" }) }).innerText(), /None shared/);
    assert.doesNotMatch(await imitator.innerText(), /trust/i);
    assert.doesNotMatch(await signedIn.innerText(), /Remembered access/);

    // End one session: the other stays, and so does the trust.
    const codexSessions = trustOf(p, "Codex").getByRole("list", { name: "Sessions of Codex" }).getByRole("listitem");
    assert.equal(await codexSessions.count(), 2);
    await codexSessions.filter({ hasText: "…0000s1" }).getByRole("button", { name: /^End Session/ }).click();
    await trusted(p).getByText("One session of Codex ended. Its other sessions continue, and it can open a new one without a code.").waitFor();
    assert.deepEqual(await calls(p, "mcp_assistants_end_session"), [{ cmd: "mcp_assistants_end_session", id: "s1" }]);
    await p.waitForFunction(() => document.querySelectorAll(".ai-trust-list > li:first-child .ai-assistant-sessions li").length === 1);
    assert.match(await codexSessions.innerText(), /…0000s2/);

    // Manage a signed-in session: ending it goes to the endpoint, not to pairing.
    await codexSessions.getByRole("button", { name: /^Manage/ }).click();
    await page.getByText("Signed in", { exact: true }).waitFor();
    await page.getByText("Local address · HTTP").waitFor();
    assert.equal(await page.getByRole("button", { name: "Revoke client access…" }).count(), 0);
    await page.getByRole("button", { name: "End session…" }).click();
    const endDialog = p.getByRole("dialog", { name: "End session?" });
    assert(await endDialog.getByRole("button", { name: "Cancel" }).evaluate(e => e === document.activeElement));
    await endDialog.getByRole("button", { name: "End session" }).click();
    await page.getByText("Session ended. The assistant can open a new one without a code until you revoke its trust.").waitFor();
    assert.deepEqual((await calls(p, "mcp_assistants_end_session")).map(c => c.id), ["s1", "s2"]);
    assert.deepEqual(await calls(p, "mcp_clients_revoke"), []);
    await page.getByRole("button", { name: "← All assistants" }).click();

    // It reconnects without a code, and starts without database access.
    await host(p, () => { const f = window.trustFixture; f.session(f.trusts[0].id, "s5"); f.poll(); });
    await codexSessions.filter({ hasText: "…0000s5" }).waitFor();
    assert.equal(await notices(p).count(), 0, "a trusted assistant asks for nothing when it reconnects");

    // Once its desktop link closed, the registry no longer lists the session's client.
    await host(p, () => { const f = window.trustFixture; f.clients = f.clients.filter(c => c.signedIn?.sessionId !== "s5"); f.poll(); });
    await codexSessions.filter({ hasText: "Session without database access" }).waitFor();

    // Revoke trust: asks first, ends that assistant's sessions and no other's.
    await trustOf(p, "Codex").getByRole("button", { name: /^Revoke trust in Codex/ }).click();
    const dialog = p.getByRole("dialog", { name: "Revoke trust?" });
    await dialog.getByRole("button", { name: "Cancel" }).click();
    assert.deepEqual(await calls(p, "mcp_assistants_revoke_trust"), []);
    await trustOf(p, "Codex").getByRole("button", { name: /^Revoke trust in Codex/ }).click();
    await dialog.getByRole("button", { name: "Revoke trust" }).click();
    await trusted(p).getByText("Trust in Codex revoked. Its sessions ended and it must sign in again.").waitFor();
    await page.getByRole("heading", { name: "Trusted assistants · 1", exact: true }).waitFor();
    assert.equal(await trustOf(p, "Claude Code").getByRole("list", { name: "Sessions of Claude Code" }).getByRole("listitem").count(), 2);
    await trusted(p).getByText("Recently ended").click();
    await trusted(p).getByText("Ended in DataStratum.", { exact: true }).waitFor();

    // A revocation that could not be saved says so until it is.
    await host(p, () => { window.trustFixture.unsaved = true; });
    const claude = page.getByRole("article", { name: "Claude Code" });
    await claude.getByRole("button", { name: "Revoke trust…" }).click();
    await dialog.getByRole("button", { name: "Revoke trust" }).click();
    await page.getByRole("status").getByText(/^Revoked for now, but DataStratum could not save the revocation\./).first().waitFor();
    await trustOf(p, "Claude Code").getByText("Revoked for now, but not saved yet. Keep DataStratum open: after a restart this trust could return.").waitFor();
    assert(await trustOf(p, "Claude Code").getByRole("button", { name: /^Revoke trust in/ }).isEnabled(), "the operator can try again");
    await host(p, () => { window.trustFixture.trusts = []; window.trustFixture.unsaved = false; window.trustFixture.poll(); });

    // Turning sign-in off asks first. A taken port explains itself.
    await trusted(p).getByRole("button", { name: "Turn off assistant sign-in…" }).click();
    const off = p.getByRole("dialog", { name: "Turn off assistant sign-in?" });
    await off.getByRole("button", { name: "Cancel" }).click();
    assert.deepEqual(await calls(p, "mcp_assistants_endpoint_set"), []);
    await trusted(p).getByRole("button", { name: "Turn off assistant sign-in…" }).click();
    await off.getByRole("button", { name: "Turn off sign-in" }).click();
    await trusted(p).getByText("Sign-in off", { exact: true }).waitFor();
    await host(p, () => Object.assign(window.trustFixture, { next: "portInUse", nextMessage: "Another program is using the assistant port. Assistant sign-in stays off.",
      nextWarning: "An assistant set up for this port may be talking to another program. Stop assistants that use DataStratum." }));
    await trusted(p).getByRole("button", { name: "Turn on assistant sign-in" }).click();
    await trusted(p).getByText("Sign-in stopped", { exact: true }).waitFor();
    await trusted(p).getByText(/may be talking to another program/).waitFor();
    await trusted(p).getByRole("button", { name: "Try again" }).waitFor();

    // Not available: no switch, and pairing stays the way to connect.
    await host(p, () => { Object.assign(window.trustFixture, { status: "unavailable", warning: null, message: "Assistant sign-in is not available on Windows yet. Use pairing with a code instead." }); window.trustFixture.poll(); });
    await trusted(p).getByText("Not available", { exact: true }).waitFor();
    assert.equal(await trusted(p).getByRole("button", { name: /sign-in|Try again/ }).count(), 0);

    // An unreadable state never shows old trust as current.
    await host(p, () => { const f = window.trustFixture; f.status = "on"; f.message = null; f.trust("c".repeat(32), "Codex", "untilRevoked", ["s9"]); f.poll(); });
    await trustOf(p, "Codex").waitFor();
    for (const [width, height] of [[760, 500], [1240, 780]]) {
      await p.setViewportSize({ width, height });
      assert(await p.locator(".mcp-scroll").evaluate(e => e.scrollWidth <= e.clientWidth + 1), "AI integrations overflow at " + width);
    }
    await host(p, () => { window.trustFixture.fails.add("mcp_assistants_state"); window.trustFixture.poll(); });
    await trusted(p).getByText("DataStratum could not read the trusted assistants.").waitFor();
    assert.equal(await trusted(p).getByRole("list").count(), 0);
    const inbox = p.getByRole("region", { name: "Approvals inbox" });
    await inbox.getByText("DataStratum could not check for sign-in requests.").waitFor();
    assert.equal(await inbox.getByText(/^No requests waiting/).count(), 0, "unread requests are not reported as none");
    await host(p, () => window.trustFixture.fails.clear());
    await trusted(p).getByRole("button", { name: "Try again" }).click();
    await trustOf(p, "Codex").waitFor();
    console.log("Trusted assistants passed · trust and sessions listed, a name earns nothing, one session ended alone, trust revoked with all its sessions, unsaved revocation, port in use, unavailable and unreadable states.");
  } finally { await p.close(); }
}
