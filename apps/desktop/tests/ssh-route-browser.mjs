import assert from "node:assert/strict";

// The native fixture exercises OpenSSH, pins and drivers. Here the production
// sheet runs against public replies to check the bastion fields, the pinned
// host-key flow and the route each non-PostgreSQL profile sends to Rust.
export function sshRouteHost() {
  window.isTauri = true;
  const f = window.sshRoutes = { calls: [], mode: "ok", target: null };
  const saved = new Map(), drafts = new Map(), clone = structuredClone;
  const presented = "SHA256:" + "B".repeat(43), replacement = "SHA256:" + "C".repeat(43);
  const versions = { mysql: "8.4.13", mariadb: "11.4.8-MariaDB-ubu2404", redis: "7.4.12", valkey: "8.1.3" };
  const comments = { mysql: "MySQL Community Server - GPL", mariadb: "mariadb.org binary distribution" };
  let seq = 0;
  const engineOf = p => p.mysql?.engine ?? p.key?.engine ?? (p.mongo ? "mongodb" : "postgresql");
  const route = p => p.ssh ? JSON.stringify([p.ssh.host.toLowerCase(), p.ssh.port, p.ssh.username]) : null;
  const scope = p => JSON.stringify([engineOf(p), p.host.toLowerCase(), p.port, p.mongo ? p.mongo.authDatabase ?? p.database : null, p.username, p.storage, route(p)]);
  const receipt = d => { const { binding, pins, ...rest } = d; return clone({ ...rest, credentialAttached: binding === scope(d.fields),
    pinnedFingerprint: d.fields.ssh ? pins.get(route(d.fields)) ?? null : null }); };
  const pins = new Map();
  const initial = engine => {
    const base = { name: "", environment: "development", host: "", database: "", username: "", storage: "native", ssh: null };
    if (engine === "postgresql") return { ...base, port: 5432 };
    if (engine === "mysql" || engine === "mariadb") return { ...base, port: 3306, mysql: { engine, ca: null } };
    if (engine === "redis" || engine === "valkey") return { ...base, port: 6379, database: "0", key: { engine, ca: null } };
    return { ...base, port: 27017, mongo: { authDatabase: null, ca: null } };
  };
  function check(p) {
    const engine = engineOf(p);
    const common = { sqlstate: null, serverCode: null, presentedFingerprint: null, pinnedFingerprint: null };
    if (p.ssh) {
      const pin = pins.get(route(p)) ?? null;
      if (f.mode === "changed" && pin) return { ...common, status: "changed_host_key", message: "The bastion host key changed. The connection was blocked.",
        presentedFingerprint: replacement, pinnedFingerprint: pin };
      if (!pin) return { ...common, status: "needs_host_key", message: "Compare the presented host fingerprint with an independent source.",
        presentedFingerprint: presented };
    }
    if (f.mode === "tls") return { ...common, status: "tls_error", message: "TLS verification failed. Check the hostname and selected certificate authority." };
    const ok = { ...common, status: "ok", message: "The verified test connection succeeded and its session closed." };
    if (p.mysql) return { ...ok, mysqlIdentity: { state: "reported", family: engine, version: versions[engine], comment: comments[engine], database: p.database } };
    if (p.key) return { ...ok, message: "DB 0 used the fresh connection default. Verified TLS and ACL authentication succeeded. The temporary connection closed.",
      keyIdentity: { engine, version: versions[engine] } };
    return ok;
  }
  window.__TAURI_INTERNALS__ = { async invoke(command, args = {}) {
    f.calls.push({ command, args: clone(args) });
    if (command === "shell_ready" || command === "export_list") return [];
    if (command === "workbench_context") return f.target ? { state: "connected", target: clone(f.target) } : { state: "disconnected" };
    if (command === "profiles_list") return [...saved.values()].map(d => ({ id: d.profileId, revision: d.revision, fields: clone(d.fields), credentialAttached: d.binding === scope(d.fields) }));
    if (command === "mongo_open" || command === "key_scan_start") throw "Not part of this fixture.";
    if (command === "profile_open") {
      const existing = saved.get(args.profileId);
      const d = { draftId: "draft-" + ++seq, profileId: args.profileId, revision: existing?.revision ?? 0, binding: existing?.binding ?? null, pins,
        fields: existing ? clone(existing.fields) : initial(args.engine), credentialPending: false, credentialSessionOverride: false,
        credentialOutcomeUnconfirmed: false, vaultAvailable: true };
      drafts.set(d.draftId, d); return receipt(d);
    }
    if (command === "profile_discard") { drafts.delete(args.draftId); return; }
    const d = drafts.get(args.draftId), p = clone(args.fields);
    if (!d || engineOf(p) !== engineOf(d.fields)) throw "Unexpected command or target.";
    if (command === "profile_credential") { d.fields = p; d.binding = scope(p); d.credentialPending = true; return receipt(d); }
    if (command === "profile_save") {
      d.fields = p; d.profileId ??= "saved-" + ++seq; d.revision++; d.credentialPending = false;
      saved.set(d.profileId, clone(d)); return receipt(d);
    }
    if (command === "profile_pin") {
      if (!p.ssh) throw "Select a bastion first.";
      if (pins.has(route(p))) return { ...check(p), status: "error", message: "The SSH host key changed." };
      if (args.fingerprint !== presented) return { status: "error", message: "The fingerprint does not match the presented host key.", sqlstate: null,
        serverCode: null, presentedFingerprint: presented, pinnedFingerprint: null };
      pins.set(route(p), presented);
      return { status: "ok", message: "The independently verified bastion key is pinned.", sqlstate: null, serverCode: null,
        presentedFingerprint: presented, pinnedFingerprint: presented };
    }
    if (d.binding !== scope(p)) throw "A credential for this target is required.";
    const report = check(p);
    if (command === "profile_test") return report;
    if (command === "profile_connect") {
      // MySQL and MariaDB return their structured check; the other engines return its text.
      if (report.status !== "ok") throw p.mysql ? report : report.message;
      const engine = engineOf(p);
      f.target = { connectionId: d.profileId, connectionRevision: d.revision, sessionId: "routed-" + ++seq, environmentLaunched: false,
        connectionName: p.name, environment: "Staging", database: p.database, schema: "", host: p.host.toLowerCase(), port: p.port,
        engine: p.mongo ? "MongoDB" : (p.mysql ? { mysql: "MySQL", mariadb: "MariaDB" } : { redis: "Redis", valkey: "Valkey" })[engine] + " " + versions[engine],
        transaction: "Idle", ...(p.mysql ? { mysqlUsername: p.username, mysqlIdentity: report.mysqlIdentity } : {}),
        ...(p.key ? { keyUsername: p.username } : {}) };
      return { state: "connected", target: clone(f.target) };
    }
    throw "Unexpected native command.";
  } };
}

