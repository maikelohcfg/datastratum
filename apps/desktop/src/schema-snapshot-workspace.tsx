import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { SnapshotErrorInfo, SnapshotReceipt } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { sameTarget, snapshotApi } from "./schema-snapshot-native";
import { displayPgIdentifier as identifier } from "./catalog-identifier";
import { numberLabel, PageNav, ReadError, SnapshotInspector, useOffsets, useSnapshotPage } from "./schema-snapshot-inspector";
import { useSnapshotJob } from "./use-snapshot-job";
import { ComparisonChooser, type Compare } from "./schema-comparison-chooser";
import "./schema-snapshot.css";

const scope = "Ordinary tables, columns, primary and foreign keys, indexes";
function ScopeFacts({ target, dialog = false }: { target: Target; dialog?: boolean }) {
  return <dl><dt>Connection</dt><dd>{target.connectionName} · Revision {target.connectionRevision}</dd>
    <dt>Database</dt><dd><code>{identifier(target.database)}</code></dd><dt>{dialog ? "Schema" : "Selected schema"}</dt><dd><code>{identifier(target.schema)}</code></dd>
    <dt>{dialog ? "Scope" : "Capture scope"}</dt><dd>{scope}</dd></dl>;
}
function Confirmation({ target, dismiss, capture }: { target: Target; dismiss: () => void; capture: () => void }) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const dialog = ref.current!;
    const opener = document.activeElement;
    dialog.showModal();
    return () => { dialog.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus(); };
  }, []);
  return <dialog ref={ref} className="snap-dialog" aria-labelledby="snap-confirm-title" onCancel={e => { e.preventDefault(); dismiss(); }}>
    <h2 id="snap-confirm-title">Capture schema snapshot</h2><p>Read native definitions from the selected schema in one read-only transaction.</p>
    <ScopeFacts target={target} dialog />
    <footer><button className="snap-button" autoFocus onClick={dismiss}>Cancel</button><button className="snap-button snap-primary" onClick={capture}>Capture snapshot</button></footer>
  </dialog>;
}
const errorTitles: Record<SnapshotErrorInfo["kind"], string> = {
  denied: "Schema access denied", limit: "Capture exceeded its limit", interrupted: "Capture interrupted",
  stale: "Connection changed", storage: "Couldn’t save the snapshot", invalid: "Capture unavailable",
};

