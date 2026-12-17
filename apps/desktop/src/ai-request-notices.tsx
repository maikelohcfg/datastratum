import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { useAiInbox } from "./ai-inbox";
import { clearPairingMessage, closePairingReview, dismissPairingNotice, groupKey, openPairingReview, usePairingRequests, usePairingStore } from "./ai-pairing-requests";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";
import "./ai-pairing.css";

const PairingReview = lazy(() => import("./ai-pairing-review").then(m => ({ default: m.PairingReview })));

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
// moves focus and is announced politely. Mount it once per window.
export default function AiRequestNotices() {
  const { reviewing, hidden, message } = usePairingStore();
  const { inbox, refresh } = useAiInbox(true, reviewing !== null);
  const { requests, connected, read } = usePairingRequests(inbox, reviewing !== null);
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
  const keys = JSON.stringify(visible.map(([key, group]) => [key, group.label]));
  useEffect(() => {
    if (!inUse) { setAnnouncement(""); return; }
    const current = new Map<string, string>(JSON.parse(keys));
    const before = readAnnounced();
    const fresh = [...current].filter(([key]) => !before.has(key));
    writeAnnounced([...current.keys()]);
    if (fresh.length) announce(fresh.map(([, label]) => `${text(label)} is requesting access to DataStratum.`).join(" "));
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

  const update = () => { refresh(); void read(); };
  const show = visible.length > 0 || !!message;
  return <>
    <span className="ai-inbox-announcement" role="status" aria-live="polite">{announcement}</span>
    {show && <section className="ai-request-notices" aria-label="Assistant requests">
      {visible.map(([key, { label, ids }]) => <div className="ai-request-notice" key={key}>
        <Icon name="message"/>
        <p><bdi>{text(label)}</bdi> is requesting access to DataStratum.{ids.length > 1 && <small> {ids.length} requests</small>}</p>
        <button type="button" className="mcp-primary" onClick={() => openPairingReview(ids[0])}>Review request</button>
        <button type="button" onClick={() => void dismissPairingNotice(ids)}>Dismiss</button>
      </div>)}
      {message && <div className="ai-request-notice" data-outcome="true">
        <Icon name="message"/><p>{message.text}</p>
        <button type="button" aria-label="Dismiss message" onClick={() => clearPairingMessage(message.serial)}>Dismiss</button>
      </div>}
    </section>}
    {reviewing && ready === reviewing && <Suspense fallback={null}><PairingReview key={reviewing} initial={reviewing} requests={requests}
      connected={connected} refresh={update} close={closePairingReview}/></Suspense>}
  </>;
}