export async function verifySshRoutes(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } }); watch(page);
  try {
    await page.addInitScript(sshRouteHost); await page.goto(origin);
    const sheet = page.locator("dialog.profile-sheet"), field = name => sheet.getByLabel(name, { exact: true });
    const act = name => sheet.getByRole("button", { name, exact: true });
    const note = title => page.waitForFunction(title => document.getElementById("feedback-title")?.textContent === title, title)
      .catch(async error => { throw new Error("Expected note " + title + ", observed " + await page.evaluate(() =>
        document.getElementById("feedback-title")?.textContent + " / " + document.getElementById("profile-note-message")?.textContent), { cause: error }); });
    const set = options => page.evaluate(options => Object.assign(window.sshRoutes, options), options);
    const calls = name => page.evaluate(name => window.sshRoutes.calls.filter(c => c.command === name), name);
    const profile = sheet.getByRole("tab", { name: "Profile", exact: true }), trust = sheet.getByRole("tab", { name: "Transport & trust" });
    const bastion = sheet.getByLabel("Use bastion"), heading = sheet.locator("#key-heading");
    const discard = page.getByRole("dialog", { name: "Discard profile changes?" });
    const engines = [
      { label: "MySQL", engine: "mysql", host: "mysql.internal.test", db: ["Target database", "datastratum_fixture"], user: "Database user", entry: "#mysql-native-entry", pass: "Test passed · MySQL" },
      { label: "MariaDB", engine: "mariadb", host: "mariadb.internal.test", db: ["Target database", "datastratum_fixture"], user: "Database user", entry: "#mysql-native-entry", pass: "Test passed · MariaDB" },
      { label: "MongoDB", engine: "mongodb", host: "mongo.internal.test", db: ["Database", "events"], user: "Database user", entry: "#mongo-native-entry", pass: "Connection test passed" },
      { label: "Redis", engine: "redis", host: "redis.internal.test", db: ["Logical database", "0"], user: "ACL user", entry: "#key-native-entry", pass: "Test passed · Redis 7.4.12" },
      { label: "Valkey", engine: "valkey", host: "valkey.internal.test", db: ["Logical database", "0"], user: "ACL user", entry: "#key-native-entry", pass: "Test passed · Valkey 8.1.3" },
    ];
    for (const e of engines) {
      await set({ mode: "ok" });
      await page.getByRole("button", { name: "New connection", exact: true }).click();
      await act(e.label).click(); await field("Profile name").waitFor();
      await field("Profile name").fill("Routed " + e.label); await field("Database host").fill(e.host);
      await field(e.db[0]).fill(e.db[1]); await field(e.user).fill("route_reader");

      await trust.click();
      assert.equal(await bastion.isChecked(), false, e.label + " starts direct");
      await sheet.getByText("Traffic goes directly to the database endpoint using verified TLS.").waitFor();
      await sheet.locator(".summary").getByText("Direct · Verified TLS", { exact: true }).waitFor();
      await bastion.check();
      await sheet.getByRole("heading", { name: "Database TLS", exact: true }).waitFor();
      await sheet.getByText("Through the bastion, the certificate must still match this database host.", { exact: false }).waitFor();
      assert.equal(await field("SSH port").inputValue(), "22");
      await sheet.getByText("Local SSH agent", { exact: true }).waitFor();
      assert.equal(await sheet.locator('input[type="password"],input[type="file"]').count(), 0, "no SSH secret field");
      const before = (await calls("profile_test")).length;
      await act("Test connection").click();
      await sheet.getByText("Enter one bastion hostname or IP address.").waitFor();
      assert.equal(await field("Bastion host").getAttribute("aria-invalid"), "true");
      await page.waitForFunction(() => document.activeElement?.id === "ssh-host");
      assert.equal((await calls("profile_test")).length, before);
      await field("Bastion host").fill("jump-" + e.engine + ".example.test"); await field("SSH port").fill("2222"); await field("SSH user").fill("tunnel");

      await profile.click(); await sheet.locator(e.entry).click();
      await sheet.getByText("Credential ready for this draft", { exact: true }).waitFor();
      const tests = (await calls("profile_test")).length;
      await act("Test connection").click(); await note("SSH host trust required");
      const sent = (await calls("profile_test"))[tests].args.fields;
      assert.deepEqual(sent.ssh, { host: "jump-" + e.engine + ".example.test", port: 2222, username: "tunnel" }, e.label + " sends its route");
      assert.equal(sent.host, e.host);
      await trust.click(); await page.waitForFunction(() => document.getElementById("key-heading")?.textContent === "Unknown SSH host key");
      await sheet.getByText("SHA256:" + "B".repeat(43), { exact: true }).waitFor();
      const summary = sheet.locator(".summary");
      await summary.getByText("SSH bastion", { exact: true }).waitFor();
      await summary.getByText("Host key trust required", { exact: true }).waitFor();
      await summary.getByText("Through bastion · Verified TLS", { exact: true }).waitFor();

      const expected = sheet.getByLabel("Expected SHA256 fingerprint from your administrator");
      await expected.fill("SHA256:" + "D".repeat(43)); await act("Compare and trust this host").click();
      await note("Host key verification failed");
      assert.equal(await heading.textContent(), "Unknown SSH host key");
      await expected.fill("SHA256:" + "B".repeat(43)); await act("Compare and trust this host").click();
      await note("Host key verified");
      await page.waitForFunction(() => document.getElementById("key-heading")?.textContent === "Pinned SSH host key");
      await summary.getByText("Pinned SSH host key", { exact: true }).waitFor();

      if (e.engine === "valkey") {
        for (const [width, height] of [[390, 700], [760, 500], [1440, 900]]) {
          await page.setViewportSize({ width, height });
          assert.ok(await sheet.evaluate(el => el.scrollWidth <= el.clientWidth + 1
            && el.querySelector(".sheet-foot").getBoundingClientRect().bottom <= innerHeight), "routed transport fits at " + width);
        }
      }
      await act("Test connection").click(); await note(e.pass);
      await act("Save profile").click(); await note("Profile saved" + (e.engine === "mongodb" ? " on this device" : ""));
      const savedFields = (await calls("profile_save")).at(-1).args.fields;
      assert.deepEqual(savedFields.ssh, { host: "jump-" + e.engine + ".example.test", port: 2222, username: "tunnel" });

      // A replaced bastion key blocks Test and Connect until it is verified independently.
      await set({ mode: "changed" });
      await act("Test connection").click(); await note("Connection blocked · SSH host key changed");
      await page.waitForFunction(() => document.getElementById("key-heading")?.textContent === "SSH host key changed");
      await sheet.getByText("SHA256:" + "C".repeat(43), { exact: true }).waitFor();
      assert.ok(await act("Connect").isDisabled(), e.label + " connect blocked after a key change");
      assert.equal(await expected.count(), 0, "a changed key cannot be re-pinned from the sheet");
      await summary.getByText("Host key mismatch", { exact: true }).waitFor();
      await act("Close connection setup").click(); await sheet.waitFor({ state: "hidden" }).catch(async () => {
        await discard.getByRole("button", { name: "Discard changes" }).click(); await sheet.waitFor({ state: "hidden" });
      });

      // Reopening the saved profile keeps the route and its pin. Connect reports a changed key from the native reply.
      await page.getByRole("button", { name: "Open profile Routed " + e.label, exact: true }).click();
      await trust.click(); assert.equal(await bastion.isChecked(), true);
      assert.equal(await field("Bastion host").inputValue(), "jump-" + e.engine + ".example.test");
      await page.waitForFunction(() => document.getElementById("key-heading")?.textContent === "Pinned SSH host key");
      const connects = (await calls("profile_connect")).length;
      await act("Connect").click(); await note("Connection blocked · SSH host key changed");
      assert.equal((await calls("profile_connect")).length, connects + 1);
      assert.equal(await page.evaluate(() => window.sshRoutes.target), null);
      await act("Close connection setup").click(); await sheet.waitFor({ state: "hidden" });
    }
    console.log("SSH routes passed · bastion fields, pinned and changed host keys, and route payloads for MySQL, MariaDB, MongoDB, Redis and Valkey");
  } finally { await page.close(); }
}
