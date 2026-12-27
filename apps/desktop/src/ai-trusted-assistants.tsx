import { useId, useLayoutEffect, useRef, useState } from "react";
import type { McpClient } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { CopyBlock } from "./ai-integration-setup";
import { clock } from "./ai-pairing-requests";
import { endReason, openSignInReview, trustName, trustNative, useAssistantTrust, type McpAssistantTrustView } from "./ai-trust";

const text = (value: string) => catalogText(value).text;
function moment(unix: number) {
  const date = new Date(unix * 1000), now = new Date();
  return date.toDateString() === now.toDateString() ? date.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })
    : date.toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}
export function trustEnds(t: Pick<McpAssistantTrustView, "trust" | "expiresAt">) {
  return t.trust === "day" && t.expiresAt !== null ? `Until ${moment(t.expiresAt)}` : trustName[t.trust];
}

type Question =
  | { kind: "revoke"; trust: McpAssistantTrustView }
  | { kind: "off" };

function Confirm({ title, action, close, children }: { title: string; action: string; close: (yes: boolean) => void; children: React.ReactNode }) {
  const dialog = useRef<HTMLDialogElement>(null), cancel = useRef<HTMLButtonElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const node = dialog.current!, opener = document.activeElement;
    node.showModal(); cancel.current?.focus();
    return () => { node.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  return <dialog ref={dialog} data-guide="clients" className="mcp-modal" aria-labelledby={id} onCancel={event => { event.preventDefault(); close(false); }}>
    <h2 id={id}>{title}</h2>{children}
    <div className="mcp-actions"><button ref={cancel} onClick={() => close(false)}>Cancel</button>
      <button className="mcp-primary" onClick={() => close(true)}>{action}</button></div>
  </dialog>;
}

export function RevokeTrustDialog({ name, close }: { name: string; close: (yes: boolean) => void }) {
  return <Confirm title="Revoke trust?" action="Revoke trust" close={close}>
    <p>End every session of <bdi>{text(name)}</bdi> now, including running work and its database access. It must sign in again with a new code.
      Other assistants keep their trust. The assistant may keep data it already received.</p></Confirm>;
}

// Sign-in requests wait here too, so one whose notice was hidden is not lost.
export function SignInList({ busy }: { busy: boolean }) {
  const { state, failed } = useAssistantTrust(true);
  if (failed) return <p className="mcp-section" role="status">DataStratum could not check for sign-in requests.</p>;
  return <>{(state?.logins ?? []).map(l => <div className="ai-request" key={l.id}>
    <div><strong><bdi>{text(l.clientName)}</bdi></strong><p>Wants to sign in to DataStratum · Trust</p>
      <small>Name chosen by the app · Port {l.redirectPort} · Ends in {clock(l.remainingSeconds)}</small></div>
    <button disabled={busy || l.remainingSeconds <= 0} onClick={() => openSignInReview(l.id)}>Review sign-in</button>
  </div>)}</>;
}

export function TrustedAssistants({ clients, manage, connect }: { clients: McpClient[]; manage: (id: string) => void; connect: () => void }) {
  const { state: last, failed, refresh } = useAssistantTrust(true);
  const state = failed ? undefined : last;
  const heading = useRef<HTMLHeadingElement>(null);
  const [question, ask] = useState<Question | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState("");
  const running = useRef(false);
  async function run(action: () => Promise<string>, failure: string) {
    if (running.current) return;
    running.current = true; setBusy(true); setNotice("");
    try { setNotice(await action()); }
    // The desktop's own sentence says whether a revocation was saved.
    catch (reason) { setNotice(typeof reason === "string" && reason.startsWith("Revoked for now") ? reason : failure); }
    finally { running.current = false; setBusy(false); refresh(); }
  }
  const revoke = (t: McpAssistantTrustView) => void run(async () => {
    await trustNative.revoke(t.id);
    requestAnimationFrame(() => heading.current?.focus());
    return `Trust in ${text(t.clientName)} revoked. Its sessions ended and it must sign in again.`;
  }, "The revocation was not confirmed. Check the list and try again.");
  const end = (t: McpAssistantTrustView, id: string) => void run(async () => {
    const ended = await trustNative.endSession(id);
    requestAnimationFrame(() => heading.current?.focus());
    return !ended ? "That session had already ended."
      : t.trust === "sessionOnly" ? `The session ended, and with it the trust in ${text(t.clientName)}.`
      : `One session of ${text(t.clientName)} ended. Its other sessions continue, and it can open a new one without a code.`;
  }, "The session was not confirmed as ended. Check the list and try again.");
  const toggle = (enabled: boolean) => void run(async () => {
    const endpoint = await trustNative.endpoint(enabled);
    return !enabled ? "Assistant sign-in is off. Saved trust stays listed until you revoke it."
      : endpoint.status === "on" ? "Assistant sign-in is on. Add its address to your assistant, then sign in from there." : "";
  }, "The change was not confirmed. Check the status and try again.");

  const endpoint = state?.endpoint;
  const on = endpoint?.status === "on";
  const tag = !endpoint ? "" : on ? "Sign-in on" : endpoint.status === "unavailable" ? "Not available" : endpoint.status === "off" ? "Sign-in off" : "Sign-in stopped";
  const recent = (state?.ended ?? []).slice(0, 5);
  return <section className="mcp-card ai-trusted" aria-labelledby="ai-trusted-heading">
    <header><h2 id="ai-trusted-heading" ref={heading} tabIndex={-1}>Trusted assistants · {state?.trusts.length ?? 0}</h2>
      {tag && <span className="ai-access-tag" data-live={on}>{tag}</span>}</header>
    {failed && <div className="mcp-section" role="status"><p>DataStratum could not read the trusted assistants.</p>
      <button type="button" onClick={refresh}>Try again</button></div>}
    {!state && !failed && <p className="mcp-section" role="status">Checking trusted assistants…</p>}
    {state && endpoint && <>
      <div className="mcp-section">
        <p>A trusted assistant signs in once and then connects without a code. Trust shares no database: you choose access for each session.</p>
        {endpoint.message && <p className="mcp-notice" role="status">{text(endpoint.message)}{endpoint.warning && <><br/>{text(endpoint.warning)}</>}</p>}
        {!endpoint.message && endpoint.warning && <p className="mcp-notice" role="status">{text(endpoint.warning)}</p>}
        {state.storeError && <p className="mcp-notice" role="status">{text(state.storeError)}</p>}
        {!on && endpoint.status !== "unavailable" && <p>Sign-in opens a local address on this computer that only your user account can use.
          Keep it off on a computer that other people use at the same time.</p>}
        {endpoint.status !== "unavailable" && <div className="ai-buttons">
          {on ? <><button type="button" disabled={busy} onClick={connect}>Set up an assistant</button>
            <button type="button" disabled={busy} onClick={() => ask({ kind: "off" })}>Turn off assistant sign-in…</button></>
            : <>
              <button type="button" className="mcp-primary" disabled={busy} onClick={() => toggle(true)}>{endpoint.status === "off" ? "Turn on assistant sign-in" : "Try again"}</button>
              {(endpoint.status !== "off" || endpoint.warning) && <button type="button" disabled={busy} onClick={() => toggle(false)}>Turn off assistant sign-in</button>}</>}
        </div>}
        {notice && <p role="status" className="ai-trust-result">{notice}</p>}
      </div>
      {state.trusts.length > 0 && <ul className="ai-trust-list" aria-label="Trusted assistants">{state.trusts.map(t => {
        const name = text(t.clientName);
        return <li key={t.id} data-ended={t.disabled || undefined}>
          <div className="ai-trust-head"><div><strong><bdi>{name}</bdi></strong>
            <small>{trustEnds(t)} · Signed in {moment(t.createdAt)} · Trust …{text(t.id.slice(-6))}</small>
            {t.disabled && <small>{t.restartRestores ? "Revoked for now, but not saved yet. Keep DataStratum open: after a restart this trust could return."
              : "Revoked. DataStratum is still removing the saved sign-in."}</small>}</div>
            <button type="button" disabled={busy || t.disabled && !t.restartRestores} aria-label={`Revoke trust in ${t.clientName}, trust …${t.id.slice(-6)}`}
              onClick={() => ask({ kind: "revoke", trust: t })}>Revoke trust…</button></div>
          {!t.disabled && (t.sessions.length ? <ul className="ai-assistant-sessions" aria-label={`Sessions of ${name}`}>{t.sessions.map(s => {
            // Without a client it asked for no data yet, or its link to the databases closed.
            const client = clients.find(c => c.signedIn?.sessionId === s.id && c.connected);
            const label = client ? `Session …${text(client.keyFingerprint.slice(-6))}` : "Session without database access";
            return <li key={s.id}><span>{label} · Opened {moment(s.openedAt)}{s.busy && " · Working"}</span>
              <span className="ai-buttons">{client && <button type="button" aria-label={`Manage ${label}`} disabled={busy} onClick={() => manage(client.id)}>Manage</button>}
                <button type="button" aria-label={`End ${label}, opened ${moment(s.openedAt)}`} disabled={busy} onClick={() => end(t, s.id)}>End session</button></span></li>;
          })}</ul> : <p className="ai-trust-idle">{on ? "No open session." : "Cannot connect while assistant sign-in is off."}</p>)}
        </li>;
      })}</ul>}
      {!state.trusts.length && !state.storeError && <p className="mcp-section">No assistant is trusted. Each conversation pairs with a code.</p>}
      <div className="mcp-section">
        {recent.length > 0 && <details><summary>Recently ended</summary><ul className="ai-events">{recent.map((e, i) => <li key={i}>
          <span className="ai-event-head"><strong><bdi>{text(e.clientName)}</bdi> · {e.sessionId === null ? "Trust ended" : "Session ended"}</strong>
            <time dateTime={new Date(e.at * 1000).toISOString()}>{moment(e.at)}</time></span>
          <small>{Object.hasOwn(endReason, e.reason) ? endReason[e.reason] : "Ended"}.</small></li>)}</ul></details>}
        <p className="ai-events-note">Restoring DataStratum’s data from a backup can restore trust that you revoked after the backup was taken. Review this list after a restore.</p>
      </div>
    </>}
    {question?.kind === "revoke" && <RevokeTrustDialog name={question.trust.clientName} close={yes => { ask(null); if (yes) revoke(question.trust); }}/>}
    {question?.kind === "off" && <Confirm title="Turn off assistant sign-in?" action="Turn off sign-in" close={yes => { ask(null); if (yes) toggle(false); }}>
      <p>End every session of every trusted assistant now, including running work, and close the local address. Trust for one session only ends.
        Other trust stays saved and works again when you turn sign-in on. Assistants that pair with a code are not affected.</p></Confirm>}
  </section>;
}

// Shows what to add and run; it writes no file, runs no command and opens no
// browser. The address is not a secret, but it names this installation's port.
export function SignInSetup({ home }: { home: () => void }) {
  const { state } = useAssistantTrust(true);
  const endpoint = state?.endpoint;
  if (!endpoint || endpoint.status === "unavailable") return null;
  return <section className="mcp-card"><header><h2>Or sign in once</h2></header>
    <div className="mcp-section"><p>An app that supports MCP sign-in over HTTP can be trusted, so later conversations connect without a code. You choose how long, and database access stays a separate choice.
      Only the Codex CLI has been tested. Other apps pair with a code.</p>
      {endpoint.status !== "on" || !endpoint.url ? <><p>Turn on assistant sign-in under Trusted assistants first.</p>
        <button type="button" onClick={home}>Go to Trusted assistants</button></> : <>
        <h3>1. Use this address in Codex</h3>
        <p>In config.toml in your Codex home folder, put this in place of any existing datastratum section. Do not commit it to a project: the address belongs to this computer.</p>
        <CopyBlock value={`[mcp_servers.datastratum]\nurl = ${JSON.stringify(endpoint.url)}`} label="Copy TOML"/>
        <h3>2. Sign in from a terminal</h3>
        <CopyBlock value="codex mcp login datastratum" label="Copy command"/>
        <p>Your browser shows a six-digit code. Choose Review sign-in in DataStratum, type the code and choose how long to trust Codex.</p>
      </>}
    </div></section>;
}
