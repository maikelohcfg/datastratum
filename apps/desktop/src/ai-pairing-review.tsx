import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { mcpNative } from "./mcp-clients-native";
import { catalogText } from "./catalog-identifier";
import { clock, groupKey, outcomeMessage, type PairingOutcomeKind, type PairingRequest } from "./ai-pairing-requests";

const text = (value: string) => catalogText(value).text;
const mismatch = /^The code did not match\. ([0-9]+) attempts? remains?\.$/;
// The host pauses all pairing after too many incorrect codes; its message says when to retry.
const paused = /^Pairing is paused after [0-9]+ incorrect codes in [0-9]+ minutes\. /;
const hostText = (reason: unknown) => typeof reason === "string" && paused.test(reason) ? reason : null;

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

// How long to wait for the host to report an outcome after a request leaves
// the list: about three inbox reads while a review is open.
const reportWait = 4000;

// Review one or several requests that share a client label. Each request
// keeps its own code, attempts, time and decision. Close leaves it pending.
export function PairingReview({ initial, requests, outcomes, close, refresh }: {
  initial: string;
  requests: PairingRequest[];
  outcomes: ReadonlyMap<string, PairingOutcomeKind>;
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
  const missing = useRef(new Map<string, number>());
  const [wake, setWake] = useState(0);
  // "" while no request is chosen: after the chosen one ends, the operator
  // picks the next, so a click meant for it never lands on another.
  const [selected, select] = useState(initial);
  const [complete, setComplete] = useState(false);
  const deciding = useRef(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [note, setNote] = useState("");
  const [asking, setAsking] = useState<Record<string, "asking" | "failed">>({});
  const group = requests.filter(r => groupKey(r) === key.current);
  const request = group.find(r => r.id === selected);
  const remaining = useCountdown("request:" + selected, request ? request.remainingSeconds : null);
  const codeLeft = useCountdown("code:" + selected, request?.phase === "codeShown" ? request.codeRemainingSeconds : null);
  const name = text(label.current || "The assistant");
  // The code stays out of the DOM: the field is uncontrolled and read on submit.
  const clearCode = () => { if (input.current) input.current.value = ""; setComplete(false); };
  const choose = (id: string) => { select(id); clearCode(); setProblem(""); };
  const choices = useRef<HTMLFieldSetElement>(null);
  const current = useRef({ close });
  current.current = { close };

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

  // A request that leaves the pending list ended. Close with the outcome the
  // host reports, or this window's own decision, or stay open for the other
  // requests from the same assistant. If the report has not arrived yet, wait
  // for it briefly, then say only that the request ended.
  useEffect(() => {
    if (!opened && !known.current.size && !group.length) { current.current.close(outcomeMessage(outcomes.get(initial) ?? "ended", name)); return; }
    for (const r of group) known.current.set(r.id, r);
    const ended = [...known.current.values()].filter(r => !group.some(g => g.id === r.id));
    if (!ended.length) return;
    const now = Date.now(), messages: { id: string; message: string }[] = [];
    let waiting = false;
    for (const r of ended) {
      const kind = own.current.get(r.id) ?? outcomes.get(r.id);
      const since = missing.current.get(r.id) ?? now;
      missing.current.set(r.id, since);
      if (!kind && now - since < reportWait) { waiting = true; continue; }
      known.current.delete(r.id);
      missing.current.delete(r.id);
      messages.push({ id: r.id, message: outcomeMessage(kind ?? "ended", text(r.label)) });
    }
    const timer = waiting ? setTimeout(() => setWake(n => n + 1), 500) : undefined;
    if (messages.length) {
      const last = messages.find(m => m.id === selected) ?? messages[messages.length - 1];
      if (!group.length && !waiting) current.current.close(last.message);
      else {
        setNote(last.message);
        if (selected && !group.some(r => r.id === selected)) choose("");
      }
    }
    return () => clearTimeout(timer);
  }, [requests, outcomes, wake]);

  // A waiting request has no code yet. Ask its own bridge to show a fresh one,
  // once per request; the answer carries no code.
  async function showCode(id: string) {
    asked.current.add(id);
    setAsking(s => ({ ...s, [id]: "asking" }));
    try {
      await mcpNative.review(id);
      setAsking(({ [id]: _, ...rest }) => rest);
    } catch (reason) {
      setAsking(s => ({ ...s, [id]: "failed" }));
      const pause = hostText(reason);
      if (pause) setProblem(pause);
    } finally {
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }
  useEffect(() => {
    if (request?.phase === "waiting" && !asked.current.has(request.id)) void showCode(request.id);
  }, [request?.id, request?.phase]);

  // Bound to the request drawn with the button, so a selection that changed
  // under the pointer is never decided.
  async function decide(kind: "confirm" | "reject", id: string) {
    if (!request || request.id !== id || deciding.current) return;
    const digits = input.current?.value ?? "";
    clearCode();
    if (kind === "confirm" && !/^\d{6}$/.test(digits)) return;
    deciding.current = true;
    setBusy(true); setProblem(""); setNote("");
    try {
      const next = kind === "confirm" ? await mcpNative.confirm(request.id, digits) : await mcpNative.reject(request.id);
      if (!next.pending.some(p => p.id === request.id)) own.current.set(request.id, kind === "confirm" ? "confirmed" : "rejected");
      else if (kind === "confirm") setProblem("The code did not match. Check the assistant’s DataStratum window.");
    } catch (reason) {
      const wrong = typeof reason === "string" && (mismatch.test(reason) || paused.test(reason));
      setProblem(wrong ? reason as string
        : kind === "confirm" ? "The code was not confirmed. Check this request and try again." : "The rejection was not confirmed. Check this request and try again.");
    } finally {
      deciding.current = false;
      setBusy(false);
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }

  // With no request chosen, put focus on the choice, not on the page behind.
  useEffect(() => {
    const at = document.activeElement;
    if (!request && group.length && (!at || at === document.body || at === dialog.current))
      choices.current?.querySelector<HTMLInputElement>("input")?.focus();
  }, [selected, group.length]);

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
    {(group.length > 1 || !request && group.length > 0) && <fieldset ref={choices} className="ai-pairing-choice">
      <legend>{group.length === 1 ? "1 request" : group.length + " requests"} from <bdi>{name}</bdi></legend>
      {group.map(r => <label key={r.id}><input type="radio" name={title + "-request"} checked={r.id === selected} disabled={busy}
        onChange={() => choose(r.id)}/>
        Request {r.sequence}</label>)}
    </fieldset>}
    {note && <p className="ai-pairing-note" role="status">{note}</p>}
    {!request && group.length > 0 && <p className="ai-pairing-note">Choose a request to continue.</p>}
    {(group.length > 1 || !request && group.length > 0) && <p className="ai-pairing-hint">Choosing a request asks the assistant that sent it to open a DataStratum window with its code.</p>}
    {request && <form onSubmit={event => { event.preventDefault(); void decide("confirm", request.id); }}>
      <p className="ai-pairing-code-status" role="status">{status === "failed"
        ? <>DataStratum could not ask the assistant to show its code. <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show the code again</button></>
        : status === "asking" || !shown ? "Asking the assistant to show its code…"
        : !codeUsable ? <>This code can no longer be used. <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show a new code</button></>
        : <>A DataStratum window opened by <bdi>{name}</bdi> shows a six-digit code. Type it here. Never send the code to the assistant.</>}</p>
      <label className="ai-pairing-code">Six-digit code
        <input ref={input} type="text" inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={6} pattern="[0-9]{6}"
          aria-describedby={limits} disabled={busy || !codeUsable}
          onInput={event => { const field = event.currentTarget, digits = field.value.replace(/\D/g, "").slice(0, 6);
            if (field.value !== digits) field.value = digits;
            setComplete(digits.length === 6); }}/></label>
      <p id={limits} className="ai-pairing-limits">
        {shown && <>{request.attemptsLeft} {request.attemptsLeft === 1 ? "attempt" : "attempts"} left for this request · Code expires in <time>{clock(codeLeft ?? 0)}</time> · </>}
        Request ends in <time>{clock(remaining ?? 0)}</time></p>
      {problem && <p className="mcp-notice" role="alert">{problem}</p>}
      <div className="mcp-actions ai-pairing-actions">
        <button type="button" className="ai-reject" disabled={busy} onClick={() => void decide("reject", request.id)}>Reject request</button>
        <span className="ai-pairing-spacer"/>
        <button type="button" ref={closer} disabled={busy} onClick={() => close()}>Close</button>
        <button className="mcp-primary" disabled={busy || !codeUsable || !complete}>Confirm pairing</button>
      </div>
      <p className="ai-pairing-hint">{shown && codeUsable ? <>Code window closed? <button type="button" className="text-action" disabled={busy} onClick={() => void showCode(request.id)}>Show the code again</button>. </> : null}
        Close keeps the request waiting under AI integrations. Reject ends it.</p>
    </form>}
    {!request && <div className="mcp-actions"><button type="button" onClick={() => close()}>Close</button></div>}
  </dialog>;
}
