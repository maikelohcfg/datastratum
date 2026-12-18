import { useId, useLayoutEffect, useRef } from "react";
import type { McpClient, McpGrant, McpPending } from "../../../packages/contracts/src/index";
import { objectName, text } from "./mcp-grant-review";
import type { McpAssistantTrustView } from "./ai-trust";
import { trustEnds } from "./ai-trusted-assistants";

export function Identity({ client, trust }: { client: McpPending | McpClient | undefined; trust?: McpAssistantTrustView }) {
  if (!client) return <><header><h2>Local bridge</h2><p>Standard input and output</p></header>
    <div className="mcp-section"><h3>Desktop authority</h3><p>DataStratum pairs local bridge sessions and controls their database grants.</p></div></>;
  const online = !("connected" in client) || client.connected;
  if ("signedIn" in client && client.signedIn) return <><header><h2>Client identity</h2><span className="mcp-peer">{online ? "Signed in" : "Session ended"}</span></header>
    <div className="mcp-section"><dl>
      <div><dt>Name chosen at sign-in</dt><dd><bdi>{text(client.label)}</bdi></dd></div>
      <div><dt>Session</dt><dd><code>{text(client.id.slice(0,8))}</code></dd></div>
      <div><dt>Connection</dt><dd>Local address · HTTP</dd></div>
      <div><dt>Trust</dt><dd>{trust ? trustEnds(trust) : "Ended or not read yet"}</dd></div>
      <div><dt>Trust ID</dt><dd><code>…{text(client.signedIn.trustId.slice(-6))}</code></dd></div></dl>
      <details><summary>Identity evidence</summary>
        <p>This session holds the sign-in that you approved with a code, from a process of your user account. That does not prove which product it is: the app chose its own name when it signed in.</p>
        <p>Database access ends with this session, so it cannot be remembered.</p></details>
    </div></>;
  return <><header><h2>Client identity</h2><span className="mcp-peer">{online ? "Local OS account matched" : "Bridge offline"}</span></header>
    <div className="mcp-section"><dl>
      <div><dt>Client-supplied label</dt><dd><bdi>{text(client.label)}</bdi></dd></div>
      {"status" in client && <div><dt>Session</dt><dd><code>{text(client.id.slice(0,8))}</code></dd></div>}
      <div><dt>Transport</dt><dd>Local bridge · STDIO</dd></div>
      <div><dt>Desktop session</dt><dd>{"connected" in client ? client.connected ? "Connected" : "Disconnected" : "Awaiting pairing"}</dd></div>
      <div><dt>{client.clientKeyFingerprint ? "Has its own security key" : "Session key only"}</dt>
        <dd><code>{(client.clientKeyFingerprint ?? client.keyFingerprint).slice(0,8)} … {(client.clientKeyFingerprint ?? client.keyFingerprint).slice(-6)}</code></dd></div></dl>
      <details><summary>Identity evidence</summary>
        <p>{client.clientKeyFingerprint ? "The assistant proved that it holds its own signing key, so access can be remembered for it." : "The bridge proved that it holds a key for this session only, so access cannot be remembered for it."} This does not prove which product it is: the assistant chooses its own name.</p>
        {client.keyFingerprint && <><p>Bridge session key</p><code>{text(client.keyFingerprint)}</code></>}{client.clientKeyFingerprint && <><p>Independent client key</p><code>{text(client.clientKeyFingerprint)}</code></>}</details>
    </div></>;
}

