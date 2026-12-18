import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { useAiInbox } from "./ai-inbox";
import { clearPairingMessage, closePairingReview, dismissPairingNotice, groupKey, openPairingReview, usePairingRequests, usePairingStore } from "./ai-pairing-requests";
import { clearSignInMessage, closeSignInReview, dismissSignInNotice, openSignInReview, trustNative, useAssistantTrust, useSignInStore } from "./ai-trust";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";
import "./ai-pairing.css";

const PairingReview = lazy(() => import("./ai-pairing-review").then(m => ({ default: m.PairingReview })));
const SignInReview = lazy(() => import("./ai-sign-in-review").then(m => ({ default: m.SignInReview })));

const text = (value: string) => catalogText(value).text;

// Windows of one app share the record of what was announced, so switching
// windows does not repeat it. Without storage, each window keeps its own.
const announcedKey = "datastratum.ai-requests.announced";
let announcedHere: string[] = [];
function readAnnounced() {
  try {
    const stored: unknown = JSON.parse(localStorage.getItem(announcedKey) ?? "[]");
    if (Array.isArray(stored)) return new Set(stored.filter((key): key is string => typeof key === "string"));
  } catch { /* fall back to this window's record */ }
  return new Set(announcedHere);
}
function writeAnnounced(keys: string[]) {
  announcedHere = keys;
  try { localStorage.setItem(announcedKey, JSON.stringify(keys)); } catch { /* this window's record is enough */ }
}

// The operator is using this window when it has focus and is visible.
function useWindowInUse() {
  const check = () => document.visibilityState === "visible" && document.hasFocus();
  const [inUse, setInUse] = useState(check);
  useEffect(() => {
    // Read after the event settles; during blur the document may still report focus.
    const update = () => setTimeout(() => setInUse(check()));
    window.addEventListener("focus", update);
    window.addEventListener("blur", update);
    document.addEventListener("visibilitychange", update);
    return () => {
      window.removeEventListener("focus", update);
      window.removeEventListener("blur", update);
      document.removeEventListener("visibilitychange", update);
    };
  }, []);
  return inUse;
}