export default function SchemaSnapshotWorkspace({ target, scopeTarget, entry, global, visible, showSaved, showSchema, openProfile, hasProfile, compare, openDiagram }: {
  target: Target | null; scopeTarget: Target | null; entry: boolean; global: boolean; visible: boolean; showSaved: () => void; showSchema: (schema?: string) => void;
  openDiagram: (receipt: SnapshotReceipt, focus: string | null) => void; compare: Compare; openProfile: (id: string) => void; hasProfile: (id: string) => boolean;
}) {
  const [dialogOwner, setDialogOwner] = useState<Target | null>(null);
  const [comparing, setComparing] = useState<SnapshotReceipt | null>(null);
  const [selected, setSelected] = useState<string | null>(null);
  const [version, setVersion] = useState(0);
  const cursor = useOffsets();
  const connectionId = global ? null : scopeTarget?.connectionId ?? null;
  const schema = global ? null : scopeTarget?.schema ?? null;
  const list = useSnapshotPage(JSON.stringify([connectionId, schema, cursor.offset, version]), () => snapshotApi.list(connectionId, schema, cursor.offset));
  const items = list.value?.items;
  const capture = items?.find(r => r.id === selected) ?? items?.[0];
  const metadata = entry ? null : capture;
  const origin = metadata ?? scopeTarget;
  const historical = !!metadata && !sameTarget(metadata, target);
  const wasRevised = !!metadata && target?.connectionId === metadata.connectionId && metadata.connectionRevision !== target.connectionRevision;
  const title = useRef<HTMLHeadingElement>(null);
  const saved = (r: SnapshotReceipt) => { cursor.reset(); setSelected(r.id); setVersion(n => n + 1); };
  const job = useSnapshotJob(target, saved);
  useEffect(() => { if (visible) title.current?.focus({ preventScroll: true }); }, [entry, visible]);
  const canCapture = !!target && (entry || (!historical && (!global || !!metadata)));
  const open = !!target && visible && !!dialogOwner && dialogOwner.sessionId === target.sessionId && dialogOwner.schema === target.schema;
  const pickLabel = (r: SnapshotReceipt) => {
    const label = "Snapshot " + numberLabel(r.sequence);
    if (global) return label + " · " + r.connectionName + " / " + r.database + " / " + r.schema + " · " + r.role + " · r" + r.connectionRevision + " · " + r.capturedAt + " · " + r.id;
    if (items?.some(i => i.id !== r.id && i.sequence === r.sequence)) return label + " · r" + r.connectionRevision + " · " + r.role + " · " + r.capturedAt + " · " + r.id;
    return label;
  };
  return <div className="snap-workspace">
    <div className="snap-scroll"><section className="snap-surface" aria-label="PostgreSQL schema snapshots">
      {origin && <div className="snap-crumb">{origin.connectionName}<span>/</span>{origin.database}<span>/</span>{identifier(origin.schema)}</div>}
      <div className="snap-title"><h1 ref={title} tabIndex={-1}>{entry && scopeTarget ? identifier(scopeTarget.schema) : "Schema snapshots"}</h1>
        <div className="snap-actions">{metadata && <button className="snap-button" onClick={() => setComparing(metadata)}>Compare captures…</button>}
          {job.attempt ? job.attempt.phase === "unconfirmed" ? <button className="snap-button" disabled={!target} onClick={job.check}>Check capture status</button> :
          <button className="snap-button" disabled={!target || job.attempt.phase === "starting" || job.attempt.phase === "cancelling"} onClick={job.cancel}>Cancel capture</button> :
          historical ? ((target?.connectionId === metadata?.connectionId || (metadata && hasProfile(metadata.connectionId))) &&
            <button className="snap-button" onClick={() => { if (metadata && target?.connectionId === metadata.connectionId) showSchema(metadata.schema); else if (metadata) openProfile(metadata.connectionId); }}>Open current profile</button>) :
          canCapture && <button className="snap-button snap-primary" onClick={() => setDialogOwner(target)}>{entry || !capture ? "Capture snapshot…" : "Capture again…"}</button>}
        </div>
      </div>
      {!target && !global && <div className="snap-notice snap-warn" role="status"><strong>Capture connection unavailable</strong><p>Reconnect in Explorer to capture again.</p></div>}
      {job.attempt && <div className="snap-notice" role="status"><strong>{job.attempt.phase === "unconfirmed" ? "Capture status unconfirmed" : job.attempt.phase === "cancelling" ? "Cancelling capture…" : "Capturing schema…"}</strong>
        <p>{job.attempt.phase === "unconfirmed" ? "Check the original request to recover its outcome." : "Reading PostgreSQL catalog definitions in one read-only transaction."}</p></div>}
      {job.issue && <div className="snap-notice snap-warn" role="status"><strong>{job.issue === "cancelled" ? "Capture cancelled" : errorTitles[job.issue.kind]}</strong>
        <p>{job.issue === "cancelled" ? "The incomplete capture was discarded." : job.issue.message}{job.issue !== "cancelled" && job.issue.sqlstate && " · SQLSTATE " + job.issue.sqlstate}</p></div>}
      {historical && <div className="snap-notice" role="status"><strong>{wasRevised ? "Earlier connection revision" : "Saved observation"}</strong>
        <p>{wasRevised ? "This snapshot belongs to revision " + metadata.connectionRevision + ". The current profile is revision " + target!.connectionRevision + "." : "This snapshot was captured on " + metadata.connectionName + ", revision " + metadata.connectionRevision + "."} Capture from the current connection in Explorer.</p></div>}
      {(entry || (!metadata && !global && !job.attempt && !!items)) && scopeTarget &&
        <div className="snap-panel"><h2>Schema capture</h2><ScopeFacts target={scopeTarget} />
          {entry && !!items?.length && <button className="text-action snap-saved-link" onClick={showSaved}>Saved captures</button>}</div>}
      {list.error && <ReadError text={list.error} retry={list.retry} />}
      {!entry && !items && !list.error && <p role="status">Reading saved captures…</p>}
      {!entry && items && !!metadata && <>
        <div className="snap-select"><label>Capture <select aria-label="Saved captures" value={metadata.id} onChange={e => setSelected(e.target.value)}>{items.map(r => <option key={r.id} value={r.id}>{pickLabel(r)}</option>)}</select></label>
          <span className={metadata.coverage === "limited" ? "snap-restricted" : ""}>{metadata.coverage === "limited" ? "Limited visibility" : "Captured scope"}</span></div>
        <PageNav label="Saved capture pages" cursor={cursor} next={list.value?.nextOffset}/>
        {metadata.formatVersion === 1 ? <SnapshotInspector key={metadata.id} capture={metadata} openDiagram={openDiagram} /> :
          <div className="snap-notice" role="status">Snapshot format v{metadata.formatVersion} is unavailable in this version of DataStratum.</div>}
      </>}
      {!entry && global && items && !items.length && <p role="status">No saved schema snapshots on this device.</p>}
    </section></div>
    <footer className="snap-footer"><span>PostgreSQL{metadata && " · " + metadata.role}</span><span>{job.attempt ? "Capture in progress" : "Read-only metadata"}</span></footer>
    {visible && comparing && <ComparisonChooser initialReference={comparing} initialTarget={null} dismiss={() => setComparing(null)}
      compare={(a, b) => { setComparing(null); compare(a, b); }} />}
    {open && <Confirmation target={target} dismiss={() => setDialogOwner(null)} capture={() => { setDialogOwner(null); showSaved(); job.start(); }} />}
  </div>;
}
