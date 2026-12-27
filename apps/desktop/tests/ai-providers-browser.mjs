import assert from "node:assert/strict";
import { aiContextBridge } from "./ai-context-browser.mjs";

// Wraps the AI context bridge with an instrumented provider registry. The registry
// keeps keys on the native side: the WebView only ever sees a key status.
export function providerBridge() {
  const f = window.aiFixture, inner = window.__TAURI_INTERNALS__.invoke;
  const r = window.providerFixture = { calls:[], localOnly:false, codexPath:"/opt/codex/bin/codex", codexRefusal:null, choice:null, providers:[], next:0, keys:new Set(), failModels:false };
  // As the host: only a loopback Ollama endpoint, whose model is checked before each request,
  // counts as local. A loopback OpenAI-compatible endpoint may forward requests.
  const loopback = p => p.kind !== "codex" && /^http:\/\/(127\.0\.0\.1|\[::1\])/.test(p.endpoint);
  const local = p => p.kind === "ollama" && loopback(p);
  const need = p => p.kind === "anthropic" || (p.kind === "openAiCompatible" && !loopback(p)) ? "required" : p.kind === "ollama" && !local(p) ? "optional" : "none";
  const entry = p => {
    const req = need(p), has = r.keys.has(p.id), isLocal = local(p);
    const key = has ? "stored" : req === "required" ? "missing" : req === "optional" ? "optional" : "notRequired";
    const status = key === "missing" ? "Enter an API key to use this provider." : !p.model ? "Choose a model." :
      r.localOnly && !isLocal ? (loopback(p) ? "Local providers only is on, and DataStratum cannot see where this local endpoint forwards requests, so nothing is sent to it. Add an Ollama server with the Ollama type, or turn off Local providers only to use it." : "Hidden by local-only mode.") : "Available";
    return {...p, local:isLocal, experimental:p.kind === "codex", key, available:status === "Available", status};
  };
  const settings = () => {
    // Mirror the native route list so a closed dialog's restart sees the change.
    f.recipients.splice(2, Infinity, ...r.providers.map(entry).filter(e => e.available)
      .map(e => ({id:"provider:" + e.id, label:e.label, endpoint:e.endpoint, model:e.model, local:e.local, kind:e.kind, experimental:e.experimental})));
    return structuredClone({localOnly:r.localOnly, providers:r.providers.map(entry), codexPath:r.codexPath, codexRefusal:r.codexRefusal});
  };
  window.__TAURI_INTERNALS__.invoke = async (cmd, a = {}) => {
    if (!cmd.startsWith("ai_provider")) return inner(cmd, a);
    r.calls.push([cmd, structuredClone(a)]);
    const find = () => { const p = r.providers.find(p => p.id === a.id); if (!p) throw "Unknown AI provider."; return p; };
    if (cmd === "ai_providers_list") return settings();
    if (cmd === "ai_providers_local_only") { r.localOnly = a.enabled; return settings(); }
    if (cmd === "ai_provider_save") {
      const d = a.draft;
      if (d.kind === "openAiCompatible" && !/^(https:\/\/|http:\/\/127\.0\.0\.1)/.test(d.endpoint)) throw "Use HTTPS, or HTTP with a literal loopback address.";
      if (d.id) {
        const p = r.providers.find(p => p.id === d.id);
        if (p.kind !== d.kind || p.endpoint !== d.endpoint) r.keys.delete(p.id);
        Object.assign(p, {kind:d.kind, label:d.label, endpoint:d.endpoint, model:d.model});
      } else r.providers.push({id:"p" + ++r.next, kind:d.kind, label:d.label, endpoint:d.endpoint, model:d.model});
      return settings();
    }
    if (cmd === "ai_provider_remove") { find(); r.keys.delete(a.id); r.providers = r.providers.filter(p => p.id !== a.id); return settings(); }
    if (cmd === "ai_provider_key") { const p = find(); if (need(p) === "none") throw "This provider does not take a DataStratum key."; r.keys.add(p.id); return settings(); }
    if (cmd === "ai_provider_codex_choose") {
      // The native file dialog: a refused choice is an error, a cancelled one changes nothing.
      const c = r.choice; r.choice = null;
      if (c?.refusal) throw c.refusal;
      if (c?.path) { r.codexPath = c.path; r.codexRefusal = null; }
      return settings();
    }
    if (cmd === "ai_provider_key_remove") { find(); r.keys.delete(a.id); return settings(); }
    if (cmd === "ai_provider_models") {
      const p = find();
      if (r.failModels) throw "The provider rejected the API key (authentication_failed).";
      return p.kind === "codex" ? [{id:"codex-small", displayName:"Codex small", default:false}, {id:"codex-large", displayName:"Codex large", default:true}]
        : [{id:"gpt-fixture-a", displayName:null, default:false}, {id:"gpt-fixture-b", displayName:null, default:false}];
    }
    throw Error("Unexpected command " + cmd);
  };
}

