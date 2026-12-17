import {useRef, useState} from "react";
import {invoke} from "./native";
import type {McpSetupPreview, McpClientsState} from "../../../packages/contracts/src/index";
import {assistants, bridgeConfig, setupInstructions, type Assistant} from "./ai-integration-setup-config";
import {text} from "./mcp-grant-review";
import {clock} from "./ai-pairing-requests";

export function CopyBlock({value, label, primary=false}: {value:string; label:string; primary?:boolean}) {
  const block = useRef<HTMLPreElement>(null);
  const [feedback, setFeedback] = useState("");
  async function copy() {
    try {
      await navigator.clipboard.writeText(value);
      setFeedback("Copied.");
    } catch {
      if (!block.current) return;
      const range = document.createRange();
      range.selectNodeContents(block.current);
      const selection = window.getSelection();
      selection?.removeAllRanges();
      selection?.addRange(range);
      setFeedback("Use your system copy shortcut to copy the selected text.");
    }
  }
  return <div className="ai-copy">
    <pre dir="ltr" tabIndex={0} ref={block}>{value}</pre>
    <div className="ai-buttons"><button className={primary ? "mcp-primary" : ""} onClick={() => void copy()}>{label}</button>
      <span role="status">{feedback}</span></div>
  </div>;
}

export function Progress({step}: {step: number}) {
  return <ol className="mcp-steps" aria-label="Setup progress">
    {["Choose assistant","Confirm code","Choose database access","Verify it works"].map((name,index) =>
      <li key={name} aria-current={step === index ? "step" : undefined}>{name}</li>)}
  </ol>;
}

function ManualSetup({app,configuration,message}: {app:Assistant; configuration:string|null; message:string}) {
  const [local, setLocal] = useState(false);
  const manual = useRef<HTMLDivElement>(null);
  const bridge = bridgeConfig(configuration);
  if (!bridge) return <div className="mcp-section" role="status">
    <h3>Bridge unavailable</h3>
    <p>{message ? text(message) : "DataStratum could not verify its local MCP companion."} Check the desktop installation and restart DataStratum.</p>
  </div>;
  const help = setupInstructions(app, bridge, local);
  return <div className="mcp-section">
    {(app === "codex" || app === "claudeDesktop" || app === "cursor") && <LocalSetup app={app} showManual={() => manual.current?.focus()}/>}
    <section ref={manual} tabIndex={-1} aria-label="Manual setup">
    {app === "vscode" && <label>Configuration format<select value={local ? "local" : "copilot"} onChange={e=>setLocal(e.target.value==="local")}>
      <option value="copilot">Copilot · mcp-config.json</option><option value="local">VS Code (legacy) · mcp.json</option></select></label>}
    <h3>{help.title}</h3>
    {(app==="codex" || app==="cursor" || app==="claudeDesktop") && <p>Use this manual option only if you did not install above.</p>}
    {help.command || help.json ? <p>{help.step}</p> : <p>This path contains special quotation marks. Use file setup instead.</p>}
    {help.command && <CopyBlock value={help.command} label="Copy command" primary/>}
    {help.alternative && <details open={!help.command}><summary>Use Codex config.toml instead</summary>
      <p>Add this section once to config.toml in your Codex home folder (normally .codex under your home directory). Keep existing settings. Restart Codex.</p>
      <CopyBlock value={help.alternative} label="Copy TOML"/></details>}
    {help.json && <><p>If the file already contains servers, merge only the datastratum entry. Keep other settings intact.</p>
      <CopyBlock key={help.json} value={help.json} label="Copy configuration" primary/></>}
    {!help.json && <details><summary>Advanced · Local STDIO configuration</summary>
      <CopyBlock value={JSON.stringify({mcpServers:{datastratum:bridge}},null,2)} label="Copy configuration"/></details>}
    <details><summary>Remove this integration</summary><p>Revoke the assistant’s access in DataStratum first. {help.remove}</p></details>
    </section>
  </div>;
}

