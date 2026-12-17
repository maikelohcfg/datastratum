import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { useAiInbox } from "./ai-inbox";
import { clearPairingMessage, closePairingReview, dismissPairingNotice, openPairingReview, usePairingRequests, usePairingStore } from "./ai-pairing-requests";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";
import "./ai-pairing.css";

const PairingReview = lazy(() => import("./ai-pairing-review").then(m => ({ default: m.PairingReview })));

const text = (value: string) => catalogText(value).text;

// One discreet notice per assistant label while it waits for a pairing
// decision. The notice sits below the workspace instead of over it, never
// moves focus and is announced politely. Mount it once per window.
export default function AiRequestNotices() {
  const { reviewing, dismissed, message } = usePairingStore();
  const { inbox, refresh } = useAiInbox(true, reviewing !== null);
  const { requests, outcomes, clients, read } = usePairingRequests(inbox, reviewing !== null);
  const [announcement, setAnnouncement] = useState("");
  const announced = useRef(new Set<string>());

  const groups = new Map<string, string[]>();
  for (const r of requests) if (!dismissed.has(r.id)) groups.set(r.label, [...groups.get(r.label) ?? [], r.id]);
  const visible = [...groups].filter(([, ids]) => !ids.includes(reviewing ?? ""));

  // Announce a label once while it has requests. A retry of the same request
  // or another request from a visible label stays quiet.
  const labels = JSON.stringify(visible.map(([label]) => label));
  useEffect(() => {
    const current = new Set<string>(JSON.parse(labels));
    const fresh = [...current].filter(label => !announced.current.has(label));
    announced.current = current;
    if (fresh.length) setAnnouncement(fresh.map(label => `${text(label)} is requesting access to DataStratum.`).join(" "));
  }, [labels]);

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
    setAnnouncement(message.text);
    const timer = setTimeout(() => clearPairingMessage(message.serial), 12000);
    return () => clearTimeout(timer);
  }, [message]);

  const update = () => { refresh(); void read(); };
  const show = visible.length > 0 || !!message;
  return <>
    <span className="ai-inbox-announcement" role="status" aria-live="polite">{announcement}</span>
    {show && <section className="ai-request-notices" aria-label="Assistant requests">
      {visible.map(([label, ids]) => <div className="ai-request-notice" key={label}>
        <Icon name="message"/>
        <p><bdi>{text(label)}</bdi> is requesting access to DataStratum.{ids.length > 1 && <small> {ids.length} requests</small>}</p>
        <button type="button" className="mcp-primary" onClick={() => openPairingReview(ids[0])}>Review request</button>
        <button type="button" onClick={() => dismissPairingNotice(ids)}>Dismiss</button>
      </div>)}
      {message && <div className="ai-request-notice" data-outcome="true">
        <Icon name="message"/><p>{message.text}</p>
        <button type="button" aria-label="Dismiss message" onClick={() => clearPairingMessage(message.serial)}>Dismiss</button>
      </div>}
    </section>}
    {reviewing && ready === reviewing && <Suspense fallback={null}><PairingReview key={reviewing} initial={reviewing} requests={requests}
      outcomes={outcomes} clients={clients} refresh={update} close={closePairingReview}/></Suspense>}
  </>;
}
