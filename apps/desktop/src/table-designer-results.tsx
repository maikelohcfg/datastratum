import { useRef, useState } from "react";
import type { DesignerBaseline, DesignerView, DesignerError } from "../../../packages/contracts/src/index";
import { Button, Facts, Heading, Notice, safe } from "./table-designer-panels";
import { createdRows } from "./table-designer-create";

const qualifiedName=(schema:string,table:string)=>safe(schema)+"."+safe(table);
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
/// `created` carries the two exits only a table creation has: design the new table, or pick another name.
export function Result({v,busy,verify,fresh,created}: {v:DesignerView;busy:boolean;verify:()=>void;fresh:()=>void;created?:{adopt:()=>void;rename:()=>void}}) {
  const [inspect,setInspect]=useState(false);
  const box=useRef<HTMLDivElement>(null);
  const {verification:proof,phase,draft,observed}=v;
  if (!draft) return null;
  const table=draft.create;
  if(table && phase==="failed" && proof==="unchecked") {
    const taken=v.error?.sqlstate==="42P07";
    return <><Heading title="Create stopped" description="The reviewed write is closed. No table was created.">
      <Button run={fresh} disabled={busy}>Return to draft</Button>{taken && <Button run={created!.rename} disabled={busy}>Choose another name</Button>}</Heading>
      <div className="dsnr-card"><Notice title={taken?"Name already in use":v.error?.kind==="stale"?"Schema changed before DDL":"DDL was not committed"}>
        {v.error?errorText(v.error):"Read the current schema before preparing another table."}</Notice></div></>;
  }
  if(table && ["expected","original","different"].includes(proof)) {
    const expected=proof==="expected", absent=proof==="original";
    // The created relation is followed by its identity, so a fresh read can find it under another name.
    const moved=proof==="different" && !!observed && (observed.schema!==v.baseline.schema || observed.table!==v.baseline.table);
    const other=proof==="different" && !observed;
    const title=expected?"Reviewed table created":moved?"The created table has another name":other?"Something else has this name":
      !absent?"A different table has this name":phase==="failed"?"Table was not created":phase==="committed"?"The created table no longer exists":"No table has this name";
    // A free name proves that nothing was committed only when COMMIT was never sent.
    const text=expected?"The fresh observation matches every reviewed column, key and comment.":
      moved?"The table this review created is now "+qualifiedName(observed!.schema,observed!.table)+". Nothing was read under the reviewed name.":
      other?"A relation or type this review did not create holds the reviewed name. It was not read.":
      !absent?"Inspect the current catalog before preparing any further change.":
      phase==="failed"?"The write ended before COMMIT, and no table has this name.":
      phase==="committed"?"PostgreSQL acknowledged the commit, so the table was created. It has since been dropped, and no table has this name now.":
      "The table this review would have created does not exist now. Either PostgreSQL did not commit the creation, or the table was dropped afterwards.";
    const compare=!absent && !moved && !other;
    return <><Heading title="Verification receipt" description="A fresh connection read the target catalog.">
      {expected?<Button primary run={created!.adopt} disabled={busy}>Design this table</Button>:absent?<Button run={fresh} disabled={busy}>Return to draft</Button>:
        <Button run={created!.rename} disabled={busy}>Choose another name</Button>}
      {observed && compare && <Button run={()=>{setInspect(true);requestAnimationFrame(()=>box.current?.querySelector("summary")?.focus());}}>Inspect native definitions</Button>}</Heading>
      <div className="dsnr-card"><Notice good={expected} title={title}>{text}
        {phase==="unknown" && " The original commit acknowledgement remains unknown."}</Notice>
        {compare && <table className="dsnr-table"><thead><tr><th>Reviewed column</th><th>Fresh observation</th></tr></thead><tbody>{createdRows(table,observed).map(([k,val],i)=>
          <tr key={i}><td>{k}</td><td>{val}</td></tr>)}</tbody></table>}
        {inspect && observed && compare && <div ref={box}><Catalog b={observed} expanded/></div>}</div></>;
  }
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
      {v.error?errorText(v.error):writing?"Waiting for the native transaction receipt.":proof==="writer_active"?"Wait for the original writer to close, then verify again.":phase==="unknown"?"A fresh catalog read can establish the current table shape.":table?"Compare the current catalog with the reviewed table.":"Compare the current catalog with the reviewed change."}</Notice>
      {(proof==="unavailable" || proof==="writer_active") && <p>Original receipt · {phase==="unknown"?"Commit outcome unknown":"Commit acknowledged"}</p>}
      {table?<Facts rows={[["New table",safe(v.baseline.table)],["Reviewed columns",String(table.columns.length)],["Reviewed keys",String((table.primaryKey?1:0)+table.uniques.length)]]}/>:
        <Facts rows={[["Reviewed column",safe(draft.column)],["Native type",draft.dataType],["Named UNIQUE constraint",draft.uniqueName!==null?safe(draft.uniqueName):"None requested"]]}/>}</div></>;
}
