import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { McpClient, McpClientsState } from "../../../packages/contracts/src/index";
import { invoke } from "./native";
import { mcpNative } from "./mcp-clients-native";
import { catalogText } from "./catalog-identifier";
import { outcomeMessage, type PairingOutcome, type PairingOutcomeKind, type PairingRequest } from "./ai-pairing-requests";

const text = (value: string) => catalogText(value).text;
const mismatch = /^The code did not match\. [0-9]+ attempts? remains?\.$/;

function clock(seconds: number) {
  const s = Math.max(0, Math.floor(seconds));
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;
}

// Track the last remaining time the host reported, then count down locally.
function useRemaining(request: PairingRequest | undefined) {
  const base = useRef({ id: "", seconds: 0, at: 0 });
  const [, tick] = useState(0);
  if (request && (base.current.id !== request.id || base.current.seconds !== request.remainingSeconds))
    base.current = { id: request.id, seconds: request.remainingSeconds, at: Date.now() };
  useEffect(() => {
    const timer = setInterval(() => tick(n => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return request ? Math.max(0, base.current.seconds - (Date.now() - base.current.at) / 1000) : 0;
}

type Ended = { id: string; kind: PairingOutcomeKind | "attempts" };

function inferOutcome(last: PairingRequest, remaining: number, outcomes: PairingOutcome[], clients: McpClient[], own?: PairingOutcomeKind): Ended["kind"] {
  const reported = outcomes.find(o => o.id === last.id);
  if (reported) return reported.outcome;
  if (own) return own;
  if (clients.some(c => c.id === last.id && c.connected)) return "confirmed";
  if (last.attemptsLeft <= 0) return "attempts";
  if (remaining <= 2) return "expired";
  return "disconnected";
}

// Review one or several requests from the same assistant label. Each request
// keeps its own code, attempts, time and decision. Closing leaves it pending.
export function PairingReview({ initial, requests, outcomes, clients, close, refresh }: {
  initial: string;
  requests: PairingRequest[];
  outcomes: PairingOutcome[];
  clients: McpClient[];
  close: (message?: string) => void;
  refresh: () => void;
}) {
  const title = useId(), describe = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const opened = requests.find(r => r.id === initial);
  const label = useRef(opened?.label ?? "");
  const known = useRef(new Map<string, PairingRequest>());
  const own = useRef(new Map<string, PairingOutcomeKind>());
  const asked = useRef(new Set<string>());
  const [selected, select] = useState(initial);
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [note, setNote] = useState("");
  const [shown, setShown] = useState<Record<string, "asking" | "shown" | "failed">>({});
  const group = requests.filter(r => r.label === label.current);
  const request = group.find(r => r.id === selected);
  const remaining = useRemaining(request);
  const name = text(label.current || "The assistant");
  const current = useRef({ close });
  current.current = { close };
  // The last time left seen for each request; it decides whether a request
  // that disappeared most likely expired.
  const seen = useRef(new Map<string, number>());
  if (request) seen.current.set(request.id, remaining);

  useLayoutEffect(() => {
    const node = dialog.current!;
    const opener = document.activeElement;
    node.showModal();
    input.current?.focus();
    return () => {
      node.close();
      if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden], [inert]")) opener.focus();
      else [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => !button.closest("[hidden], [inert]")
        && (button.getAttribute("aria-label") ?? button.textContent?.trim()) === "AI integrations")?.focus();
    };
  }, []);

  // A request that leaves the pending list ended. Close with its outcome, or
  // stay open for the remaining requests from the same assistant.
  useEffect(() => {
    for (const r of group) known.current.set(r.id, r);
    const ended = [...known.current.values()].filter(r => !group.some(g => g.id === r.id));
    if (!ended.length) return;
    const messages = ended.map(r => {
      known.current.delete(r.id);
      const kind = inferOutcome(r, seen.current.get(r.id) ?? r.remainingSeconds, outcomes, clients, own.current.get(r.id));
      return { id: r.id, message: outcomeMessage(kind, text(r.label)) };
    });
    const last = messages.find(m => m.id === selected) ?? messages[messages.length - 1];
    if (!group.length) { current.current.close(last.message); return; }
    setNote(last.message);
    if (!group.some(r => r.id === selected)) { select(group[0].id); setCode(""); setProblem(""); }
  }, [requests, outcomes, clients]);

  useEffect(() => {
    if (!opened && !known.current.size) current.current.close(outcomeMessage("disconnected", name));
  }, []);

  // Ask the host to have the assistant's companion show the code once per
  // request. The answer carries no code.
  function showCode(id: string) {
    asked.current.add(id);
    setShown(s => ({ ...s, [id]: "asking" }));
    void invoke<McpClientsState>("mcp_pairing_show_code", { requestId: id }).then(
      () => setShown(s => ({ ...s, [id]: "shown" })),
      () => setShown(s => ({ ...s, [id]: "failed" })),
    ).finally(refresh);
  }
  useEffect(() => {
    if (request && !asked.current.has(request.id)) showCode(request.id);
  }, [request?.id]);

  async function decide(kind: "confirm" | "reject") {
    if (!request || busy) return;
    const digits = code;
    setCode("");
    if (kind === "confirm" && !/^\d{6}$/.test(digits)) return;
    setBusy(true); setProblem(""); setNote("");
    try {
      const next = kind === "confirm" ? await mcpNative.confirm(request.id, digits) : await mcpNative.decline(request.id);
      if (!next.pending.some(p => p.id === request.id)) own.current.set(request.id, kind === "confirm" ? "confirmed" : "rejected");
      else if (kind === "confirm") setProblem("The code did not match. Check the assistant’s DataStratum window.");
    } catch (reason) {
      setProblem(typeof reason === "string" && mismatch.test(reason) ? reason
        : kind === "confirm" ? "The code was not confirmed. Check this request and try again." : "The rejection was not confirmed. Check this request and try again.");
    } finally {
      setBusy(false);
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }

  const ended = !request;
  const done = ended || request.attemptsLeft <= 0 || remaining <= 0;
  const status = request ? shown[request.id] ?? (request.codeShown ? "shown" : "asking") : undefined;
  return <dialog ref={dialog} className="mcp-modal ai-pairing-review" aria-labelledby={title} aria-describedby={describe}
    onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <h2 id={title}>Review request from <bdi>{name}</bdi></h2>
    <p id={describe}>Pairing confirms that this request comes from the assistant you started. Trusting the assistant and sharing a database are separate decisions in AI integrations.</p>
    {group.length > 1 && <fieldset className="ai-pairing-choice"><legend>{group.length} requests from <bdi>{name}</bdi></legend>
      {group.map((r, i) => <label key={r.id}><input type="radio" name={title + "-request"} checked={r.id === selected} disabled={busy}
        onChange={() => { select(r.id); setCode(""); setProblem(""); }}/>
        Request {i + 1} · Session key …{text(r.keyFingerprint.slice(-6))}</label>)}
    </fieldset>}
    {note && <p className="ai-pairing-note" role="status">{note}</p>}
    {request && <form onSubmit={event => { event.preventDefault(); void decide("confirm"); }}>
      <p className="ai-pairing-code-status" role="status">{status === "failed"
        ? <>DataStratum could not ask the assistant to show its code. <button type="button" className="text-action" disabled={busy} onClick={() => showCode(request.id)}>Show the code again</button></>
        : status === "asking" ? "Asking the assistant to show its code…"
        : <>A DataStratum window opened by <bdi>{name}</bdi> shows a six-digit code. Type it here. Never send the code to the assistant.</>}</p>
      <label className="ai-pairing-code">Six-digit code
        <input ref={input} type="text" inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={6} pattern="[0-9]{6}"
          aria-describedby={title + "-limits"} disabled={busy || done} value={code}
          onChange={event => setCode(event.target.value.replace(/\D/g, "").slice(0, 6))}/></label>
      <p id={title + "-limits"} className="ai-pairing-limits">
        {request.attemptsLeft} {request.attemptsLeft === 1 ? "attempt" : "attempts"} left · <time>{clock(remaining)}</time> left
        {" "}· Session key …{text(request.keyFingerprint.slice(-6))}{request.clientKeyFingerprint ? " · Verified client key" : ""}</p>
      {problem && <p className="mcp-notice" role="alert">{problem}</p>}
      <div className="mcp-actions ai-pairing-actions">
        <button type="button" className="ai-reject" disabled={busy || ended} onClick={() => void decide("reject")}>Reject request</button>
        <span className="ai-pairing-spacer"/>
        <button type="button" disabled={busy} onClick={() => close()}>Close</button>
        <button className="mcp-primary" disabled={busy || done || !/^\d{6}$/.test(code)}>Confirm pairing</button>
      </div>
      <p className="ai-pairing-hint">Close keeps the request waiting under AI integrations. Reject ends it.</p>
    </form>}
    {!request && <div className="mcp-actions"><button type="button" onClick={() => close()}>Close</button></div>}
  </dialog>;
}
