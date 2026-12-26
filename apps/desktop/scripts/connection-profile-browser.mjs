import assert from "node:assert/strict";
import { verifyMongoProfile } from "../tests/mongo-profiles-browser.mjs";

export async function verifyProfiles(browser, origin, watch) {
  const page = await browser.newPage({ viewport: { width: 1440, height: 900 } });
  watch(page);
  await page.addInitScript(() => {
    const fields = { name: "", environment: "development", host: "", port: 5432, database: "", username: "", storage: "native", ssh: null };
    const drafts = new Map();
    const profiles = new Map();
    let sequence = 0;
    let nextProfile = 0;
    window.isTauri = true;
    window.profileCalls = [];
    window.vault = true;
    window.currentTarget = null;
    window.checkMode = "ok";
    window.promptChoice = "accept";
    window.expireMongoRevision = () => {
      const saved = Array.from(profiles.values()).find(p => p.fields.mongo);
      saved.revision++;
      saved.fields.mongo.authDatabase = "updated_auth";
      saved.credentialAttached = false;
    };
    function commit(draft) {
      draft.profileId ??= "profile-" + ++nextProfile;
      draft.revision++;
      draft.credentialPending = false;
      draft.credentialOutcomeUnconfirmed = false;
      profiles.set(draft.profileId, { id: draft.profileId, revision: draft.revision, fields: structuredClone(draft.fields),
        credentialAttached: draft.credentialAttached, override: draft.credentialSessionOverride, pin: draft.pinnedFingerprint });
    }
    window.addPageOfProfiles = () => {
      for (let n = 1; n <= 101; n++) {
        const id = "z-" + String(n).padStart(3, "0");
        profiles.set(id, { id, revision: 1, fields: { ...fields, name: "Paged " + n }, credentialAttached: false });
      }
    };
    const fingerprint = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    window.__TAURI_INTERNALS__ = {
      async invoke(command, args = {}) {
        if (command === "export_list") return [];
        window.profileCalls.push({ command, args: structuredClone(args) });
        if (command === "shell_ready") return;
        if (command === "workbench_context") return window.currentTarget ? { state: "connected", target: window.currentTarget }
          : typeof window.closedProfileChanged === "boolean" ? { state: "profile_closed", changed: window.closedProfileChanged } : { state: "disconnected" };
        if (command === "schema_objects") return {
          context: { sessionId: args.sessionId, connectionId: window.currentTarget.connectionId, connectionRevision: window.currentTarget.connectionRevision, operationId: "read" },
          schema: args.schema, objects: [], nextAfter: null,
        };
        if (command === "mongo_open" && args.slot === "catalog" && args.sessionId === window.currentTarget?.sessionId) {
          return { sessionId: args.sessionId, generation: args.generation, pageId: "catalog-" + args.generation,
            data: { kind: "catalog", collections: ["activity"], hasMore: false } };
        }
        if (command === "mongo_close") return;
        if (command === "profiles_list") return Array.from(profiles.values()).sort((a, b) => a.id.localeCompare(b.id))
          .filter(r => !args.after || r.id > args.after).slice(0, 100);
        if (command === "profile_open") {
          const saved = args.profileId ? profiles.get(args.profileId) : null;
          const initial = args.engine === "mongodb" ? { ...fields, port: 27017, mongo: { authDatabase: null, ca: null } } : fields;
          const draft = { draftId: "draft-" + ++sequence, profileId: saved?.id ?? null, revision: saved?.revision ?? 0,
            fields: structuredClone(saved?.fields ?? initial), credentialAttached: saved?.credentialAttached ?? false,
            credentialSessionOverride: saved?.override ?? false, credentialPending: false, credentialOutcomeUnconfirmed: false,
            vaultAvailable: window.vault, pinnedFingerprint: saved?.pin ?? null };
          drafts.set(draft.draftId, draft);
          return structuredClone(draft);
        }
        const d = drafts.get(args.draftId);
        if (command === "profile_discard") { drafts.delete(args.draftId); return; }
        if (command === "profile_disconnect") {
          if (window.currentTarget?.connectionId !== args.profileId || window.currentTarget?.sessionId !== args.sessionId) throw "Different session";
          window.currentTarget = null;
          if (window.reportUnconfirmedDisconnect) throw "Fixture audit retirement could not be confirmed.";
          return;
        }
        if (!d) throw "Missing test draft";
        if (d.profileId && profiles.get(d.profileId)?.revision !== d.revision) throw "This profile changed. Reopen it before continuing.";
        if (command === "profile_select_ca") {
          const requested = structuredClone(args.fields);
          if (!window.cancelPicker) requested.mongo.ca = {
            name: "project-ca.pem", sha256: window.replacementDigest ?? "1234abcd".repeat(8),
          };
          if (d.fields.mongo.ca?.sha256 !== requested.mongo.ca?.sha256) d.credentialAttached = false;
          d.fields = requested;
          return structuredClone(d);
        }
        if (command === "profile_credential") {
          d.fields = structuredClone(args.fields);
          if (d.credentialOutcomeUnconfirmed) throw "Resolve the original native write";
          if (window.promptChoice === "cancel") return structuredClone(d);
          if (window.promptChoice === "uncertain") { d.credentialOutcomeUnconfirmed = true; return structuredClone(d); }
          d.credentialAttached = true;
          const saved = profiles.get(d.profileId);
          if (!saved || JSON.stringify(args.fields) !== JSON.stringify(saved.fields)) {
            d.credentialPending = true;
            if (window.promptChoice === "session") d.fields.storage = "session";
          } else if (window.promptChoice === "session") {
            d.credentialSessionOverride = true; saved.override = true;
          } else commit(d);
          return structuredClone(d);
        }
        if (command === "profile_reconcile") {
          if (!d.credentialOutcomeUnconfirmed || JSON.stringify(args.fields) !== JSON.stringify(d.fields)) throw "Wrong native write";
          if (window.reconcileChoice === "missing") { d.credentialOutcomeUnconfirmed = false; d.credentialPending = true; }
          else if (window.reconcileChoice !== "unknown") { d.credentialAttached = true; commit(d); }
          return structuredClone(d);
        }
        if (command === "profile_test" || command === "profile_pin") {
          let status = window.checkMode;
          if (command === "profile_pin") {
            if (args.fingerprint === fingerprint && status === "needs_host_key") {
              d.pinnedFingerprint = fingerprint; status = "ok"; window.checkMode = "ok";
            } else status = "error";
          }
          return { status, message: "Native " + status, sqlstate: status === "auth_error" && !args.fields.mongo ? "28P01" : null,
            serverCode: status === "auth_error" && args.fields.mongo ? 18 : null,
            presentedFingerprint: command === "profile_pin" || status === "needs_host_key" || status === "changed_host_key" ? fingerprint : null,
            pinnedFingerprint: d.pinnedFingerprint };
        }
        if (command === "profile_save") {
          if (d.credentialOutcomeUnconfirmed) throw "Write is already outstanding";
          d.fields = structuredClone(args.fields);
          if (window.saveUncertain) { window.saveUncertain = false; d.credentialOutcomeUnconfirmed = true; }
          else commit(d);
          return structuredClone(d);
        }
        if (command === "profile_connect") {
          if (window.currentTarget) throw "A session is already active";
          window.currentTarget = { connectionId: d.profileId, connectionRevision: d.revision, sessionId: "active-" + sequence,
            connectionName: d.fields.name, environment: "Staging", database: d.fields.database, schema: "public", host: d.fields.host,
            port: d.fields.port, engine: d.fields.mongo ? "MongoDB" : "PostgreSQL 16.14", environmentLaunched: false, transaction: "Idle" };
          delete window.closedProfileChanged;
          return { state: "connected", target: window.currentTarget };
        }
        throw "Unexpected command";
      },
    };
  });
  await page.goto(origin);
  const create = page.locator("#new-connection");
  const sheet = page.locator("dialog.profile-sheet");
  const action = label => sheet.getByRole("button", { name: label, exact: true });
  const profile = sheet.getByRole("tab", { name: "Profile", exact: true });
  const transport = sheet.getByRole("tab", { name: "Transport & trust" });
  const test = action("Test connection");
  const save = action("Save profile");
  const connect = action("Connect");
  const count = command => page.evaluate(name => window.profileCalls.filter(call => call.command === name).length, command);

  await create.click();
  await action("PostgreSQL").click();
  await sheet.getByLabel("Profile name").waitFor();
  assert.ok(await sheet.getByLabel("Database host").evaluate(input => input === document.activeElement),
    "a new server profile should be ready for typing");
  assert.equal(await sheet.locator('input[type="password"]').count(), 0);
  assert.equal(await sheet.getByRole("combobox", { name: "Preview state" }).count(), 0);
  await save.click();
  await sheet.getByText("Enter one database hostname or IP address.").waitFor();
  assert.equal(await count("profile_save"), 0);
  assert.equal(await sheet.getByLabel("Database host").evaluate(input => input === document.activeElement), true);
  // Retry validation, then move on before the next paint. Delayed focus
  // must not redirect the profile name into the host field.
  assert.deepEqual(await save.evaluate(async button => {
    button.focus();
    button.click();
    await Promise.resolve();
    const invalid = document.activeElement?.id;
    document.getElementById("profile-name").focus();
    await new Promise(resolve => requestAnimationFrame(resolve));
    return [invalid, document.activeElement?.id];
  }), ["db-host", "profile-name"]);
  await sheet.getByLabel("Profile name").fill("Staging catalog");
  assert.equal(await sheet.getByLabel("Profile name").inputValue(), "Staging catalog");
  await sheet.getByLabel("Environment").selectOption("staging");
  await sheet.getByLabel("Database host").fill("postgresql://example.invalid/catalog");
  assert.equal(await sheet.getByLabel("Database host").inputValue(), "");
  await sheet.getByText("Use individual connection fields").waitFor();
  await sheet.getByLabel("Database host").fill("db.example.test");
  await sheet.getByLabel("Database", { exact: true }).fill("catalog");
  await sheet.getByLabel("Database user").fill("reader");
  await action("Enter password…").click();
  await sheet.getByText("Credential ready for this target.", { exact: true }).waitFor();
  await sheet.getByLabel("Database host").fill("other.example.test");
  await sheet.getByText("No credential attached to this target.").waitFor();
  await sheet.getByLabel("Database host").fill("db.example.test");
  await profile.focus(); await page.keyboard.press("ArrowRight");
  await transport.waitFor();
  await sheet.getByLabel("Use bastion").check();
  await sheet.getByLabel("Bastion host").fill("bastion.example.test");
  await sheet.getByLabel("SSH user").fill("jump");
  await profile.click(); await sheet.getByText("No credential attached to this target.").waitFor();
  await action("Enter password…").click();
  await page.evaluate(() => { window.checkMode = "needs_host_key"; });
  await test.click();
  await sheet.getByText("SSH host trust required", { exact: true }).waitFor();
  await action("Inspect transport").click();
  const fingerprint = sheet.getByLabel("Expected SHA256 fingerprint from your administrator");
  assert.equal(await fingerprint.inputValue(), "");
  await fingerprint.fill("SHA256:wrong");
  await action("Compare and trust this host").click();
  await sheet.getByText("Host key verification failed").waitFor();
  await fingerprint.fill("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
  await action("Compare and trust this host").click();
  await sheet.getByText("Host key verified", { exact: true }).waitFor();
  assert.equal(await sheet.getByText("Connection test passed", { exact: true }).count(), 0);
  await test.click();
  await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  assert.equal(await count("profile_connect"), 0);
  await save.dblclick();
  await sheet.getByText("Saved on this device", { exact: true }).waitFor();
  assert.equal(await count("profile_connect"), 0);
  await page.evaluate(() => { window.checkMode = "changed_host_key"; });
  await test.click(); await sheet.getByText("SSH host key changed", { exact: true }).waitFor();
  assert.equal(await connect.isDisabled(), true);
  assert.equal(await action("Compare and trust this host").count(), 0);
  await page.evaluate(() => { window.checkMode = "tls_error"; });
  await test.click(); await sheet.getByText("Database TLS verification failed").waitFor();
  await page.evaluate(() => { window.checkMode = "auth_error"; });
  await test.click(); await sheet.getByText("SQLSTATE 28P01").waitFor();
  await page.evaluate(() => { window.checkMode = "ok"; });
  await test.click(); await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  await connect.click(); await sheet.getByText("Session connected", { exact: true }).waitFor();
  await profile.click();
  assert.ok(await sheet.getByLabel("Profile name").isDisabled());
  assert.ok(await test.isDisabled());
  await page.evaluate(() => { window.reportUnconfirmedDisconnect = true; });
  await action("Disconnect").click();
  await sheet.getByText("Disconnect confirmation unavailable", { exact: true }).waitFor();
  await action("Connect").waitFor();
  await page.evaluate(() => { window.reportUnconfirmedDisconnect = false; });
  assert.ok(await sheet.getByLabel("Profile name").isEnabled());
  await action("Close connection setup").click();
  await sheet.waitFor({ state: "hidden" });

  await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
  await profile.waitFor();
  assert.ok(await profile.evaluate(tab => tab === document.activeElement),
    "a saved server profile should open on the Profile tab");
  await sheet.getByLabel("Profile name").fill("Temporary label");
  await page.keyboard.press("Escape");
  const discard = page.getByRole("dialog", { name: "Discard profile changes?" });
  await discard.getByRole("button", { name: "Keep editing" }).click();
  assert.equal(await sheet.getByLabel("Profile name").inputValue(), "Temporary label");
  await page.keyboard.press("Escape");
  await discard.getByRole("button", { name: "Discard changes" }).click();
  await sheet.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
  assert.equal(await sheet.getByLabel("Profile name").inputValue(), "Staging catalog");
  await connect.click(); await sheet.getByText("Session connected", { exact: true }).waitFor();
  await action("Close connection setup").click();
  await page.getByRole("button", { name: "Find a command" }).click();
  await page.getByRole("textbox", { name: "Search commands" }).fill("disconnect current");
  await page.keyboard.press("Enter");
  await page.getByText("No active session", { exact: true }).waitFor();
  assert.equal(await count("profile_disconnect"), 2);

  for (const changed of [true, false]) {
    await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
    await connect.click(); await sheet.getByText("Session connected", { exact: true }).waitFor();
    await page.evaluate(value => {
      window.currentTarget = null;
      window.closedProfileChanged = value;
      window.dispatchEvent(new Event("focus"));
    }, changed);
    await sheet.waitFor({ state: "hidden" });
    await page.getByText(changed ? "Profile changed. Reopen it to reconnect." : "Session closed. Reopen the saved profile to reconnect.").waitFor();
    await page.getByText("No active session", { exact: true }).waitFor();
    assert.equal(await page.getByRole("button", { name: "Try again" }).count(), 0);
  }
  await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
  const entry = action("Enter password…");
  await test.click();
  await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  await page.evaluate(() => { window.promptChoice = "cancel"; });
  await entry.click();
  await sheet.getByText("Saved on this device", { exact: true }).waitFor();
  await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  assert.ok(await connect.isEnabled());
  const listsBeforeRotation = await count("profiles_list");
  await page.evaluate(() => { window.promptChoice = "accept"; });
  await entry.click();
  await sheet.getByText("Credential status updated", { exact: true }).waitFor();
  assert.ok(await count("profiles_list") > listsBeforeRotation);
  assert.ok(await connect.isEnabled());
  await page.evaluate(() => { window.promptChoice = "uncertain"; window.reconcileChoice = "unknown"; });
  await entry.click();
  await sheet.getByText("Credential outcome unconfirmed", { exact: true }).waitFor();
  assert.ok(await entry.isDisabled());
  const originalWrites = await count("profile_credential");
  await action("Check status").click();
  await action("Check status").waitFor();
  assert.equal(await count("profile_credential"), originalWrites);
  await page.evaluate(() => { window.reconcileChoice = "confirmed"; });
  await action("Check status").click();
  await sheet.getByText("Credential status confirmed", { exact: true }).waitFor();
  assert.ok(await entry.isEnabled());
  await action("Close connection setup").click();
  await page.evaluate(() => { window.vault = false; window.promptChoice = "session"; });
  await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
  assert.ok(await entry.isEnabled());
  await entry.click();
  await sheet.getByText("Session-only override", { exact: true }).waitFor();
  assert.ok(await connect.isEnabled());
  assert.equal(await sheet.getByLabel("Credential storage").inputValue(), "native");
  await action("Close connection setup").click();

  await page.evaluate(() => { window.vault = false; });
  await create.click();
  await action("PostgreSQL").click();
  await sheet.getByLabel("Credential storage").waitFor();
  assert.ok(await action("Enter password…").isEnabled());
  assert.equal(await sheet.getByLabel("Credential storage").inputValue(), "native");
  await sheet.getByLabel("Credential storage").selectOption("session");
  assert.ok(await action("Enter password…").isEnabled());
  for (const width of [1440, 1100, 720, 390]) {
    await page.setViewportSize({ width, height: 700 });
    const fits = await sheet.evaluate(dialog => {
      const footer = dialog.querySelector(".sheet-foot");
      return dialog.scrollWidth <= dialog.clientWidth + 1 && footer.getBoundingClientRect().bottom <= innerHeight;
    });
    assert.ok(fits, "Profile sheet overflows at " + width);
  }
  const state = await page.evaluate(() => JSON.stringify(localStorage));
  assert.ok(!state.includes("db.example") && !state.includes("reader") && !state.includes("Staging catalog"));
  await action("Close connection setup").click();
  await discard.getByRole("button", { name: "Discard changes" }).click();
  await sheet.waitFor({ state: "hidden" });
  await page.setViewportSize({ width: 1280, height: 800 });
  await page.evaluate(() => { window.addPageOfProfiles(); window.vault = true; });
  await page.getByRole("button", { name: "Open profile Staging catalog" }).click();
  await sheet.getByLabel("Profile name").fill("Renamed catalog");
  await save.click(); await sheet.getByText("Saved on this device", { exact: true }).waitFor();
  await action("Close connection setup").click();
  const savedProfiles = page.getByRole("region", { name: "Saved profiles" });
  assert.equal(await savedProfiles.getByRole("button", { name: /^Open profile / }).count(), 100);
  await savedProfiles.getByRole("button", { name: "Load more profiles" }).click();
  await savedProfiles.getByRole("button", { name: "Open profile Paged 101" }).waitFor();
  assert.equal(await savedProfiles.getByRole("button", { name: /^Open profile / }).count(), 102);

  await create.click();
  await action("PostgreSQL").click();
  await sheet.getByLabel("Profile name").fill("Draft credential");
  await sheet.getByLabel("Database host").fill("db.example.test");
  await sheet.getByLabel("Database", { exact: true }).fill("catalog");
  await sheet.getByLabel("Database user").fill("reader");
  await entry.click();
  await sheet.getByText("Credential ready for this target.", { exact: true }).waitFor();
  await action("Storage options").click();
  assert.equal(await sheet.getByLabel("Credential storage").inputValue(), "session");
  await page.evaluate(() => { window.saveUncertain = true; window.reconcileChoice = "missing"; });
  await save.click();
  await sheet.getByText("Credential outcome unconfirmed", { exact: true }).waitFor();
  assert.ok(await save.isDisabled());
  const writesBeforeCheck = await count("profile_save");
  await action("Check status").click();
  await sheet.getByText("Credential update still pending", { exact: true }).waitFor();
  assert.ok(await save.isEnabled());
  assert.equal(await count("profile_save"), writesBeforeCheck);
  await page.evaluate(() => { window.saveUncertain = true; window.reconcileChoice = "confirmed"; });
  await save.click();
  await sheet.getByText("Credential outcome unconfirmed", { exact: true }).waitFor();
  await sheet.getByLabel("Profile name").fill("Newer unsaved edit");
  await action("Check status").click();
  await sheet.getByText("Credential status confirmed", { exact: true }).waitFor();
  assert.equal(await sheet.getByLabel("Profile name").inputValue(), "Newer unsaved edit");
  await sheet.getByLabel("Profile name").fill("Draft credential");
  await sheet.getByText("Saved on this device", { exact: true }).waitFor();
  assert.ok(await connect.isEnabled());
  await action("Close connection setup").click();
  await verifyMongoProfile(page);
  await page.close();
}