export const statusName: Record<string,string> = {
  paired: "Paired", active: "Active metadata grant", revoked: "Client access revoked", expired: "Grant expired",
  stale: "Connection or object changed", disconnected: "Bridge disconnected",
};
const statusMessage: Record<string,string> = {
  paired: "Only the access you grant is available to this session.",
  revoked: "This session has ended and cannot reconnect without pairing again. Data already delivered may remain with the assistant.",
  expired: "This grant has expired. Start a new pairing request to review access again.",
  stale: "The reviewed scope is no longer current. A new grant requires a fresh review.",
  disconnected: "The local bridge session ended. A standard client starts a new pairing request when it reconnects.",
};
function ScopeTable({ grant }: {grant: McpGrant}) {
  const expires = new Date(grant.expiresAt);
  const facts = [
    ["Tool","describe_object"], ["Object",objectName(grant.schema,grant.table)], ["Columns",grant.columns.map(text).join(", ")],
    ["Data rows","0 · Metadata grant"], ["Expires",Number.isFinite(expires.getTime()) ? expires.toLocaleString() + " local time" : text(grant.expiresAt)],
    ["Reconnect",grant.reconnect ? "Same security key · Same unexpired grant" : "Current bridge session only"],
  ];
  return <table className="mcp-table"><thead><tr><th>Access</th><th>Authorized scope</th></tr></thead><tbody>
    {facts.map(([name,value]) => <tr key={name}><th scope="row">{name}</th><td>{value}</td></tr>)}</tbody></table>;
}
export function Session({ client }: {client: McpClient}) {
  const grant = client.grant;
  return <><header><h2>{statusName[client.status] ?? "Client status unavailable"}</h2><p>{grant ?
    [text(grant.connectionName),text(grant.database),"Revision " + grant.connectionRevision,text(grant.role)].join(" · ") : text(client.label)}</p></header>
    {client.status === "active" && grant ? <>{!client.connected && <p className="mcp-section">Bridge disconnected. A new session can resume this grant after fresh client-key proof.</p>}
      <ScopeTable grant={grant}/></> : <p className="mcp-section">{statusMessage[client.status] ?? "Refresh AI integrations to check this session."}</p>}</>;
}
export function RevokeDialog({ close, label, scope = "client" }: {close: (yes: boolean) => void; label: string; scope?:"session"|"assistant"|"remembered"|"access"|"catalog"|"query"|"row"|"comparison"|"sql"|"client"}) {
  const dialog = useRef<HTMLDialogElement>(null), cancel = useRef<HTMLButtonElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const d = dialog.current!, opener = document.activeElement;
    d.showModal(); cancel.current?.focus();
    return () => {d.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus();};
  }, []);
  return <dialog ref={dialog} className="mcp-modal" aria-labelledby={id} onCancel={e => {e.preventDefault(); close(false);}}>
    <h2 id={id}>{scope==="session" ? "End session?" : scope==="assistant" ? "Forget assistant?" : scope==="remembered" ? "Revoke remembered access?" : scope==="access" ? "Revoke database access?" : scope==="catalog" ? "Revoke catalog grant?" : scope==="query" ? "Revoke query grant?" : scope==="row" ? "Revoke row grant?" : scope==="comparison" ? "Revoke comparison grant?" : scope==="sql" ? "Revoke SQL grant?" : "Revoke client access?"}</h2>{scope==="session" ? <p>End this session of <bdi>{text(label)}</bdi> with its database access and running work. Its trust and its other sessions continue, so it can open a new session without a code. Trust for one session only ends with it. The assistant may keep data it already received.</p> : scope==="assistant" ? <p>End every session of <bdi>{text(label)}</bdi>, its grants and its remembered access. To connect again it must ask, and you confirm a new code. The assistant may keep data it already received. It can ask for access again until you remove DataStratum from its settings.</p> : scope==="remembered" ? <p>Remove approval for <bdi>{text(label)}</bdi>. The verified assistant will need a new grant to resume this access.</p> : scope==="access" ? <p>End this grant for <bdi>{text(label)}</bdi>. Other grants remain unchanged. Previously shared information may remain with the assistant.</p> : scope==="catalog" ? <p>End future catalog disclosures to <bdi>{text(label)}</bdi>. The client may retain names and relationships it has already received.</p> : scope==="query" ? <p>End access to the estimate and any pending editor opening for <bdi>{text(label)}</bdi>. The client may retain plan fields already delivered.</p> : scope==="row" ? <p>End future access to this row window for <bdi>{text(label)}</bdi>. The client may retain values it already received.</p> : scope==="comparison" ? <p>End access to this comparison and future proposal requests for <bdi>{text(label)}</bdi>. The client may retain results already delivered.</p> : scope==="sql" ? <p>Stop SQL access for <bdi>{text(label)}</bdi> on this connection. A running statement is cancelled and pending results are withdrawn. The client may retain results it already received.</p> : <p>End access for <bdi>{text(label)}</bdi> and its active sessions. It must pair again to reconnect. This stops future deliveries. The assistant may retain data it already received. Remove the server from its settings to stop new pairing requests.</p>}
    <div className="mcp-actions"><button ref={cancel} onClick={() => close(false)}>Cancel</button><button className="mcp-primary" onClick={() => close(true)}>{scope==="session" ? "End session" : scope==="assistant" ? "Forget assistant" : scope==="remembered" ? "Revoke remembered access" : scope==="access" ? "Revoke database access" : scope==="catalog" ? "Revoke catalog access" : scope==="query" ? "Revoke query access" : scope==="row" ? "Revoke row access" : scope==="comparison" ? "Revoke comparison access" : scope==="sql" ? "Revoke SQL access" : "Revoke access"}</button></div>
  </dialog>;
}
