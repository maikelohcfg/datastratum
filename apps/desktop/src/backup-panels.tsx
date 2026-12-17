import { useId, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { BackupEndpoint, BackupStatus, BackupTableSample, BackupUtilities } from "../../../packages/contracts/src/index";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";

export const label = (s: string) => catalogText(s).text;
export function fileName(path: string) { return label(path.split(/[\\/]/).at(-1) || path); }
export function bytes(value: string | null) {
  return value !== null && /^\d+$/.test(value) ? BigInt(value).toLocaleString() + " bytes" : "Unavailable";
}
export function Button({children, run, disabled, primary}: {children:ReactNode; run:()=>void; disabled?:boolean; primary?:boolean}) {
  return <button className={"snap-button" + (primary ? " snap-primary" : "")} onClick={run} disabled={disabled}>{children}</button>;
}
export function Panel({title, aside, children}: {title:string; aside?:string; children:ReactNode}) {
  return <section className="bk-panel"><header><h2>{title}</h2>{aside && <small>{aside}</small>}</header>{children}</section>;
}
export function Fact({name, children}: {name:string; children:ReactNode}) {
  return <div className="bk-fact"><span>{name}</span><span>{children}</span></div>;
}
export function Detail({title, children}: {title:string; children:ReactNode}) {
  return <details className="bk-detail"><summary>{title}</summary><div>{children}</div></details>;
}
export function Notice({title, children, tone, action}: {title:string; children:ReactNode; tone?: "good"|"warn"; action?:ReactNode}) {
  return <section className={"bk-notice " + (tone ?? "")} role="status"><h2>{title}</h2>{children && <p>{children}</p>}{action}</section>;
}
function Origin({kind, value, caption, file}: {kind:string; value:string; caption:string; file?:boolean}) {
  return <div className="bk-origin"><div><Icon name={file ? "folder" : "database"}/>{kind}</div>
    <strong><bdi>{value}</bdi></strong><small>{caption}</small></div>;
}
export function routeLabel(e: BackupEndpoint) {
  return [label(e.name), e.version?.startsWith("PostgreSQL") ? label(e.version) : e.version ? "PostgreSQL " + label(e.version) : "PostgreSQL", label(e.role), "Revision " + e.revision].filter(Boolean).join(" · ");
}
export function Flow({source, target, receipt, restoring}: {source:BackupEndpoint; target?:BackupEndpoint|null; receipt:BackupStatus|null; restoring:boolean}) {
  const path = receipt?.archivePath;
  return <div className="bk-flow" aria-label="Operation direction">{restoring ? <>
    <Origin file kind="Archive file" value={path ? fileName(path) : "Archive unavailable"}
      caption={["Custom archive", receipt?.archiveBytes && bytes(receipt.archiveBytes), label(source.name) + " / " + label(source.database)].filter(Boolean).join(" · ")} />
    <Origin kind="Restore target" value={target ? label(target.database) : "Choose a database"} caption={target ? routeLabel(target) : "Saved PostgreSQL connection"}/>
  </> : <>
    <Origin kind="Backup source" value={label(source.database)} caption={routeLabel(source)}/>
    <Origin file kind="Local output" value={path ? fileName(path) : "Choose a local file"} caption={path ? label(path) : "PostgreSQL custom format"}/>
  </>}</div>;
}
export function Utility({tools, restore}: {tools:BackupUtilities|null; restore?:boolean}) {
  const name = restore ? "pg_restore" : "pg_dump";
  return <Panel title="PostgreSQL utility"><Fact name="Executable"><code>{name}{tools && " " + label(tools.version)}</code></Fact>
    {tools ? <Detail title="Utility path and version"><code>{label(restore ? tools.restorePath : tools.dumpPath)}</code><p>Version {label(tools.version)}</p></Detail>
      : <Fact name="Discovery">Compatible installation unavailable</Fact>}</Panel>;
}
export function Archive({s}: {s:BackupStatus}) {
  return <Panel title="Archive contents" aside="Custom format">
    <Fact name="Database scope"><code>{label(s.source.database)}</code> · Schema and data</Fact>
    <Fact name="Ownership and access">The restore role owns the restored objects. Source grants and cluster roles are excluded.</Fact>
    {s.checks.filter(r => s.operation === "backup" || (["ready","blocked"].includes(s.phase) && r.matched === null))
      .map((row,i) => <Fact key={i} name={label(row.label)}>{label(row.observed === "Captured" ? row.expected : row.observed || row.expected)}</Fact>)}
    <Detail title="Archive identity">Backup file · <code>{label(s.archivePath)}</code>
      {s.archiveHash && <p>Archive SHA-256 · <code>{s.archiveHash}</code></p>}
      {s.baselineHash && <p>Backup baseline SHA-256 · <code>{s.baselineHash}</code></p>}</Detail>
  </Panel>;
}
function Sample({sample}: {sample?:BackupTableSample}) {
  if (!sample) return <>Unavailable</>;
  return <details><summary>{sample.keys.length} of {sample.total} rows</summary>
    <p>{sample.keyColumns.length ? "Primary key · " + sample.keyColumns.map(label).join(", ") : "Deterministic row ordinals"}</p>
    {sample.keys.length > 0 && <ul>{sample.keys.map((value,i) => <li key={i}><code>{label(value)}</code></li>)}</ul>}</details>;
}
export function Proof({s, action}: {s: BackupStatus; action: ReactNode}) {
  const baseline = new Map(s.baselineSamples.map(sample => [sample.relation,sample]));
  const target = new Map(s.targetSamples.map(sample => [sample.relation,sample]));
  const relations = [...new Set([...baseline.keys(),...target.keys()])];
  return <div className="bk-grid"><div className="bk-stack"><Panel title="Independent comparison">
    <table className="bk-proof"><thead><tr><th scope="col">Check</th><th scope="col">Archive baseline</th><th scope="col">Fresh target</th></tr></thead>
      <tbody>{s.checks.map((row,i) => <tr key={i}><th scope="row">{label(row.label)}</th><td>{label(row.expected)}</td><td>{label(row.observed)}</td></tr>)}</tbody></table>
    {!s.checks.length && <p className="bk-pad">No comparison rows were returned.</p>}</Panel>
    {!!relations.length && <Panel title="Sampled rows by table"><table className="bk-proof"><thead><tr><th scope="col">Table</th>
      <th scope="col">Archive sample</th><th scope="col">Fresh sample</th></tr></thead><tbody>{relations.map(name =>
        <tr key={name}><th scope="row">{label(name)}</th><td><Sample sample={baseline.get(name)}/></td><td><Sample sample={target.get(name)}/></td></tr>)}</tbody></table></Panel>}
    {!!s.differences.length && <Panel title="Observed differences"><table className="bk-proof"><thead><tr><th scope="col">Object or value</th>
      <th scope="col">Archive baseline</th><th scope="col">Fresh target</th></tr></thead><tbody>{s.differences.map((d,i) =>
        <tr key={i}><th scope="row">{label(d.object)}</th><td><code>{label(d.expected)}</code></td><td><code>{label(d.observed)}</code></td></tr>)}</tbody></table></Panel>}
    </div><Panel title="Verification scope"><Fact name="Target">{s.target && routeLabel(s.target)}</Fact>
      <Fact name="Reference">Manifest from the archived source snapshot</Fact><Detail title="Fingerprint details">
        Backup baseline SHA-256 · <code>{s.baselineHash}</code></Detail><div className="bk-pad">{action}</div></Panel></div>;
}
export function Approval({s, dismiss, confirm}: {s:BackupStatus; dismiss:()=>void; confirm:(trustedArchiveHash:string)=>void}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const sent = useRef(false);
  const [trustedArchiveHash, setTrustedArchiveHash] = useState<string | null>(null);
  const title = useId();
  useLayoutEffect(() => {
    const el = dialog.current!, opener = document.activeElement;
    el.showModal(); cancel.current?.focus();
    return () => { el.close(); if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden]")) opener.focus(); };
  }, []);
  const target = s.target!;
  return <dialog ref={dialog} className="bk-dialog snap-dialog" aria-labelledby={title} onCancel={e => { e.preventDefault(); dismiss(); }}>
    <h2 id={title}>Restore into {label(target.database)}?</h2>
    <Fact name="Archive"><code>{label(s.archivePath)}</code></Fact>
    <Fact name="Source">{label(s.source.database)} · {label(s.source.name)}</Fact>
    <Fact name="Restore target">{label(target.database)} · {label(target.name)} · Revision {target.revision}</Fact>
    <Fact name="Target endpoint"><code>{label(target.host)} · {target.port}</code></Fact>
    <Fact name="PostgreSQL role"><code>{label(target.role)}</code></Fact>
    <Fact name="Effect">PostgreSQL creates objects and loads the archived data. Functions and expressions from the source can run with the target role’s permissions during or after restore.</Fact>
    <label><input type="checkbox" checked={!!trustedArchiveHash && trustedArchiveHash === s.archiveHash}
      onChange={event => setTrustedArchiveHash(event.target.checked ? s.archiveHash : null)}/>
      I trust the creators of this archive’s database objects.</label>
    <Detail title="Archive fingerprint"><code>{s.archiveHash}</code></Detail>
    <footer><button className="snap-button" ref={cancel} autoFocus onClick={dismiss}>Cancel</button>
      <Button primary disabled={!trustedArchiveHash || trustedArchiveHash !== s.archiveHash} run={() => {
        if (!sent.current && trustedArchiveHash && trustedArchiveHash === s.archiveHash) {
          sent.current = true;
          confirm(trustedArchiveHash);
        }
      }}>Restore to {label(target.database)}</Button></footer>
  </dialog>;
}
export function VerifyThrough({s, profiles, dismiss, confirm}: {s:BackupStatus; profiles:BackupEndpoint[]; dismiss:()=>void; confirm:(profile:BackupEndpoint)=>void}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const sent = useRef(false);
  const [key, setKey] = useState("");
  const title = useId();
  useLayoutEffect(() => {
    const el = dialog.current!, opener = document.activeElement;
    el.showModal(); cancel.current?.focus();
    return () => { el.close(); if (opener instanceof HTMLElement && opener.isConnected && !opener.closest("[hidden]")) opener.focus(); };
  }, []);
  const original = s.target!;
  const id = (p:BackupEndpoint) => p.profileId + "@" + p.revision;
  // Verification must log in as the original role, so another role is not offered.
  const otherRole = (p:BackupEndpoint) => p.role !== original.role;
  const chosen = profiles.find(p => id(p) === key && !otherRole(p));
  return <dialog ref={dialog} className="bk-dialog snap-dialog" aria-labelledby={title} onCancel={e => { e.preventDefault(); dismiss(); }}>
    <h2 id={title}>Verify with another saved profile</h2>
    <Fact name="Original cluster"><code>{label(original.host)} · {original.port}</code></Fact>
    <Fact name="Original database"><code>{label(original.database)}</code></Fact>
    <Fact name="Original role"><code>{label(original.role)}</code></Fact>
    <Fact name="Recorded profile">{label(original.name)} · Revision {original.revision}</Fact>
    <label className="bk-select">Saved PostgreSQL profile<select value={key} onChange={e => setKey(e.target.value)}>
      <option value="">Choose a profile…</option>
      {profiles.map(p => <option key={id(p)} value={id(p)} disabled={otherRole(p)}>{label(p.name)} · {label(p.database)} · {label(p.role)} · r{p.revision}{otherRole(p) ? " · different role" : ""}</option>)}</select></label>
    {profiles.some(otherRole) && <p>Profiles that sign in as another role than {label(original.role)} cannot verify this restore.</p>}
    {!profiles.length && <p>Save a PostgreSQL connection for this server to verify the restore through it.</p>}
    {chosen && <><Fact name="Checks cluster"><code>{label(chosen.host)} · {chosen.port}</code></Fact>
      <Fact name="Checks database"><code>{label(original.database)}</code></Fact>
      <Fact name="Checks as role"><code>{label(chosen.role)}</code></Fact></>}
    <Fact name="Effect">Nothing connects until you choose Verify. The restore receipt releases its target only after a fresh read finds the original cluster, database and role and no active restore writer. A standby server is refused. A copy promoted from the original cluster looks the same to this check, so choose a profile that reaches the server the restore wrote to.</Fact>
    <footer><button className="snap-button" ref={cancel} autoFocus onClick={dismiss}>Cancel</button>
      <Button primary disabled={!chosen} run={() => {
        if (!sent.current && chosen) { sent.current = true; confirm(chosen); }
      }}>Verify</Button></footer>
  </dialog>;
}
