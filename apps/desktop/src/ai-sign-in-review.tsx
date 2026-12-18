import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { catalogText } from "./catalog-identifier";
import { clock } from "./ai-pairing-requests";
import { trustNative, type McpAssistantLogin, type McpAssistantTrust } from "./ai-trust";

const text = (value: string) => catalogText(value).text;

const choices: { trust: McpAssistantTrust; name: string; ends: string }[] = [
  { trust: "sessionOnly", name: "This session only", ends: "Ends when this conversation ends, after 30 minutes without use, or when DataStratum closes. It is not saved." },
  { trust: "day", name: "For 24 hours", ends: "Conversations that use this sign-in connect without a code for 24 hours, also after DataStratum restarts." },
  { trust: "untilRevoked", name: "Until I revoke it", ends: "Conversations that use this sign-in connect without a code until you revoke the trust in AI integrations." },
];

// The host keeps no record of how a request ended, so say only what is known.
const answered = (name: string) => `The sign-in from ${name} is no longer waiting. It expired or was answered in another window. If ${name} is not listed under Trusted assistants, start again from the assistant.`;

// Count down between reads from the last value the host reported.
function useRemaining(id: string, seconds: number) {
  const base = useRef({ id: "", seconds: 0, at: 0 });
  const [, tick] = useState(0);
  if (base.current.id !== id || base.current.seconds !== seconds) base.current = { id, seconds, at: Date.now() };
  useEffect(() => {
    const timer = setInterval(() => tick(n => n + 1), 1000);
    return () => clearInterval(timer);
  }, []);
  return Math.max(0, base.current.seconds - (Date.now() - base.current.at) / 1000);
}

// One sign-in of one app. Approving needs both the code typed from the app's
// sign-in page and an explicit choice of how long to trust it. Nothing is
// chosen in advance, and closing or ignoring the request trusts nobody.
export function SignInReview({ initial, logins, close, refresh }: {
  initial: string; logins: McpAssistantLogin[]; close: (message?: string) => void; refresh: () => void;
}) {
  const title = useId(), describe = useId(), limits = useId(), choice = useId();
  const dialog = useRef<HTMLDialogElement>(null), input = useRef<HTMLInputElement>(null);
  // The request stays the one that was opened. Others have their own review.
  const login = logins.find(l => l.id === initial);
  const last = useRef(login);
  if (login) last.current = login;
  const name = text(last.current?.clientName ?? "The app");
  const remaining = useRemaining(initial, login?.remainingSeconds ?? 0);
  const [trust, setTrust] = useState<McpAssistantTrust | null>(null);
  const [complete, setComplete] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const deciding = useRef(false);
  const closer = useRef(close);
  closer.current = close;
  // The code stays out of the page's state: the field is read on submit.
  const clearCode = () => { if (input.current) input.current.value = ""; setComplete(false); };

  useLayoutEffect(() => {
    const node = dialog.current!, opener = document.activeElement;
    node.showModal();
    input.current?.focus();
    return () => {
      node.close();
      if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden], [inert]")) opener.focus();
      else [...document.querySelectorAll<HTMLButtonElement>("button")].find(button => !button.closest("[hidden], [inert]")
        && (button.getAttribute("aria-label") ?? button.textContent?.trim()) === "AI integrations")?.focus();
    };
  }, []);

  // The request expired, or another window decided it.
  useEffect(() => {
    if (!login && !deciding.current) closer.current(answered(name));
  }, [login, name, busy]);

  async function approve() {
    const digits = input.current?.value ?? "";
    clearCode();
    if (deciding.current || !trust || !/^\d{6}$/.test(digits)) return;
    deciding.current = true;
    setBusy(true); setProblem("");
    try {
      const result = await trustNative.approve(initial, digits, trust);
      if (result.kind === "approved") close(`Sign-in from ${name} approved. It has no database access until you grant it in AI integrations.`);
      else if (result.kind === "ended") close(answered(name));
      else if (!result.attemptsLeft) close(`Too many incorrect codes. The sign-in from ${name} was cancelled.`);
      else setProblem(`That code does not match the sign-in page. ${result.attemptsLeft} ${result.attemptsLeft === 1 ? "attempt" : "attempts"} left.`);
    } catch {
      setProblem("The sign-in was not confirmed. Check this request and try again.");
    } finally {
      deciding.current = false;
      setBusy(false);
      refresh();
      requestAnimationFrame(() => input.current?.focus());
    }
  }
  async function deny() {
    if (deciding.current) return;
    deciding.current = true;
    setBusy(true); setProblem("");
    try {
      await trustNative.deny(initial);
      close(`Sign-in from ${name} denied. It can ask again later.`);
    } catch {
      setProblem("The denial was not confirmed. Check this request and try again.");
    } finally {
      deciding.current = false;
      setBusy(false);
      refresh();
    }
  }

  const usable = !busy && remaining > 0;
  return <dialog ref={dialog} className="mcp-modal ai-pairing-review" aria-labelledby={title} aria-describedby={describe}
    onCancel={event => { event.preventDefault(); if (!busy) close(); }}>
    <h2 id={title}>Review sign-in from <bdi>{name}</bdi></h2>
    <p id={describe}>An app on this computer that calls itself <bdi>{name}</bdi> asks to connect without a code in later conversations.
      It chose that name itself. Approve only a sign-in you just started. Trust shares no database: you still choose each database in AI integrations.</p>
    <form onSubmit={event => { event.preventDefault(); void approve(); }}>
      <label className="ai-pairing-code">Six-digit code from the sign-in page
        <input ref={input} type="text" inputMode="numeric" autoComplete="off" spellCheck={false} maxLength={6} pattern="[0-9]{6}"
          aria-describedby={limits} disabled={!usable}
          onInput={event => { const field = event.currentTarget, digits = field.value.replace(/\D/g, "").slice(0, 6);
            if (field.value !== digits) field.value = digits;
            setComplete(digits.length === 6); }}/></label>
      <p id={limits} className="ai-pairing-limits">
        The browser page that the assistant opened shows the code. Never send it to the assistant.<br/>
        {login?.attemptsLeft ?? 0} {login?.attemptsLeft === 1 ? "attempt" : "attempts"} left · Ends in <time>{clock(remaining)}</time>
        {login && <> · Returns to port {login.redirectPort} on this computer</>}</p>
      <fieldset className="ai-pairing-choice ai-trust-choice" disabled={busy}><legend>Trust this app</legend>
        {choices.map(c => <label key={c.trust}>
          <input type="radio" name={choice} checked={trust === c.trust} aria-describedby={choice + c.trust} onChange={() => setTrust(c.trust)}/>
          <span><strong>{c.name}</strong><small id={choice + c.trust}>{c.ends}</small></span></label>)}
      </fieldset>
      {problem && <p className="mcp-notice" role="alert">{problem}</p>}
      <div className="mcp-actions ai-pairing-actions">
        <button type="button" className="ai-reject" disabled={busy} onClick={() => void deny()}>Deny sign-in</button>
        <span className="ai-pairing-spacer"/>
        <button type="button" disabled={busy} onClick={() => close()}>Close</button>
        <button className="mcp-primary" disabled={!usable || !complete || !trust}>Trust app</button>
      </div>
      <p className="ai-pairing-hint">No page with a code? DataStratum cannot show it here. Deny this sign-in, then start it again from the assistant.</p>
      <p className="ai-pairing-hint">Close keeps the request waiting under AI integrations until it ends. Deny ends it now.</p>
    </form>
  </dialog>;
}
