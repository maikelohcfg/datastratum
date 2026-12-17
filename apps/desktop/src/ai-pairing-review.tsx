import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { McpClient } from "../../../packages/contracts/src/index";
import { mcpNative } from "./mcp-clients-native";
import { catalogText } from "./catalog-identifier";
import { groupKey, outcomeMessage, type PairingOutcomeKind, type PairingRequest } from "./ai-pairing-requests";

const text = (value: string) => catalogText(value).text;
const mismatch = /^The code did not match\. ([0-9]+) attempts? remains?\.$/;

function clock(seconds: number) {
  const s = Math.max(0, Math.floor(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

// Count down locally from the last value the host reported for this key.
function useCountdown(key: string, seconds: number | null) {
  const base = useRef({ key: "", seconds: 0, at: 0 });
  const [, tick] = useState(0);
  if (seconds !== null && (base.current.key !== key || base.current.seconds !== seconds)) base.current = { key, seconds, at: Date.now() };
  useEffect(() => {
    const timer = setInterval(() => tick(n => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return seconds === null ? null : Math.max(0, base.current.seconds - (Date.now() - base.current.at) / 1000);
}

function inferOutcome(remaining: number, id: string, clients: McpClient[], own?: PairingOutcomeKind): PairingOutcomeKind {
  if (own) return own;
  if (clients.some(c => c.id === id && c.connected)) return "confirmed";
  if (remaining <= 2) return "expired";
  // Say only what is known: the request ended without a decision here.
  return "ended";
}

// Review one or several requests that share a client label. Each request
// keeps its own code, attempts, time and decision. Close leaves it pending.
export function PairingReview({ initial, requests, clients, close, refresh }: {
  initial: string;
  requests: PairingRequest[];
  clients: McpClient[];
  close: (message?: string) => void;
  refresh: () => void;
}) {
  const title = useId(), describe = useId(), limits = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const closer = useRef<HTMLButtonElement>(null);
  const opened = requests.find(r => r.id === initial);
  const key = useRef(opened ? groupKey(opened) : "");
  const label = useRef(opened?.label ?? "");
  const known = useRef(new Map<string, PairingRequest>());
  const own = useRef(new Map<string, PairingOutcomeKind>());
  const asked = useRef(new Set<string>());
  const seen = useRef(new Map<string, number>());
  const [selected, select] = useState(initial);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [note, setNote] = useState("");
  const [asking, setAsking] = useState<Record<string, "asking" | "failed">>({});
  const group = requests.filter(r => groupKey(r) === key.current);
  const request = group.find(r => r.id === selected);
  const remaining = useCountdown("request:" + selected, request ? request.remainingSeconds : null);
  const codeLeft = useCountdown("code:" + selected, request?.phase === "codeShown" ? request.codeRemainingSeconds : null);
  const name = text(label.current || "The assistant");
  const current = useRef({ close });
  current.current = { close };
  // The last time left seen for each request decides whether one that
  // disappeared most likely expired.
  if (request && remaining !== null) seen.current.set(request.id, remaining);

  useLayoutEffect(() => {
    const node = dialog.current!;
    const opener = document.activeElement;
    node.showModal();
    // Never start on Reject: the code field when usable, otherwise Close.
    (input.current && !input.current.disabled ? input.current : closer.current)?.focus();
    return () => {
      node.close();
      if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden], [inert]")) opener.focus();
      else [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => !button.closest("[hidden], [inert]")
        && (button.getAttribute("aria-label") ?? button.textContent?.trim()) === "AI integrations")?.focus();
    };
  }, []);

  // A request that leaves the pending list ended. Close with its outcome, or
  // stay open for the other requests from the same assistant.
  useEffect(() => {
    if (!opened && !known.current.size && !group.length) { current.current.close(outcomeMessage("ended", name)); return; }
    for (const r of group) known.current.set(r.id, r);
    const ended = [...known.current.values()].filter(r => !group.some(g => g.id === r.id));
    if (!ended.length) return;
    const messages = ended.map(r => {
      known.current.delete(r.id);
      const kind = inferOutcome(seen.current.get(r.id) ?? r.remainingSeconds, r.id, clients, own.current.get(r.id));
      return { id: r.id, message: outcomeMessage(kind, text(r.label)) };
    });
    const last = messages.find(m => m.id === selected) ?? messages[messages.length - 1];
    if (!group.length) { current.current.close(last.message); return; }
    setNote(last.message);
    if (!group.some(r => r.id === selected)) { select(group[0].id); setCode(""); setProblem(""); }
  }, [requests, clients]);

  // A waiting request has no code yet. Ask its own bridge to show a fresh one,
  // once per request; the answer carries no code.
  async function showCode(id: string) {
    asked.current.add(id);
    setAsking(s => ({ ...s, [id]: "asking" }));
    try {
      await mcpNative.review(id);
      setAsking(({ [id]: _, ...rest }) => rest);
    } catch {
      setAsking(s => ({ ...s, [id]: "failed" }));
    } finally {
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }
  useEffect(() => {
    if (request?.phase === "waiting" && !asked.current.has(request.id)) void showCode(request.id);
  }, [request?.id, request?.phase]);

  async function decide(kind: "confirm" | "reject") {
    if (!request || busy) return;
    const digits = code;
    setCode("");
    if (kind === "confirm" && !/^\d{6}$/.test(digits)) return;
    setBusy(true); setProblem(""); setNote("");
    try {
      const next = kind === "confirm" ? await mcpNative.confirm(request.id, digits) : await mcpNative.reject(request.id);
      if (!next.pending.some(p => p.id === request.id)) own.current.set(request.id, kind === "confirm" ? "confirmed" : "rejected");
      else if (kind === "confirm") setProblem("The code did not match. Check the assistant’s DataStratum window.");
    } catch (reason) {
      const wrong = typeof reason === "string" ? mismatch.exec(reason) : null;
      if (wrong?.[1] === "0") own.current.set(request.id, "attempts");
      setProblem(wrong ? reason as string
        : kind === "confirm" ? "The code was not confirmed. Check this request and try again." : "The rejection was not confirmed. Check this request and try again.");
    } finally {
      setBusy(false);
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }

  const shown = request?.phase === "codeShown";
  const status = request && asking[request.id];
  const codeUsable = shown && request.attemptsLeft > 0 && (codeLeft ?? 0) > 0 && (remaining ?? 0) > 0;
  // Move to the code field once a code is shown, unless the operator moved on.
  useEffect(() => {
    const at = document.activeElement;
    if (codeUsable && (at === closer.current || at === dialog.current || at === document.body)) input.current?.focus();
  }, [codeUsable, selected]);
  return <dialog ref={dialog} className="mcp-modal ai-pairing-review" aria-labelledby={title} aria-describedby={describe}
    onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <h2 id={title}>Review request from <bdi>{name}</bdi></h2>
    <p id={describe}>Pairing confirms that this request comes from the assistant you started. It shares no database. You choose database access separately in AI integrations.</p>
    {group.length > 1 && <fieldset className="ai-pairing-choice"><legend>{group.length} requests from <bdi>{name}</bdi></legend>
      {group.map((r, i) => <label key={r.id}><input type="radio" name={title + "-request"} checked={r.id === selected} disabled={busy}
        onChange={() => { select(r.id); setCode(""); setProblem(""); }}/>
        Request {i + 1} · Session key …{text(r.keyFingerprint.slice(-6))}</label>)}
    </fieldset>}
    {note && <p className="ai-pairing-note" role="status">{note}</p>}
    {request && <form onSubmit={event => { event.preventDefault(); void decide("confirm"); }}>
      <p className="ai-pairing-code-status" role="status">{status === "failed"
        ? <>DataStratum could not ask the assistant to show its code. <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show the code again</button></>
        : status === "asking" || !shown ? "Asking the assistant to show its code…"
        : !codeUsable ? <>This code can no longer be used. <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show a new code</button></>
        : <>A DataStratum window opened by <bdi>{name}</bdi> shows a six-digit code. Type it here. Never send the code to the assistant.</>}</p>
      <label className="ai-pairing-code">Six-digit code
        <input ref={input} type="text" inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={6} pattern="[0-9]{6}"
          aria-describedby={limits} disabled={busy || !codeUsable} value={code}
          onChange={event => setCode(event.target.value.replace(/\D/g, "").slice(0, 6))}/></label>
      <p id={limits} className="ai-pairing-limits">
        {shown && <>{request.attemptsLeft} {request.attemptsLeft === 1 ? "attempt" : "attempts"} left · Code expires in <time>{clock(codeLeft ?? 0)}</time> · </>}
        Request ends in <time>{clock(remaining ?? 0)}</time> · Session key …{text(request.keyFingerprint.slice(-6))}{request.clientKeyFingerprint ? " · Verified client key" : ""}</p>
      {problem && <p className="mcp-notice" role="alert">{problem}</p>}
      <div className="mcp-actions ai-pairing-actions">
        <button type="button" className="ai-reject" disabled={busy} onClick={() => void decide("reject")}>Reject request</button>
        <span className="ai-pairing-spacer"/>
        <button type="button" ref={closer} disabled={busy} onClick={() => close()}>Close</button>
        <button className="mcp-primary" disabled={busy || !codeUsable || !/^\d{6}$/.test(code)}>Confirm pairing</button>
      </div>
      <p className="ai-pairing-hint">{shown && codeUsable ? <>Code window closed? <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show a new code</button>. </> : null}
        Close keeps the request waiting under AI integrations. Reject ends it.</p>
    </form>}
    {!request && <div className="mcp-actions"><button type="button" onClick={() => close()}>Close</button></div>}
  </dialog>;
}
