import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { AiKeyStatus, AiModelEntry, AiProviderEntry, AiProviderKind, AiProviderSettings } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { chooseCodex, defaultEndpoints, enterKey, kindLabels, listModels, listProviders, problem, removeKey, removeProvider, saveProvider, setLocalOnly } from "./ai-provider-native";
import "./ai-provider-settings.css";

const text = (s: string) => catalogText(s).text;
const keyText: Record<AiKeyStatus, string> = {
  notRequired: "No DataStratum key", optional: "Key optional · none stored", missing: "API key required",
  stored: "API key stored in the OS vault", session: "API key held for this session",
};
const kindOrder: AiProviderKind[] = ["openAiCompatible", "anthropic", "codex", "ollama"];
const kindHelp: Record<AiProviderKind, string> = {
  openAiCompatible: "OpenAI, OpenRouter, LM Studio or Ollama's /v1 endpoint. Use HTTPS, or HTTP with a literal loopback address such as http://127.0.0.1:1234/v1.",
  anthropic: "Anthropic Messages API. Requests use a separately billed API key.",
  codex: "Experimental. DataStratum starts your installed Codex CLI with your existing Codex login, in an empty temporary folder. Its shell, file, web, plugin and MCP tools are disabled and every command or file-change request is declined. Codex's read-only sandbox prevents writes but does not hide files you can read; DataStratum leaves Codex no tool to read them. Codex adds its own instructions and sends requests to OpenAI under your Codex account.",
  ollama: "Ollama's native chat API. A loopback endpoint must report a locally installed tool-capable model.",
};

type Form = { id: string | null; kind: AiProviderKind; label: string; endpoint: string; model: string };
const blank = (kind: AiProviderKind, codexPath: string | null): Form =>
  ({ id: null, kind, label: kindLabels[kind], endpoint: kind === "codex" ? codexPath ?? "" : defaultEndpoints[kind], model: "" });

// The host accepts plain HTTP only for a literal loopback address. Such an endpoint that the host
// does not count as local is an OpenAI-compatible server that may forward requests elsewhere.
export const forwards = (local: boolean, endpoint: string) => !local && /^http:\/\//i.test(endpoint);
export const forwardsText = "Local endpoint. DataStratum cannot see where it forwards requests.";

export function Badges({ local, experimental, endpoint }: { local: boolean; experimental: boolean; endpoint: string }) {
  return <span className="aip-badges">
    <span className={"aip-badge" + (local ? "" : " remote")} title={forwards(local, endpoint) ? forwardsText : undefined}>
      {local ? "On this device" : forwards(local, endpoint) ? "Local endpoint" : "Leaves this device"}</span>
    {experimental && <span className="aip-badge experimental">Experimental</span>}
  </span>;
}

