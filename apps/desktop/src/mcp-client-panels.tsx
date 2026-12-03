import { useId, useLayoutEffect, useRef, useState } from "react";
import type { McpClient, McpGrant, McpPending } from "../../../packages/contracts/src/index";
import { objectName, text } from "./mcp-grant-review";

export function Identity({ client }: { client: McpPending | McpClient | undefined }) {
  if (!client) return <><header><h2>Local bridge</h2><p>Standard input and output</p></header>
    <div className="mcp-section"><h3>Desktop authority</h3><p>DataStratum pairs local bridge sessions and controls their database grants.</p></div></>;
  const online = !("connected" in client) || client.connected;
  return <><header><h2>Client identity</h2><span className="mcp-peer">{online ? "Local OS account matched" : "Bridge offline"}</span></header>
    <div className="mcp-section"><dl>
      <div><dt>Client-supplied label</dt><dd><bdi>{text(client.label)}</bdi></dd></div>
      {"status" in client && <div><dt>Registration</dt><dd><code>{text(client.id.slice(0,8))}</code></dd></div>}
      <div><dt>Transport</dt><dd>Local bridge · STDIO</dd></div>
      <div><dt>Desktop session</dt><dd>{"connected" in client ? client.connected ? "Connected" : "Disconnected" : "Awaiting pairing"}</dd></div>
      <div><dt>{client.clientKeyFingerprint ? "Verified client key" : "Verified bridge session key"}</dt>
        <dd><code>{(client.clientKeyFingerprint ?? client.keyFingerprint).slice(0,8)} … {(client.clientKeyFingerprint ?? client.keyFingerprint).slice(-6)}</code></dd></div></dl>
      <details><summary>Identity evidence</summary>
        <p>{client.clientKeyFingerprint ? "The client proved possession of an independent signing key." : "The bridge proved possession of its per-session key."} The client chooses its own display label.</p>
        {client.keyFingerprint && <><p>Bridge session key</p><code>{text(client.keyFingerprint)}</code></>}{client.clientKeyFingerprint && <><p>Independent client key</p><code>{text(client.clientKeyFingerprint)}</code></>}</details>
    </div></>;
}

export function Configuration({ configuration, message }: {configuration: string | null; message: string}) {
  const block = useRef<HTMLPreElement>(null);
  const [copied, setCopied] = useState("");
  async function copy() {
    if (!configuration) return;
    try { await navigator.clipboard.writeText(configuration); setCopied("Configuration copied."); }
    catch {
      if (!block.current) return;
      const r = document.createRange(); r.selectNodeContents(block.current);
      const selection = window.getSelection(); selection?.removeAllRanges(); selection?.addRange(r);
      setCopied("Configuration selected. Use your system copy shortcut.");
    }
  }
  return <><header><h2>Configure client</h2><p>Add the installed DataStratum bridge to your external MCP client.</p></header>
    <div className="mcp-section">{configuration ? <><pre tabIndex={0} ref={block}>{configuration}</pre>
      <button onClick={() => void copy()}>Copy configuration</button><p role="status">{copied}</p></> : <p role="status">{message || "The installed local bridge is unavailable."}</p>}</div>
    {configuration && <div className="mcp-section"><h3>Start the bridge from your client</h3><p>Keep DataStratum open. When the client initializes its STDIO connection, choose the pending request and enter the code from its local pairing window.</p></div>}</>;
}

export function Pair({ request, busy, reconnect, setReconnect, confirm, decline }: {request: McpPending; busy: boolean; reconnect: boolean;
  setReconnect: (checked: boolean) => void; confirm: (code: string) => void; decline: () => void }) {
  const [code, setCode] = useState("");
  const done = request.attemptsLeft <= 0 || request.remainingSeconds <= 0;
  return <><header><h2>Confirm the pairing code</h2><p>Enter the code from the local pairing window for the connection you started.</p></header>
    <form onSubmit={e => { e.preventDefault(); if (!busy && !done && /^\d{6}$/.test(code)) {setCode(""); confirm(code);} }}>
      <div className="mcp-section"><label>One-time code<input type="text" inputMode="numeric" autoComplete="off" maxLength={6} placeholder="6 digits"
        disabled={busy || done} value={code} onChange={e => setCode(e.target.value)} /></label>
        <p>{request.attemptsLeft} {request.attemptsLeft === 1 ? "attempt" : "attempts"} remaining · Expires in {request.remainingSeconds} seconds</p></div>
      <div className="mcp-section"><label className="mcp-check"><input type="checkbox" disabled={!request.clientKeyFingerprint || busy || done} checked={reconnect}
        onChange={e => setReconnect(e.target.checked)}/>Allow reconnect with the verified client key until grant expiry</label>
        <p>{request.clientKeyFingerprint ? "Each new session must prove the independent client key." : "Standard STDIO clients pair this bridge session only."}</p></div>
      <div className="mcp-actions"><button className="mcp-primary" disabled={busy || done || !/^\d{6}$/.test(code)}>Confirm pairing</button>
        <button type="button" disabled={busy || done} onClick={decline}>Decline</button></div>
    </form></>;
}