export function AssistantSetup({view, selectRequest, busy, signIn}: {view:McpClientsState;selectRequest:(id:string)=>void;busy:boolean;signIn?:React.ReactNode}) {
  const [app,setApp] = useState<Assistant>("codex");
  return <>
    <Progress step={0}/>
    <div className="ai-setup" data-pending={!!view.pending.length}>
      <section className="mcp-card">
        <header><h2>Choose assistant</h2><p>Keep DataStratum open on this computer. Choose the app that will start the local MCP server.</p></header>
        <div className="mcp-section ai-chooser">
          {Object.entries(assistants).map(([id,name])=><button key={id} aria-pressed={app===id} onClick={()=>setApp(id as Assistant)}>{name}</button>)}
        </div>
        <ManualSetup key={app+view.configuration} app={app} configuration={view.configuration} message={view.message}/>
      </section>
      <div className="ai-stack"><section className="mcp-card"><header><h2>Pair in DataStratum</h2></header>
        <div className="mcp-section"><p>After setup, restart your assistant or enable the datastratum server in its MCP settings. Nothing opens until the assistant asks DataStratum for data.</p>
          <p>Then one request appears in this window. Choose Review request, and a DataStratum window opened by the assistant shows a six-digit code. Type the code here, never in chat. Only confirm a request you started. Pairing grants no database access.</p>
          {!view.pending.length && <p className="ai-wait" role="status">No pairing request yet. Ask your assistant to use DataStratum.</p>}
          {!!view.pending.length && <ul className="ai-pending-list" aria-label="Pairing requests">{view.pending.map(req=><li key={req.id}><button className="ai-pending" disabled={busy} onClick={()=>selectRequest(req.id)}>
            Review request · <bdi>{text(req.label)}</bdi> · Request {req.sequence} · Ends in {clock(req.remainingSeconds)}</button></li>)}</ul>}
          <details><summary>No code appeared?</summary>
            <p>Check that the server is enabled and uses the local command above. Choose Review request again to ask for the code. If the request expired, ask the assistant to use DataStratum again.</p>
          </details>
        </div>
      </section>{signIn}</div>
    </div>
  </>;
}

const previewNotices = new Set([
  "This assistant uses manual setup.",
  "Claude Desktop uses manual setup on this platform.",
  "Use an absolute, displayable assistant configuration path.",
  "The local MCP bridge is unavailable.",
  "The installed MCP companion is unavailable.",
  "The installed MCP companion was not found.",
  "Cursor would expand part of the local path. Use manual setup.",
  "Too many configuration previews are open. Try again after an earlier preview expires.",
  "The assistant configuration cannot be opened safely. Use manual setup.",
  "The assistant configuration cannot be safely updated. Use manual setup.",
  "The assistant configuration exceeds the supported file size.",
  "The configuration exceeds the supported file size.",
  "The configuration is invalid or ambiguous. Use manual setup.",
  "A different entry already uses the name datastratum. Review it in your assistant’s settings.",
  "There is no DataStratum entry to remove.",
  "The DataStratum entry is already installed.",
]);

function commandNotice(reason: unknown) {
  return typeof reason === "string" ? reason
    : reason && typeof reason === "object" && "message" in reason && typeof reason.message === "string" ? reason.message : "";
}

// Applying rewrites the file. Say what changes beyond the entry itself.
// Applying always writes a new file, saved for the current user only.
const ownerOnly = "It is saved with permissions for your user only; other permissions, access lists and extended attributes on it are not kept. ";
function reformatting(preview: McpSetupPreview) {
  const path = preview.path.toLowerCase();
  if (path.endsWith(".json")) return "Applying rewrites this file: its top level and server list are re-indented and use LF line endings. Other entries keep their content. " + ownerOnly;
  if (path.endsWith(".toml") && preview.remove) return "Applying rewrites this file. A comment written directly above the datastratum section may be removed with it. " + ownerOnly;
  return "Applying rewrites this file. " + ownerOnly;
}

function previewFailure(reason: unknown) {
  const message = commandNotice(reason);
  return previewNotices.has(message) ? message : "DataStratum could not preview the assistant’s settings.";
}

