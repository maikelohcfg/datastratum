import { useRef, useState } from "react";
import type { DesignerBaseline, DesignerView, DesignerError } from "../../../packages/contracts/src/index";
import { Button, Facts, Heading, Notice, safe } from "./table-designer-panels";

export function errorText(e:DesignerError) {
  return safe(e.message)+(e.sqlstate ? " · SQLSTATE "+e.sqlstate : "");
}
export function Catalog({b,expanded=false}: {b:DesignerBaseline;expanded?:boolean}) {
  const columnDefs=new Map(b.definitions.filter(d=>d.kind==="column").map(d=>[d.name,d.definition]));
  return <details className="dsnr-catalog" open={expanded || undefined}><summary>Existing native definitions</summary>
    <table className="dsnr-table"><thead><tr><th>Column</th><th>Type and properties</th></tr></thead><tbody>{b.columns.map(c=><tr key={c.name}>
      <td><code>{safe(c.name)}</code></td><td><code>{safe(c.nativeType)}</code><small>{c.nullable?"Nullable":"Required"}</small>
        {columnDefs.has(c.name) && <code>{columnDefs.get(c.name)}</code>}</td></tr>)}</tbody></table>
    <div className="dsnr-native">{b.definitions.filter(d=>d.kind!=="column").map(d=><p key={JSON.stringify([d.kind,d.name])}>
      <strong>{safe(d.kind)} · {safe(d.name)}</strong><br/><code>{d.definition}</code></p>)}</div></details>;
}
export function Result({v,busy,verify,fresh}: {v:DesignerView;busy:boolean;verify:()=>void;fresh:()=>void}) {
  const [inspect,setInspect]=useState(false);
  const box=useRef<HTMLDivElement>(null);
  const {verification:proof,phase,draft,observed}=v;
  if (!draft) return null;
  if(phase==="failed" && proof==="unchecked") {
    const drift=v.error?.kind==="stale", locked=v.error?.sqlstate==="55P03";
    return <><Heading title={drift?"Review stopped":"Apply stopped"} description={drift?"The target no longer matches the reviewed observation.":"The reviewed write is closed."}>
      <Button run={fresh} disabled={busy}>{drift?"Inspect current table":"Return to draft"}</Button></Heading>
      <div className="dsnr-card"><Notice title={drift?"Table changed before DDL":locked?"Table lock timed out":"DDL was not committed"}>{v.error?errorText(v.error):"Read the current definition before preparing another change."}</Notice></div></>;
  }
  if(["expected","original","different"].includes(proof)) {
    const expected=proof==="expected", before=proof==="original";
    const col=observed?.columns.find(c=>c.name===draft.column);
    const key=observed?.definitions.find(d=>d.kind==="constraint" && d.name===draft.uniqueName);
    const index=observed?.definitions.find(d=>d.kind==="index" && d.name===draft.uniqueName);
    const rows:[string,string][]=[["Column",col ? safe(col.name)+" · "+safe(col.nativeType)+" · "+(col.nullable?"nullable":"required")+" · "+(col.expression===null?"no default":"expression "+safe(col.expression)) : "Reviewed column absent"]];
    if(draft.uniqueName!==null)rows.push(["Constraint",key?key.definition:"Reviewed constraint absent"],["Backing index",index?index.definition:"Reviewed index absent"]);
    rows.push(["Existing definitions",expected||before?v.baseline.columns.length+" original columns and captured native definitions matched":"Additional catalog differences observed"]);
    return <><Heading title="Verification receipt" description="A fresh connection read the target catalog.">
      <Button run={fresh} disabled={busy}>Start new design</Button>{observed && <Button run={()=>{setInspect(true);requestAnimationFrame(()=>box.current?.querySelector("summary")?.focus());}}>Inspect native definitions</Button>}</Heading>
      <div className="dsnr-card"><Notice good={expected} title={expected?"Reviewed table shape observed":before?"Original table shape observed":"Table differs from both reviewed shapes"}>
        {expected?"The fresh observation matches the reviewed additions.":before?"The observed table matches its pre-apply definitions.":"Inspect the current catalog before preparing any further change."}
        {phase==="unknown" && " The original commit acknowledgement remains unknown."}</Notice>
        <table className="dsnr-table"><thead><tr><th>Catalog check</th><th>Fresh observation</th></tr></thead><tbody>{rows.map(([k,val])=><tr key={k}><td>{k}</td><td>{val}</td></tr>)}</tbody></table>
        {inspect && observed && <div ref={box}><Catalog b={observed} expanded/></div>}</div></>;
  }
  const writing=phase==="applying" || phase==="committing";
  const title=writing?"Applying reviewed DDL":proof==="unavailable"?"Fresh session unavailable":proof==="writer_active"?"Original writer still active":phase==="unknown"?"Commit outcome unknown":"Commit acknowledged";
  return <><Heading title={writing?"Apply in progress":"Verify table"} description={writing?"The native transaction is in progress.":"The original write is closed to further execution."}>
    {!writing && <Button primary run={verify} disabled={busy}>Verify from fresh session</Button>}</Heading>
    <div className="dsnr-card"><Notice title={title} good={phase==="committed" && proof==="unchecked"}>
      {v.error?errorText(v.error):writing?"Waiting for the native transaction receipt.":proof==="writer_active"?"Wait for the original writer to close, then verify again.":phase==="unknown"?"A fresh catalog read can establish the current table shape.":"Compare the current catalog with the reviewed change."}</Notice>
      {(proof==="unavailable" || proof==="writer_active") && <p>Original receipt · {phase==="unknown"?"Commit outcome unknown":"Commit acknowledged"}</p>}
      <Facts rows={[["Reviewed column",safe(draft.column)],["Native type",draft.dataType],["Named UNIQUE constraint",draft.uniqueName!==null?safe(draft.uniqueName):"None requested"]]}/></div></>;
}