export const statusName: Record<string,string> = {
  paired: "Paired", active: "Active metadata grant", revoked: "Client access revoked", expired: "Grant expired",
  stale: "Connection or object changed", disconnected: "Bridge disconnected",
};
const statusMessage: Record<string,string> = {
  paired: "Pairing is complete. Review a grant to share column definitions, a saved schema comparison, one page of table rows or a query estimate.",
  revoked: "The registration and its reconnect authority have ended. Metadata already delivered may remain with the client.",
  expired: "This grant has expired. Start a new pairing request to review access again.",
  stale: "The reviewed scope is no longer current. A new grant requires a fresh review.",
  disconnected: "The local bridge session ended. A standard client starts a new pairing request when it reconnects.",
};
function ScopeTable({ grant }: {grant: McpGrant}) {
  const expires = new Date(grant.expiresAt);
  const facts = [
    ["Tool","describe_object"], ["Object",objectName(grant.schema,grant.table)], ["Columns",grant.columns.map(text).join(", ")],
    ["Data rows","0 · Metadata grant"], ["Expires",Number.isFinite(expires.getTime()) ? expires.toLocaleString() + " local time" : text(grant.expiresAt)],
    ["Reconnect",grant.reconnect ? "Verified client key · Same unexpired grant" : "Current bridge session only"],
  ];
  return <table className="mcp-table"><thead><tr><th>Access</th><th>Authorized scope</th></tr></thead><tbody>
    {facts.map(([name,value]) => <tr key={name}><th scope="row">{name}</th><td>{value}</td></tr>)}</tbody></table>;
}
export function Session({ client }: {client: McpClient}) {
  const grant = client.grant;
  return <><header><h2>{statusName[client.status] ?? "Client status unavailable"}</h2><p>{grant ?
    [text(grant.connectionName),text(grant.database),"Revision " + grant.connectionRevision,text(grant.role)].join(" · ") : text(client.label)}</p></header>
    {client.status === "active" && grant ? <>{!client.connected && <p className="mcp-section">Bridge disconnected. A new session can resume this grant after fresh client-key proof.</p>}
      <ScopeTable grant={grant}/></> : <p className="mcp-section">{statusMessage[client.status] ?? "Refresh the client list to check this registration."}</p>}</>;
}
export function RevokeDialog({ close, label, scope = "client" }: {close: (yes: boolean) => void; label: string; scope?:"catalog"|"query"|"row"|"comparison"|"sql"|"client"}) {
  const dialog = useRef<HTMLDialogElement>(null), cancel = useRef<HTMLButtonElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const d = dialog.current!, opener = document.activeElement;
    d.showModal(); cancel.current?.focus();
    return () => {d.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus();};
  }, []);
  return <dialog ref={dialog} className="mcp-modal" aria-labelledby={id} onCancel={e => {e.preventDefault(); close(false);}}>
    <h2 id={id}>{scope==="catalog" ? "Revoke catalog grant?" : scope==="query" ? "Revoke query grant?" : scope==="row" ? "Revoke row grant?" : scope==="comparison" ? "Revoke comparison grant?" : scope==="sql" ? "Revoke SQL grant?" : "Revoke client access?"}</h2>{scope==="catalog" ? <p>End future catalog disclosures to <bdi>{text(label)}</bdi>. The client may retain names and relationships it has already received.</p> : scope==="query" ? <p>End access to the estimate and any pending editor opening for <bdi>{text(label)}</bdi>. The client may retain plan fields already delivered.</p> : scope==="row" ? <p>End future access to this row window for <bdi>{text(label)}</bdi>. The client may retain values it already received.</p> : scope==="comparison" ? <p>End access to this comparison and future proposal requests for <bdi>{text(label)}</bdi>. The client may retain results already delivered.</p> : scope==="sql" ? <p>Stop SQL access for <bdi>{text(label)}</bdi> on this connection. A running statement is cancelled and pending results are withdrawn. The client may retain results it already received.</p> : <p>End the registration for <bdi>{text(label)}</bdi>, its active sessions and reconnect authority. This stops future deliveries. The client may retain metadata it has already received.</p>}
    <div className="mcp-actions"><button ref={cancel} onClick={() => close(false)}>Cancel</button><button className="mcp-primary" onClick={() => close(true)}>{scope==="catalog" ? "Revoke catalog access" : scope==="query" ? "Revoke query access" : scope==="row" ? "Revoke row access" : scope==="comparison" ? "Revoke comparison access" : scope==="sql" ? "Revoke SQL access" : "Revoke access"}</button></div>
  </dialog>;
}