export async function verifyAiProviders(browser, origin, watch) {
  const p = await browser.newPage({viewport:{width:1440,height:900}});
  watch(p); await p.addInitScript(aiContextBridge); await p.addInitScript(providerBridge);
  const dialog = p.getByRole("dialog", {name:"AI providers"});
  const b = n => dialog.getByRole("button", {name:n, exact:true});
  const status = () => dialog.getByRole("status");
  const calls = c => p.evaluate(c => window.providerFixture.calls.filter(x => x[0] === c), c);
  const item = name => dialog.getByRole("list", {name:"Configured providers"}).getByRole("listitem").filter({hasText:name});
  try {
    await p.goto(origin); await p.getByRole("button", {name:"orders", exact:true}).click();
    await p.getByRole("button", {name:"Configure one turn", exact:true}).click();
    await p.getByRole("heading", {name:"Prepare an assistant turn", exact:true}).waitFor();
    const opener = p.getByRole("button", {name:"AI providers…", exact:true});
    await opener.click(); await dialog.waitFor();
    assert(await dialog.getByRole("heading", {name:"AI providers"}).evaluate(n => n === document.activeElement));
    await dialog.getByText(/No providers configured/).waitFor();

    // Add an OpenAI-compatible provider: the key is entered natively, models come from the provider.
    await b("Add provider…").click();
    assert.equal(await dialog.getByLabel("Provider type").inputValue(), "openAiCompatible");
    assert.equal(await dialog.getByLabel("Base URL").inputValue(), "https://api.openai.com/v1");
    await dialog.getByLabel("Name").fill("Fixture OpenAI");
    assert(await b("Load models").isDisabled());
    await dialog.getByLabel("Base URL").fill("http://example.invalid/v1"); await b("Add provider").click();
    assert.match(await dialog.getByRole("alert").innerText(), /HTTPS/);
    await dialog.getByLabel("Base URL").fill("https://api.openai.com/v1"); await b("Add provider").click();
    await dialog.getByRole("heading", {name:"Edit provider"}).waitFor();
    await item("Fixture OpenAI").getByText("API key required").waitFor();
    await item("Fixture OpenAI").getByText("Leaves this device").waitFor();
    assert(await b("Load models").isDisabled());
    await b("Enter API key for Fixture OpenAI").click();
    await item("Fixture OpenAI").getByText("API key stored in the OS vault").waitFor();
    assert.deepEqual((await calls("ai_provider_key"))[0][1], {id:"p1"}, "the WebView passes only a reference");
    await b("Load models").click();
    await dialog.getByRole("option", {name:"gpt-fixture-b"}).waitFor({state:"attached"});
    assert.equal(await dialog.getByLabel("Model").inputValue(), "gpt-fixture-a");
    await dialog.getByLabel("Model").selectOption("gpt-fixture-b"); await b("Save provider").click();
    await item("Fixture OpenAI").getByText("Available for review").waitFor();
    assert.equal((await calls("ai_provider_save")).at(-1)[1].draft.model, "gpt-fixture-b");
    assert(!JSON.stringify(await p.evaluate(() => window.providerFixture.calls)).match(/sk-|apiKey|secret/i));

    // A model-listing failure shows the redacted native error.
    await b("Edit Fixture OpenAI").click(); await p.evaluate(() => window.providerFixture.failModels = true);
    await b("Load models").click(); assert.match(await dialog.getByRole("alert").innerText(), /authentication_failed/);
    await p.evaluate(() => window.providerFixture.failModels = false);

    // Changing the endpoint warns that the stored key is deleted, and saving does so.
    await dialog.getByLabel("Base URL").fill("https://openrouter.invalid/api/v1");
    await dialog.getByText(/deletes this provider's stored key/).waitFor();
    assert(await b("Load models").isDisabled());
    await b("Cancel").click(); assert.equal(await dialog.getByText(/deletes this provider's stored key/).count(), 0);

    // Codex is labelled experimental and needs no DataStratum key.
    await b("Add provider…").click(); await dialog.getByLabel("Provider type").selectOption("codex");
    await dialog.getByText(/Experimental\. DataStratum starts your installed Codex CLI/).waitFor();
    assert.equal(await dialog.getByLabel("Codex executable").inputValue(), "/opt/codex/bin/codex");
    assert.equal(await dialog.getByLabel("Codex executable").getAttribute("readonly"), "");
    await dialog.getByText(/starts only this Codex CLI/).waitFor();
    // Another Codex is chosen in the native file dialog; the WebView never sends a path.
    await p.evaluate(() => { const r = window.providerFixture; r.choice = {refusal:"DataStratum did not use the Codex CLI at /srv/shared/codex because another account can change /srv/shared."};
      r.codexRefusal = "DataStratum did not use the Codex CLI at /usr/local/bin/codex because another account can change /usr/local/bin."; });
    await b("Choose Codex executable…").click();
    assert.match(await dialog.getByRole("alert").innerText(), /another account can change \/srv\/shared/);
    await b("Choose Codex executable…").click();
    await dialog.getByText(/another account can change \/usr\/local\/bin/).waitFor();
    assert.equal(await dialog.getByLabel("Codex executable").inputValue(), "/opt/codex/bin/codex");
    await p.evaluate(() => { window.providerFixture.choice = {path:"/home/fixture/.local/bin/codex"}; });
    await b("Choose Codex executable…").click();
    await p.waitForFunction(() => document.querySelector("#" + CSS.escape(document.querySelector("label[for$='-endpoint']").htmlFor)).value === "/home/fixture/.local/bin/codex");
    assert.equal(await dialog.getByText(/another account can change/).count(), 0);
    assert.deepEqual((await calls("ai_provider_codex_choose")).map(c => c[1]), [{}, {}, {}]);
    await b("Add provider").click(); await dialog.getByRole("heading", {name:"Edit provider"}).waitFor();
    const codex = item("Codex app server");
    await codex.getByText("Experimental").waitFor(); await codex.getByText("No DataStratum key").waitFor();
    assert.equal(await codex.getByRole("button", {name:/API key/}).count(), 0);
    await b("Load models").click(); assert.equal(await dialog.getByLabel("Model").inputValue(), "codex-large");
    await b("Save provider").click(); await codex.getByText("Available for review").waitFor();

    // A loopback OpenAI-compatible endpoint can forward requests: it is never labelled as on this device.
    const forwardsText = "Local endpoint. DataStratum cannot see where it forwards requests.";
    await b("Add provider…").click(); await dialog.getByLabel("Provider type").selectOption("openAiCompatible");
    await dialog.getByLabel("Name").fill("Fixture gateway"); await dialog.getByLabel("Base URL").fill("http://127.0.0.1:4000/v1");
    await b("Add provider").click(); await dialog.getByRole("heading", {name:"Edit provider"}).waitFor();
    await b("Load models").click(); await b("Save provider").click();
    const gateway = item("Fixture gateway");
    await gateway.getByText("Available for review").waitFor();
    await gateway.getByText("Local endpoint", {exact:true}).waitFor();
    await gateway.getByText(forwardsText, {exact:true}).waitFor();
    assert.equal(await gateway.getByText("On this device").count(), 0);

    // Local-only hides every provider that leaves this device.
    await dialog.getByRole("checkbox", {name:/Local providers only/}).check();
    await status().getByText("Providers that leave this device are hidden.").waitFor();
    await item("Fixture OpenAI").getByText("Hidden by local-only mode.").waitFor();
    await codex.getByText("Hidden by local-only mode.").waitFor();
    await b("Edit Fixture OpenAI").click(); assert(await b("Load models").isDisabled());
    await dialog.getByText(/Turn it off to list models/).waitFor(); await b("Done").click();
    // A saved loopback OpenAI-compatible provider is refused with the reason, not used.
    await gateway.getByText(/cannot see where this local endpoint forwards requests, so nothing is sent to it/).waitFor();
    await b("Edit Fixture gateway").click(); assert(await b("Load models").isDisabled());
    await dialog.getByText(/cannot see where this local endpoint forwards requests\. Turn it off to list models/).waitFor(); await b("Done").click();
    await dialog.getByRole("checkbox", {name:/Local providers only/}).uncheck();
    await item("Fixture OpenAI").getByText("Available for review").waitFor();
    await gateway.getByText("Available for review").waitFor();
    await b("Remove provider Fixture gateway").click(); await gateway.waitFor({state:"detached"});

    // Removing the key disables the provider.
    await b("Remove API key for Fixture OpenAI").click();
    await item("Fixture OpenAI").getByText("Enter an API key to use this provider.").waitFor();
    await b("Enter API key for Fixture OpenAI").click(); await item("Fixture OpenAI").getByText("Available for review").waitFor();

    for (const [width,height] of [[1440,900],[820,680],[390,740]]) {
      await p.setViewportSize({width,height});
      assert(await dialog.evaluate(d => d.scrollWidth <= d.clientWidth + 1), "provider dialog overflow at " + width);
    }
    await p.setViewportSize({width:1440,height:900});

    // Closing reopens the context with the configured routes, badged where they are reviewed.
    const opened = await p.evaluate(() => window.aiFixture.contexts);
    await p.keyboard.press("Escape"); await dialog.waitFor({state:"detached"});
    await p.waitForFunction(n => window.aiFixture.contexts > n, opened);
    await p.waitForFunction(() => document.activeElement?.textContent === "AI providers…");
    await p.getByRole("heading", {name:"Prepare an assistant turn", exact:true}).waitFor();
    const choice = p.getByLabel("Provider and model");
    await choice.getByRole("option", {name:"Codex app server · codex-large · leaves this device · experimental"}).waitFor({state:"attached"});
    assert(await choice.getByRole("option", {name:/Fixture OpenAI · gpt-fixture-b · leaves this device/}).isDisabled());
    await p.getByRole("checkbox", {name:"Local endpoints only", exact:true}).click();
    await p.getByRole("button", {name:"Enable remote selection", exact:true}).click();
    await choice.selectOption("provider:p2");
    const facts = p.locator(".ai-facts");
    await facts.getByText("Experimental").waitFor(); await facts.getByText("Leaves this device").waitFor();
    await p.getByRole("button", {name:"Review first request", exact:true}).click();
    await p.getByRole("heading", {name:"Review first request", exact:true}).waitFor();
    await p.getByText(/goes to your installed Codex CLI/).waitFor();
    assert.equal(await p.evaluate(() => window.aiFixture.calls.filter(c => c[0] === "send").length), 0);

    // Removing a provider removes it from the list.
    await p.getByRole("button", {name:"Cancel turn", exact:true}).click();
    await opener.click(); await dialog.waitFor();
    await b("Remove provider Codex app server").click(); await status().getByText("Provider and its key removed.").waitFor();
    assert.equal(await item("Codex app server").count(), 0);
    await b("Close").click(); await dialog.waitFor({state:"detached"});
  } finally { await p.close(); }
  console.log("AI provider settings passed: native key reference only, provider model listing, endpoint-change key deletion, local-only hiding, experimental Codex labelling, the native Codex executable choice and reviewed-route badges.");
}
