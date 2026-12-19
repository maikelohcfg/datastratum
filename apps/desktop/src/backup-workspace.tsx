import { useEffect, useRef, useState, type ReactNode } from "react";
import type { BackupPhase, BackupStatus } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { inProgress, sameEndpoint } from "./backup-native";
import { Approval, Archive, Button, Detail, Fact, Flow, Notice, Panel, Proof, Utility, VerifyThrough, bytes, label } from "./backup-panels";
import { useBackup } from "./use-backup";
import { useWindowWork } from "./window-work";
import "./schema-snapshot.css";
import "./backup.css";

const phases: Record<BackupPhase,string> = {
  selected:"Backup setup", dumping:"Creating archive", incomplete:"Backup incomplete", saved:"Archive created", blocked:"Preflight blocked",
  ready:"Target checked", restoring:"Restoring archive", stopping:"Stop requested", restored:"Restore acknowledged", failed:"Restore failed",
  unknown:"Restore outcome unknown", writer_active:"Original writer still active", verified:"Archived contents verified",
  partial:"Restore verification is partial", empty:"Target matches its empty baseline", different:"Restored contents differ", unavailable:"Verification unavailable",
};

function Frame({title,crumb,action,foot,children}: {title:string; crumb:string; action?:ReactNode; foot:string; children:ReactNode}) {
  return <section className="snap-workspace bk-workspace" aria-label="PostgreSQL backup and restore">
    <div className="snap-scroll"><div className="snap-surface bk-surface">
      <div className="snap-crumb">{crumb}</div><header className="snap-title"><h1>{title}</h1>{action}</header>{children}
    </div></div><footer className="snap-footer"><span>{foot}</span><span>PostgreSQL · Local utilities</span></footer>
  </section>;
}
function Activity({s}: {s:BackupStatus}) {
  return <Panel title="Utility progress">
    <div className="bk-pad"><strong>{label(s.stage)}</strong>
      {inProgress(s) && <><progress aria-label="Utility running"/><p>Total completion percentage is unavailable.</p></>}
    </div>
    <Detail title="Redacted activity log">{s.message && <p>{label(s.message)}</p>}
      <p>Stage · {label(s.stage)}</p>
      {s.exitCode !== null && <p>{s.operation === "restore" ? "pg_restore decoder exit" : "PostgreSQL utility exit"} · {s.exitCode}</p>}
      {s.sqlstate && <p>PostgreSQL SQLSTATE <code>{label(s.sqlstate)}</code></p>}
    </Detail>
  </Panel>;
}
export default function BackupWorkspace({target, overview, opened, active, open, openAdministration, openFixture}: {
  target:Target; overview:boolean; opened:boolean; active:boolean; open:()=>void; openAdministration:()=>void; openFixture:()=>void;
}) {
  const model = useBackup(target,opened,active);
  const {s,entry,selecting,busy,error,uncertain,destination} = model;
  // A running backup or restore is unfinished work: closing the window or quitting asks first.
  useWindowWork(!!s && inProgress(s));
  const [decision,setDecision] = useState<BackupStatus | null>(null);
  const [through,setThrough] = useState<BackupStatus | null>(null);
  const canAct = !busy && !uncertain && active;
  const validDecision = !!(decision && decision === s && model.reviewed && decision.target && destination && sameEndpoint(decision.target,destination) && canAct);
  const dismiss = () => setDecision(null);
  const visible = useRef(active); visible.current = active;
  useEffect(() => {
    if (!active) { setDecision(null); setThrough(null); }
    const hide = () => { if (document.hidden) { setDecision(null); setThrough(null); } };
    document.addEventListener("visibilitychange",hide);
    return () => document.removeEventListener("visibilitychange",hide);
  }, [active]);
  const sourceName = label(s?.source.name ?? target.connectionName) + " / " + label(s?.source.database ?? target.database);
  if (overview) return <Frame title={label(target.database)} crumb={label(target.connectionName)} foot={label(target.connectionName) + " · Connected"}
    action={<Button primary run={open}>{opened ? "Open backup & restore" : "Back up database…"}</Button>}>
    <Panel title="Database"><Fact name={target.environmentLaunched ? "Connection" : "Saved profile"}>{label(target.connectionName)} · Revision {target.connectionRevision}</Fact>
      <Fact name="Server">{label(target.engine)}</Fact><Fact name="Endpoint"><code>{label(target.host)} · {target.port}</code></Fact>
      <Fact name="Schema"><code>{label(target.schema)}</code></Fact></Panel>
    <Panel title="Private fixture"><div className="bk-pad"><p>{target.environmentLaunched ? "Open a saved PostgreSQL connection to create a private fixture." : "Prepare a local development fixture from visible customer and order relationships."}</p>
      <Button run={openFixture} disabled={!!target.environmentLaunched}>Create private fixture…</Button></div></Panel>
    <Panel title="Administration"><div className="bk-pad"><p>Inspect this PostgreSQL server, database sessions and effective privileges.</p><Button run={openAdministration}>Open administration</Button></div></Panel>
  </Frame>;
  if (!opened || !active) return null;
  const source = s?.source ?? entry?.source;
  const restoring = !!s && (selecting || s.operation === "restore");
  const picked = s?.operation === "backup" && s.phase === "selected";
  const setup = !s || picked || (s.operation === "backup" && s.phase === "blocked");
  const ready = s?.phase === "ready" && model.reviewed && s.target && destination && sameEndpoint(s.target,destination);
  const running = !!s && inProgress(s);
  const proof = s && ["verified","partial","different","empty"].includes(s.phase);
  const verification = s && ["restored","failed","unknown","writer_active","unavailable"].includes(s.phase);
  const choosingTarget = !!s && selecting;
  const action = (name:string, run:()=>void, primary=true, disabled=false) =>
    <Button primary={primary} disabled={!canAct || disabled} run={run}>{name}</Button>;
  let title = "Back up database";
  let top:ReactNode;
  let body:ReactNode;
  if (!entry) {
    body = !busy && !error ? <p role="status">Reading source database…</p> : null;
  } else if (setup) {
    top = action("Create archive", () => { if (s) model.act(s,"start"); }, true, !picked || !entry.utilities || !s?.utilities || !sameEndpoint(s.source,entry.source));
    body = <>
      {!entry.utilities && <Notice tone="warn" title={entry.estimatedBytes === null ? "Backup preflight unavailable" : "Compatible PostgreSQL utilities required"} action={action(entry.estimatedBytes === null ? "Check source again" : "Check utilities again",model.refresh,false)}>
        {entry.message || "Install compatible pg_dump and pg_restore utilities, then check again."}</Notice>}
      {s?.phase === "blocked" && <Notice tone="warn" title={label(s.stage)}>{s.message}</Notice>}
      <div className="bk-grid"><Panel title="Archive file"><div className="bk-file"><code>{s?.archivePath ? label(s.archivePath) : "No file chosen"}</code>
        {action(s?.archivePath ? "Change file…" : "Choose file…",model.choose,false)}</div>
        <Fact name="Format">PostgreSQL custom archive</Fact><Fact name="Include">Database schema, data, indexes and constraints</Fact>
        <Fact name="Restore ownership">Assign restored objects to the selected restore role</Fact>
        <Detail title="Read load and file publication">The utility holds a read snapshot and shared table locks. Certain schema changes can wait. Compression affects the final size. A validated archive is published at an unused path.</Detail>
      </Panel><div className="bk-stack"><Utility tools={entry.utilities}/><Panel title="Source estimate">
        <Fact name="Relation size">{bytes(entry.estimatedBytes)}</Fact><Fact name="Execution role"><code>{label(entry.source.role)}</code></Fact>
        <Fact name="Source access">Read only</Fact></Panel></div></div>
      {!!entry.receipts.length && <Panel title="Saved backup and restore receipts">{entry.receipts.map(r =>
        <button key={r.id} className="bk-receipt" disabled={!canAct} onClick={() => model.reopen(r.id)}>
          <strong>{label(r.label)}</strong><span>{phases[r.phase]}</span><small>{label(r.source.name)} / {label(r.source.database)} · Revision {r.source.revision}</small><code>{r.id}</code></button>)}
        {entry.nextReceipt && <div className="bk-pad">{action("More receipts",model.more,false)}</div>}</Panel>}
    </>;
  } else if (s && choosingTarget) {
    title = "Restore database";
    top = action("Review restore…", () => setDecision(s), true, !ready);
    body = <>
      {s.phase === "blocked" && s.target?.profileId === model.targetId && <Notice title="Restore blocked" tone="warn">{s.message}</Notice>}
      {s.phase === "ready" && model.reviewed && s.target && destination && !sameEndpoint(s.target,destination) &&
        <Notice title="Target profile changed" tone="warn">Check the current target revision before reviewing a restore.</Notice>}
      <div className="bk-grid bk-select-grid"><Archive s={s}/><div className="bk-stack"><Panel title="Restore destination">
        <div className="bk-pad"><label className="bk-select">Saved target database<select value={model.targetId} disabled={uncertain}
          onChange={e=>model.changeTarget(e.target.value)}><option value="">Choose a database…</option>
          {entry.destinations.map(d=><option key={d.profileId} value={d.profileId}>{label(d.name)} · {label(d.database)} · r{d.revision}</option>)}</select></label>
          {!entry.destinations.length && <p>Save a PostgreSQL target connection to check its database.</p>}
          {!ready && action("Check target",model.prepare,true,!destination)}</div>
        {ready && <><Fact name="Transaction">Single transaction · stop on error</Fact><Fact name="Target policy">Empty database required</Fact>
          <Detail title="Restore options">The archive and target are checked before launch. The selected role owns restored objects.</Detail></>}
      </Panel>{ready ? <Panel title="Destination checks">{s.checks.filter(r=>r.matched !== null).map((r,i)=><Fact key={i} name={label(r.label)}>{label(r.observed || r.expected)}</Fact>)}</Panel>
        : <Utility tools={s.utilities} restore/>}</div></div>
    </>;
  } else if (s && running) {
    title = restoring ? "Restore progress" : "Backup progress";
    top = action(restoring ? "Stop restore" : "Stop backup",()=>model.act(s,"stop"),false,s.phase === "stopping");
    body = <><Notice title={phases[s.phase]}>{s.message}</Notice><div className="bk-grid"><Activity s={s}/><Utility restore={restoring} tools={s.utilities}/></div></>;
  } else if (s?.phase === "saved") {
    title = "Backup receipt";
    top = action("Restore to another database…",()=>model.changeTarget(""));
    body = <><Notice title="Archive created" tone="good">{s.message}</Notice><div className="bk-grid"><Archive s={s}/><div className="bk-stack">
      <Panel title="Backup result"><Fact name="File size">{bytes(s.archiveBytes)}</Fact><Fact name="pg_dump exit">{s.exitCode ?? "Unavailable"}</Fact>
        <Fact name="Validation">Archive stream readable</Fact></Panel><Utility tools={s.utilities}/></div></div></>;
  } else if (s && proof) {
    title = "Restore verification";
    top = action("View archive receipt",()=>{if (s.archiveId) model.reopen(s.archiveId);},false);
    body = <><Notice title={s.phase === "verified" && s.unknownOutcome ? "Archived contents observed" : phases[s.phase]} tone={s.phase === "verified" ? "good" : "warn"}
      action={s.phase === "empty" && action("Select restore target…",()=>model.changeTarget(""),false)}>{s.message}</Notice><Proof s={s} action={action("Check on fresh connection",()=>model.act(s,"verify"),false)}/></>;
  } else if (s && verification) {
    title = s.phase === "restored" ? "Restore receipt" : s.phase === "failed" ? "Restore failed" : "Restore recovery";
    top = action(s.phase === "restored" ? "Verify restored database" : "Check on fresh connection",()=>model.act(s,"verify"));
    body = <><Notice title={phases[s.phase]} tone={s.phase === "restored" ? undefined : "warn"}
      action={s.holdsTarget && s.target && action("Verify with another saved profile…",()=>setThrough(s),false)}>{s.message}</Notice>
      <div className="bk-grid"><Archive s={s}/><Activity s={s}/></div></>;
  } else if (s) {
    title = s.operation === "restore" ? "Restore blocked" : "Backup incomplete";
    body = <><Notice title={phases[s.phase]} tone="warn" action={action("Prepare new backup",model.reset,false)}>{s.message}</Notice><Activity s={s}/></>;
  }
  return <Frame title={title} crumb={restoring && destination ? label(destination.name) + " / Backup & restore" : sourceName}
    action={top} foot={choosingTarget ? ready ? "Target checked" : "Target selection" : s ? phases[s.phase] : "Backup setup"}>
    {source && <Flow source={source} target={selecting && !ready ? destination : s?.target} restoring={restoring} receipt={s}/>}
    {s && entry && s.source.profileId !== entry.source.profileId && <p className="bk-origin-note">
      Saved archive from {label(s.source.name)} / {label(s.source.database)} · Opened from {label(entry.source.name)} / {label(entry.source.database)}
    </p>}
    {error && <Notice title={uncertain ? "Decision not confirmed" : "Operation unavailable"} tone="warn"
      action={<Button disabled={!!busy} run={()=>{if (s) model.act(s,"status"); else void model.refresh();}}>{s ? "Read utility receipt" : "Try again"}</Button>}>{error}</Notice>}
    {s?.unknownOutcome && <p className="bk-unknown">The original restore outcome remains unknown.</p>}
    {body}
    {s && !setup && <div className="bk-return">{action("Back to backups",model.reset,false)}</div>}
    {busy && <p role="status" className="bk-working">{busy}…</p>}
    {through && through === s && s.holdsTarget && s.target && entry && canAct && <VerifyThrough s={through} profiles={entry.destinations}
      dismiss={()=>setThrough(null)} confirm={profile => { setThrough(null); if (visible.current) model.verifyWith(through,profile); }}/>}
    {validDecision && decision && <Approval key={decision.approvalId} s={decision} dismiss={dismiss} confirm={trustedArchiveHash => {
      setDecision(null); if (visible.current) model.act(decision,"restore",trustedArchiveHash);
    }}/>}
  </Frame>;
}