const applyNotices = new Set([
  "Confirm the reviewed configuration change before applying it.",
  "The configuration or review changed. Preview it again before applying.",
  "The change was published, but its final state could not be confirmed. Check the assistant’s settings.",
]);
const installed = "The local DataStratum entry was installed. Restart your assistant to load it.";
const removed = "The local DataStratum entry was removed. Existing client access can be revoked separately.";
const recoveryNotice = /^A concurrent configuration change could not be reconciled\. Compare the configuration and the recovery entry \.datastratum-[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}\.tmp in the same directory before retrying\. Keep the recovery entry until the intended settings are restored\.$/;

function LocalSetup({app,showManual}: {app:Assistant;showManual:()=>void}) {
  const [preview,setPreview] = useState<McpSetupPreview|null>(null);
  const [notice,setNotice] = useState("");
  const [recoveryPath,setRecoveryPath] = useState("");
  const [manualAvailable,setManualAvailable] = useState(false);
  const [busy,setBusy] = useState(false);
  const running = useRef(false);
  async function inspect(remove:boolean) {
    if (running.current) return;
    running.current=true; setBusy(true); setPreview(null); setNotice(""); setRecoveryPath(""); setManualAvailable(false);
    try {
      const next=await invoke<McpSetupPreview>("mcp_setup_preview",{assistant:app,remove});
      if (!next?.id || next.assistant !== app || next.remove !== remove || typeof next.path !== "string"
        || typeof next.configuration !== "string" || typeof next.notice !== "string" || typeof next.canApply !== "boolean") throw Error();
      if (next.canApply) setPreview(next);
      else { setNotice(previewFailure(next.notice)); setManualAvailable(true); }
    } catch (reason) {
      setNotice(previewFailure(reason)); setManualAvailable(true);
    } finally {running.current=false;setBusy(false);}
  }
  async function apply(review:McpSetupPreview) {
    if (running.current || !review.canApply || review !== preview || review.assistant !== app) return;
    running.current=true; setPreview(null); setBusy(true); setNotice(""); setRecoveryPath("");
    function applyFailure(reason: unknown) {
      const message = commandNotice(reason);
      // Native generates only a UUID v4 basename. Never display paths or prose
      // supplied by an unrecognized setup error.
      if (recoveryNotice.exec(message)?.[0] === message) {
        setNotice(message);
        setRecoveryPath(review.path);
      } else setNotice(applyNotices.has(message) || previewNotices.has(message) ? message
        : "The change was not confirmed. Check the assistant’s settings before trying again.");
    }
    try {
      const result=await invoke<string>("mcp_setup_apply",{reviewId:review.id,consent:true});
      if (result === (review.remove ? removed : installed)) setNotice(result);
      else applyFailure(result);
    } catch (reason) {
      applyFailure(reason);
    } finally {running.current=false;setBusy(false);}
  }
  return <section className="ai-install" aria-label="Local installation">
    <h3>Manage local settings</h3>
    <p>Preview the file and entry before changing anything. After installation, restart the assistant. Removing the entry does not revoke a live session.</p>
    <div className="ai-buttons"><button disabled={busy} onClick={()=>void inspect(false)}>Preview install</button>
      <button disabled={busy} onClick={()=>void inspect(true)}>Preview removal</button></div>
    {busy && <p role="status">Checking local settings…</p>}
    {notice && <div role="status"><p>{notice}</p>{recoveryPath && <p>Reviewed configuration file <code dir="ltr">{text(recoveryPath)}</code></p>}</div>}
    {manualAvailable && <button type="button" onClick={showManual}>Go to manual setup</button>}
    {preview && <div className="mcp-disclosure">
      <strong>{preview.remove ? "Remove" : "Install"} · {assistants[app]}</strong>
      <p><code dir="ltr">{text(preview.path)}</code></p><p>{text(preview.notice)}</p>
      {preview.configuration && <pre dir="ltr" tabIndex={0}>{preview.configuration}</pre>}
      <p>{reformatting(preview)}Save your edits and close other editors for this file before applying.</p>
      <div className="ai-buttons">{preview.canApply && <button className="mcp-primary" onClick={()=>void apply(preview)}>
        {preview.remove ? "Remove configuration" : "Install configuration"}</button>}
        <button onClick={()=>setPreview(null)}>Cancel</button></div>
    </div>}
  </section>;
}
