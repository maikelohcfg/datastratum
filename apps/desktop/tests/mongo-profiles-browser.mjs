import assert from "node:assert/strict";

// The native suite checks certificate capture, storage and the live MongoDB driver.
// Here the production JS runs against the explicit public replies from the profile fixture.
export async function verifyMongoProfile(page) {
  const sheet = page.locator("dialog.profile-sheet");
  const action = name => sheet.getByRole("button", { name, exact: true });
  const profile = sheet.getByRole("tab", { name: "Profile", exact: true });
  const trust = sheet.getByRole("tab", { name: "Transport & trust" });
  const test = action("Test connection"), connect = action("Connect");
  const count = command => page.evaluate(name => window.profileCalls.filter(call => call.command === name).length, command);
  const create = page.getByRole("button", { name: "New connection", exact: true });
  const name = sheet.getByLabel("Profile name", { exact: true });
  const working = sheet.getByLabel("Database", { exact: true });
  const auth = sheet.getByLabel("Authentication database", { exact: true });
  const same = sheet.getByLabel("Same as database", { exact: true });
  const close = () => action("Close connection setup").click();
  const saved = page.getByRole("button", { name: "Open profile Events", exact: true });

  await page.evaluate(() => { window.vault = true; window.promptChoice = "accept"; window.checkMode = "ok"; });
  const opened = await count("profile_open");
  await create.click();
  await action("PostgreSQL").waitFor();
  await action("MongoDB").waitFor();
  assert.equal(await count("profile_open"), opened);
  await action("MongoDB").click();
  await name.fill("Discard me");
  await action("Change engine").click();
  await page.getByRole("dialog", { name: "Discard profile changes?" }).getByRole("button", { name: "Discard changes" }).click();
  await action("MongoDB").click();
  await name.waitFor();
  assert.equal(await name.inputValue(), "");
  assert.equal(await sheet.getByLabel("Port", { exact: true }).inputValue(), "27017");
  await name.fill("Events");
  await sheet.getByLabel("Database host").fill("mongo.example.test");
  await working.fill("events");
  await sheet.getByLabel("Database user").fill("reader");
  assert.equal(await same.isChecked(), true);
  assert.equal(await auth.inputValue(), "events");
  assert.equal(await auth.isEditable(), false);
  await action("Open native entry").click();
  await sheet.getByText("Credential ready for this draft", { exact: true }).waitFor();
  await same.uncheck();
  assert.equal(await auth.inputValue(), "events");
  await test.click();
  await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  const entries = await count("profile_credential");
  await working.fill("archive");
  await test.click(); await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  assert.equal(await count("profile_credential"), entries);
  assert.equal(await auth.inputValue(), "events");
  await working.fill("events");
  await auth.fill("not.a.database");
  const tested = await count("profile_test");
  await test.click();
  await sheet.getByText("Enter a valid authentication database.").waitFor();
  assert.equal(await auth.getAttribute("aria-invalid"), "true");
  assert.equal(await count("profile_test"), tested);
  await auth.fill("admin");
  await test.click(); await sheet.getByText("Credential required", { exact: true }).waitFor();
  assert.equal(await count("profile_test"), tested);
  assert.equal(await sheet.locator('input[type="password"],input[type="file"]').count(), 0);

  await profile.focus(); await page.keyboard.press("ArrowRight");
  await trust.getAttribute("aria-selected").then(value => assert.equal(value, "true"));
  assert.equal(await sheet.getByLabel("Use bastion").isChecked(), false);
  await sheet.getByText("Default trusted roots", { exact: true }).waitFor();
  await action("Choose CA file…").click();
  await sheet.getByText("project-ca.pem", { exact: true }).waitFor();
  await sheet.getByText("Certificate authority details").click();
  await sheet.getByText("1234abcd".repeat(8), { exact: true }).waitFor();
  await page.evaluate(() => { window.cancelPicker = true; });
  await action("Choose CA file…").click();
  await sheet.getByText("1234abcd".repeat(8), { exact: true }).waitFor();
  // A saved profile can replace a file while the fingerprint is collapsed.
  // WebKit used to leave the visible value empty in the accessibility tree.
  await sheet.getByText("Certificate authority details").click();
  const replacement = "9abc4321".repeat(8);
  await page.evaluate(value => {
    window.cancelPicker = false;
    window.replacementDigest = value;
  }, replacement);
  await action("Choose CA file…").click();
  await sheet.getByText("Certificate authority details").click();
  const fingerprint = sheet.locator("#ca-fingerprint");
  assert.equal(await fingerprint.textContent(), replacement);
  assert.equal(await fingerprint.getAttribute("aria-label"), replacement);
  assert.equal(await sheet.getByText("1234abcd".repeat(8), { exact: true }).count(), 0);
  await page.evaluate(() => { delete window.replacementDigest; });
  assert.ok(await sheet.locator(".summary").innerText().then(t => t.includes("admin")));
  for (const [width, height] of [[390,700], [760,500], [1440,900]]) {
    await page.setViewportSize({ width, height });
    const fits = await sheet.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
      el.querySelector(".sheet-foot").getBoundingClientRect().bottom <= innerHeight);
    assert.ok(fits, "Mongo transport and footer fit at " + width);
  }
  await profile.click(); await action("Open native entry").click();
  await sheet.getByText("Credential ready for this draft", { exact: true }).waitFor();
  await auth.fill("another");
  await test.click(); await sheet.getByText("Credential required", { exact: true }).waitFor();
  assert.equal(await count("profile_test"), tested);
  await auth.fill("admin");
  await page.evaluate(() => { window.checkMode = "auth_error"; });
  await test.click(); await sheet.getByText("Server code 18", { exact: true }).waitFor();
  await page.evaluate(() => { window.checkMode = "tls_error"; });
  await test.click(); await sheet.getByText("Database TLS verification failed", { exact: true }).waitFor();
  const connected = await count("profile_connect");
  await action("Save profile").click();
  await sheet.getByText("Profile revision 1", { exact: true }).waitFor();
  assert.equal(await count("profile_connect"), connected);
  assert.ok(await connect.isDisabled());
  assert.equal(await action("Change engine").count(), 0);
  await page.evaluate(() => { window.checkMode = "ok"; });
  await test.click(); await sheet.getByText("Connection test passed", { exact: true }).waitFor();
  await connect.click(); await sheet.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "Open activity collection" }).waitFor();
  await page.getByRole("button", { name: "Connection profile", exact: true }).click();
  await action("Disconnect").waitFor();
  assert.ok(await auth.isDisabled());
  assert.ok(await test.isDisabled());
  await action("Disconnect").click(); await connect.waitFor();
  await trust.click(); await action("Use default trusted roots").click();
  await profile.click(); await sheet.getByText("Entry needed for this target", { exact: true }).waitFor();
  await close();
  await page.getByRole("dialog", { name: "Discard profile changes?" }).getByRole("button", { name: "Discard changes" }).click();

  // Returning to an existing PostgreSQL profile and back must route to its own engine and session.
  await page.getByRole("button", { name: "Open profile Renamed catalog", exact: true }).click();
  await connect.click(); await sheet.getByText("Session connected", { exact: true }).waitFor();
  await action("Disconnect").click(); await connect.waitFor(); await close();
  await saved.click(); await connect.click(); await sheet.waitFor({ state: "hidden" });
  await page.getByRole("button", { name: "Open activity collection" }).waitFor();
  await saved.click(); await action("Disconnect").click(); await connect.waitFor();

  await page.evaluate(() => window.expireMongoRevision());
  await test.click(); await sheet.getByText("Profile revision changed", { exact: true }).waitFor();
  assert.ok(await test.isDisabled()); assert.ok(await connect.isDisabled());
  await action("Reload revision").click();
  const reload = page.getByRole("dialog", { name: "Reload saved revision?" });
  await reload.getByRole("button", { name: "Keep editing" }).click();
  assert.ok(await test.isDisabled());
  await action("Reload revision").click(); await reload.getByRole("button", { name: "Reload revision" }).click();
  await sheet.getByText("Profile revision 2", { exact: true }).waitFor();
  assert.equal(await auth.inputValue(), "updated_auth");
  await sheet.getByText("No credential attached", { exact: true }).waitFor();
  await page.evaluate(() => { window.promptChoice = "session"; });
  await action("Open native entry").click();
  await sheet.getByText("Session credential attached", { exact: true }).waitFor();
  await close(); await sheet.waitFor({ state: "hidden" });
  console.log("MongoDB saved profiles passed · native handoffs, exact credential target, stale revision reload and engine switching");
}