// One discreet notice per assistant label while it waits for a pairing
// decision. The notice sits below the workspace instead of over it, never
// moves focus and is announced politely. An app that asks to sign in and be
// trusted gets its own notice and review. Mount it once per window.
export default function AiRequestNotices() {
  const { reviewing, hidden, message } = usePairingStore();
  const { inbox, refresh } = useAiInbox(true, reviewing !== null);
  const { requests, outcomes, read } = usePairingRequests(inbox, reviewing !== null);
  const signIn = useSignInStore();
  const trust = useAssistantTrust(signIn.reviewing !== null);
  const logins = trust.state?.logins ?? [];
  const [announcement, setAnnouncement] = useState("");
  const inUse = useWindowInUse();
  // Clear first so that the same words, for a later request, are read again.
  const announce = useRef((words: string) => {
    setAnnouncement("");
    requestAnimationFrame(() => setAnnouncement(words));
  }).current;

  // Requests from the same client label share one notice; each keeps its
  // own review and decision. A dismissed request stays pending.
  const groups = new Map<string, { label: string; ids: string[] }>();
  for (const r of requests) {
    if (r.dismissed || hidden.has(r.id)) continue;
    const group = groups.get(groupKey(r)) ?? { label: r.label, ids: [] };
    group.ids.push(r.id);
    groups.set(groupKey(r), group);
  }
  const reviewed = requests.find(r => r.id === reviewing);
  const visible = [...groups].filter(([key]) => !reviewed || groupKey(reviewed) !== key);

  // Every window shows the notice, but only the window the operator is using
  // announces it, once while it is visible in any window. A retry of the same
  // request or another request in a visible group stays quiet. A window that
  // comes into use announces only what no window has announced yet.
  // Sign-in requests with the same name share one notice too.
  const signIns = new Map<string, string[]>();
  for (const l of logins) if (!signIn.hidden.has(l.id) && l.id !== signIn.reviewing) signIns.set(l.clientName, [...signIns.get(l.clientName) ?? [], l.id]);
  const keys = JSON.stringify([...visible.map(([key, group]) => [key, `${text(group.label)} is requesting access to DataStratum.`]),
    ...[...signIns.keys()].map(name => ["sign-in:" + name, `${text(name)} wants to sign in to DataStratum.`])]);
  useEffect(() => {
    if (!inUse) { setAnnouncement(""); return; }
    const current = new Map<string, string>(JSON.parse(keys));
    const before = readAnnounced();
    const fresh = [...current].filter(([key]) => !before.has(key));
    writeAnnounced([...current.keys()]);
    if (fresh.length) announce(fresh.map(([, words]) => words).join(" "));
  }, [keys, inUse, announce]);

  // A review opened from AI integrations may name a request this window has
  // not read yet. Read once before showing it, and say so if it already ended.
  const [ready, setReady] = useState<string | null>(null);
  useEffect(() => {
    if (!reviewing) { setReady(null); return; }
    if (ready === reviewing) return;
    if (requests.some(r => r.id === reviewing)) { setReady(reviewing); return; }
    let live = true;
    void read().then(list => {
      if (!live) return;
      if (list?.some(r => r.id === reviewing)) setReady(reviewing);
      else closePairingReview(list ? "This request is no longer pending." : "DataStratum could not read this request. Try again from AI integrations.");
    });
    return () => { live = false; };
  }, [reviewing, requests, ready, read]);

  useEffect(() => {
    if (!message) return;
    announce(message.text);
    const timer = setTimeout(() => clearPairingMessage(message.serial), 12000);
    return () => clearTimeout(timer);
  }, [message]);

  useEffect(() => {
    if (!signIn.message) return;
    const { text: words, serial } = signIn.message;
    announce(words);
    const timer = setTimeout(() => clearSignInMessage(serial), 12000);
    return () => clearTimeout(timer);
  }, [signIn.message]);

  // A review opened from AI integrations may name a sign-in this window has
  // not read yet. Once open, the review itself says how the request ended.
  const signInReady = signIn.reviewing !== null && logins.some(l => l.id === signIn.reviewing);
  const [signInOpen, setSignInOpen] = useState<string | null>(null);
  useEffect(() => {
    if (!signIn.reviewing) { setSignInOpen(null); return; }
    if (signInReady) { setSignInOpen(signIn.reviewing); return; }
    if (signInOpen === signIn.reviewing) return;
    let live = true;
    void trustNative.state().then(state => state.logins.some(l => l.id === signIn.reviewing), () => null).then(found => {
      if (!live) return;
      if (found) trust.refresh();
      else closeSignInReview(found === null ? "DataStratum could not read this sign-in. Try again from AI integrations." : "This sign-in is no longer waiting. It expired or was already answered. If the app is not listed under Trusted assistants, start again from the assistant.");
    });
    return () => { live = false; };
  }, [signIn.reviewing, signInReady, signInOpen]);

  const update = () => { refresh(); void read(); };
  const show = visible.length > 0 || signIns.size > 0 || !!message || !!signIn.message;
  return <>
    <span className="ai-inbox-announcement" role="status" aria-live="polite">{announcement}</span>
    {show && <section className="ai-request-notices" aria-label="Assistant requests">
      {visible.map(([key, { label, ids }]) => <div className="ai-request-notice" key={key}>
        <Icon name="message"/>
        <p><bdi>{text(label)}</bdi> is requesting access to DataStratum.{ids.length > 1 && <small> {ids.length} requests</small>}</p>
        <button type="button" className="mcp-primary" onClick={() => openPairingReview(ids[0])}>Review request</button>
        <button type="button" onClick={() => void dismissPairingNotice(ids)}>Dismiss</button>
      </div>)}
      {[...signIns].map(([name, ids]) => <div className="ai-request-notice" key={"sign-in:" + name}>
        <Icon name="message"/>
        <p><bdi>{text(name)}</bdi> wants to sign in to DataStratum.{ids.length > 1 && <small> {ids.length} requests</small>}</p>
        <button type="button" className="mcp-primary" onClick={() => openSignInReview(ids[0])}>Review sign-in</button>
        <button type="button" onClick={() => dismissSignInNotice(ids)}>Dismiss</button>
      </div>)}
      {signIn.message && <div className="ai-request-notice" data-outcome="true">
        <Icon name="message"/><p>{signIn.message.text}</p>
        <button type="button" aria-label="Dismiss sign-in message" onClick={() => clearSignInMessage(signIn.message!.serial)}>Dismiss</button>
      </div>}
      {message && <div className="ai-request-notice" data-outcome="true">
        <Icon name="message"/><p>{message.text}</p>
        <button type="button" aria-label="Dismiss message" onClick={() => clearPairingMessage(message.serial)}>Dismiss</button>
      </div>}
    </section>}
    {reviewing && ready === reviewing && <Suspense fallback={null}><PairingReview key={reviewing} initial={reviewing} requests={requests}
      outcomes={outcomes} refresh={update} close={closePairingReview}/></Suspense>}
    {signIn.reviewing && signInOpen === signIn.reviewing && <Suspense fallback={null}><SignInReview key={signIn.reviewing} initial={signIn.reviewing}
      logins={logins} refresh={trust.refresh} close={closeSignInReview}/></Suspense>}
  </>;
}