export default function AiProviderSettingsDialog({ close }: { close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const heading = useRef<HTMLHeadingElement>(null);
  const id = useId();
  const [settings, setSettings] = useState<AiProviderSettings | null>(null);
  const [form, setForm] = useState<Form | null>(null);
  const [models, setModels] = useState<AiModelEntry[] | null>(null);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [notice, setNotice] = useState("");

  useLayoutEffect(() => {
    const d = dialog.current!, opener = document.activeElement;
    d.showModal(); heading.current?.focus();
    return () => { d.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  useEffect(() => { void run("Loading providers", listProviders); }, []);

  async function run(label: string, work: () => Promise<AiProviderSettings>, done?: string) {
    setBusy(label); setError(""); setNotice("");
    try { const next = await work(); setSettings(next); if (done) setNotice(done); return next; }
    catch (e) { setError(problem(e, "The desktop could not update the AI provider settings.")); return null; }
    finally { setBusy(""); }
  }
  const current = form?.id ? settings?.providers.find(p => p.id === form.id) : undefined;

  function edit(p: AiProviderEntry) {
    setForm({ id: p.id, kind: p.kind, label: p.label, endpoint: p.endpoint, model: p.model }); setModels(null); setNotice("");
  }
  async function submit() {
    if (!form) return;
    const saved = await run(form.id ? "Saving provider" : "Adding provider",
      () => saveProvider({ id: form.id, kind: form.kind, label: form.label.trim(), endpoint: form.endpoint.trim(), model: form.model }),
      form.id ? "Provider saved." : "Provider added. Enter a key if required, then load and choose a model.");
    if (saved && !form.id) {
      const added = saved.providers[saved.providers.length - 1];
      if (added) edit(added);
    } else if (saved) setForm(null);
  }
  async function loadModels() {
    if (!current) return;
    setBusy("Listing models from the provider"); setError(""); setNotice("");
    try {
      const list = await listModels(current.id);
      setModels(list);
      if (!list.length) setNotice("The provider listed no models.");
      else if (!form?.model) setForm(f => f && ({ ...f, model: (list.find(m => m.default) ?? list[0]).id }));
    } catch (e) { setError(problem(e, "The provider did not list its models.")); }
    finally { setBusy(""); }
  }
  const options = models ?? (form?.model ? [{ id: form.model, displayName: null, default: false }] : []);
  const dirty = !!form && (!current || current.kind !== form.kind || current.endpoint !== form.endpoint.trim() ||
    current.label !== form.label.trim() || current.model !== form.model);
  const moves = !!current && !!form && (current.kind !== form.kind || current.endpoint !== form.endpoint.trim()) &&
    (current.key === "stored" || current.key === "session");

  return <dialog ref={dialog} data-guide="assistant" className="aip-dialog" aria-labelledby={id + "-title"} onCancel={e => { e.preventDefault(); if (!busy) close(); }}>
    <header className="aip-head"><div><span className="ai-crumb">Assistant</span>
      <h2 id={id + "-title"} ref={heading} tabIndex={-1}>AI providers</h2></div>
      <button disabled={!!busy} onClick={close}>Close</button></header>
    <p>Providers receive only what you review and send from an assistant turn. Keys are entered in a native window and kept by the operating system.</p>
    {settings && <label className="ai-check aip-local"><input type="checkbox" checked={settings.localOnly} disabled={!!busy}
      onChange={e => void run("Updating local-only mode", () => setLocalOnly(e.target.checked),
        e.target.checked ? "Providers that leave this device are hidden." : "Remote providers can be selected again.")}/>
      Local providers only <small>Hide every provider that may send requests off this device, wherever a request is reviewed. This includes local OpenAI-compatible endpoints, which can forward requests.</small></label>}
    {settings && <ul className="aip-list" aria-label="Configured providers">
      {settings.providers.map(p => <li key={p.id} aria-current={form?.id === p.id ? "true" : undefined}>
        <div className="aip-row"><strong>{text(p.label)}</strong><Badges local={p.local} experimental={p.experimental} endpoint={p.endpoint}/></div>
        <div className="aip-meta"><span>{kindLabels[p.kind]}</span><code>{text(p.endpoint)}</code><span>{p.model ? <>Model <code>{text(p.model)}</code></> : "No model selected"}</span>
          <span>{keyText[p.key]}</span></div>
        <p className={p.available ? "aip-ok" : "aip-warn"}>{p.available ? "Available for review" : text(p.status)}</p>
        {p.available && forwards(p.local, p.endpoint) && <p className="aip-warn">{forwardsText}</p>}
        <div className="ai-actions"><button disabled={!!busy} onClick={() => edit(p)} aria-label={"Edit " + p.label}>Edit</button>
          {p.key !== "notRequired" && <button disabled={!!busy} aria-label={(p.key === "stored" || p.key === "session" ? "Replace API key for " : "Enter API key for ") + p.label}
            onClick={() => void run("Waiting for the native key window", () => enterKey(p.id))}>{p.key === "stored" || p.key === "session" ? "Replace API key…" : "Enter API key…"}</button>}
          {(p.key === "stored" || p.key === "session") && <button disabled={!!busy} aria-label={"Remove API key for " + p.label}
            onClick={() => void run("Removing key", () => removeKey(p.id), "Key removed. The provider is disabled until a new key is entered.")}>Remove key</button>}
          <button disabled={!!busy} aria-label={"Remove provider " + p.label} onClick={() => { if (form?.id === p.id) setForm(null);
            void run("Removing provider", () => removeProvider(p.id), "Provider and its key removed."); }}>Remove provider</button></div>
      </li>)}
      {!settings.providers.length && <li className="aip-empty">No providers configured. The built-in local Ollama route is still offered.</li>}
    </ul>}
    {!form ? settings && <div className="ai-actions"><button className="ai-primary" disabled={!!busy} onClick={() => { setForm(blank("openAiCompatible", settings.codexPath)); setModels(null); }}>Add provider…</button></div>
      : <form className="aip-form" aria-label={form.id ? "Edit provider" : "Add provider"} onSubmit={e => { e.preventDefault(); if (!busy && dirty) void submit(); }}>
        <h3>{form.id ? "Edit provider" : "Add provider"}</h3>
        <label htmlFor={id + "-kind"}>Provider type</label>
        <select id={id + "-kind"} value={form.kind} disabled={!!busy} onChange={e => {
          const kind = e.target.value as AiProviderKind;
          setForm(f => f && ({ ...blank(kind, settings?.codexPath ?? null), id: f.id, label: f.id ? f.label : kindLabels[kind] })); setModels(null);
        }}>{kindOrder.map(k => <option key={k} value={k}>{kindLabels[k]}{k === "codex" ? " (experimental)" : ""}</option>)}</select>
        <p className="aip-help">{kindHelp[form.kind]}</p>
        <label htmlFor={id + "-label"}>Name</label>
        <input id={id + "-label"} value={form.label} maxLength={64} disabled={!!busy} onChange={e => setForm(f => f && ({ ...f, label: e.target.value }))}/>
        <label htmlFor={id + "-endpoint"}>{form.kind === "codex" ? "Codex executable" : "Base URL"}</label>
        <input id={id + "-endpoint"} value={form.endpoint} spellCheck={false} disabled={!!busy} readOnly={form.kind === "codex"}
          placeholder={form.kind === "codex" ? "/absolute/path/to/codex" : defaultEndpoints[form.kind]}
          onChange={e => { setForm(f => f && ({ ...f, endpoint: e.target.value, model: "" })); setModels(null); }}/>
        {form.kind === "codex" && <>
          <p className="aip-help">{settings?.codexPath
            ? "DataStratum starts only this Codex CLI: one it found in a standard installation location or on its PATH, or one you chose. Its folders must not be writable by other users."
            : "Codex was not found in a standard installation location or on DataStratum's PATH. Choose the codex executable, or install it there and reopen this window."}</p>
          {settings?.codexRefusal && <p className="aip-warn">{text(settings.codexRefusal)}</p>}
          <div className="ai-actions"><button type="button" disabled={!!busy} onClick={() => void run("Waiting for the native file dialog", chooseCodex).then(next => {
            if (next?.codexPath) setForm(f => f && f.kind === "codex" ? { ...f, endpoint: next.codexPath ?? "", model: f.endpoint === next.codexPath ? f.model : "" } : f);
          })}>Choose Codex executable…</button></div>
        </>}
        {moves && <p className="aip-warn">Saving a new endpoint or type deletes this provider's stored key, so a key is never sent to a different service.</p>}
        <label htmlFor={id + "-model"}>Model</label>
        <div className="aip-model"><select id={id + "-model"} value={form.model} disabled={!!busy || !options.length} onChange={e => setForm(f => f && ({ ...f, model: e.target.value }))}>
          {!options.length && <option value="">{form.id ? "Load models from the provider" : "Add the provider first"}</option>}
          {options.map(m => <option key={m.id} value={m.id}>{text(m.displayName ? m.displayName + " · " + m.id : m.id)}{m.default ? " (default)" : ""}</option>)}</select>
          <button type="button" disabled={!!busy || !current || current.endpoint !== form.endpoint.trim() || current.kind !== form.kind || current.key === "missing" || (settings?.localOnly && !current.local)}
            onClick={() => void loadModels()}>Load models</button></div>
        <p className="aip-help">{current?.key === "missing" ? "Enter the API key before listing models." : settings?.localOnly && current && !current.local ? (forwards(current.local, current.endpoint)
          ? "Local providers only is on, and DataStratum cannot see where this local endpoint forwards requests. Turn it off to list models."
          : "Local providers only is on. Turn it off to list models from a provider that leaves this device.") : "The list comes from the provider. Listing sends only the key, never database content."}</p>
        <div className="ai-actions"><button className="ai-primary" disabled={!!busy || !dirty || !form.label.trim() || !form.endpoint.trim()}>{form.id ? "Save provider" : "Add provider"}</button>
          <button type="button" disabled={!!busy} onClick={() => { setForm(null); setModels(null); }}>{form.id && !dirty ? "Done" : "Cancel"}</button></div>
      </form>}
    {error && <p role="alert" className="ai-alert">{error}</p>}
    <p className="aip-status" role="status">{busy ? busy + "…" : notice}</p>
  </dialog>;
}
