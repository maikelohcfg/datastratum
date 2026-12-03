import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MysqlTableSnapshot } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { accessibleIdentifier } from "./catalog-identifier";
import type { SourceStatus } from "./mysql-catalog-data";
import { draftRow, MysqlTableGrid, type Position } from "./mysql-table-grid";
import { checkedTable, dataError, dataValue, mysqlTable } from "./mysql-table-native";
import { MysqlTableSheet, rowTitle, type Sheet } from "./mysql-table-sheets";
import { useOnScreen, type Target } from "./native";
import "./table-workspace.css";
import "./mysql-table.css";

type Props = {
  initial:MysqlTableSnapshot; target:Target; visible:boolean; status:SourceStatus; name:string;
  update:(snapshot:MysqlTableSnapshot,atRisk:boolean)=>void; fresh:(s:MysqlTableSnapshot)=>void;
  openProfile:()=>void; checkCurrent:()=>void;
};

export default function MysqlTableWorkspace({initial,target,visible,status,name,update,fresh,openProfile,checkCurrent}:Props) {
  const [s,setSnapshot] = useState(initial);
  const [selected,select] = useState<Position>({row:0,column:0}), [sheet,setSheet] = useState<Sheet|null>(null);
  const [busy,setBusy] = useState(false), [error,setError] = useState(""), [uncertain,setUncertain] = useState(false);
  const [submitted,setSubmitted] = useState<string|null>(null);
  const alive = useRef(true), gate = useRef(false), generation = useRef(0), visibleNow = useRef(visible), sourceActive = useRef(status==="active");
  const snapshot = useRef(s), root = useRef<HTMLElement>(null);
  snapshot.current=s; visibleNow.current=visible; sourceActive.current=status==="active";
  const owner = {source:initial.source,dataId:initial.dataId}, expected = {...owner,version:s.version};
  const available = status==="active", receipt=s.receipt, draft=s.draft;
  const pendingApply = !!submitted && !receipt && draft?.reviewId===submitted;
  const retired = receipt?.state==="outcome_unknown" || receipt?.state==="archived";
  const unresolved = !!receipt && !["committed","archived"].includes(receipt.state);
  const locked = !available || busy || uncertain || pendingApply;
  const position = { row:Math.min(selected.row,Math.max(0,s.rows.length-1)), column:Math.min(selected.column,Math.max(0,s.columns.length-1)) };
  useLayoutEffect(() => {
    alive.current=true;
    return () => {alive.current=false;generation.current++;};
  },[]);
  useLayoutEffect(() => {
    generation.current++; setSheet(null);
  },[status]);
  useLayoutEffect(() => { if (!visible) setSheet(null); },[visible]);
  useLayoutEffect(() => {
    update(s, busy || uncertain || pendingApply || (!!draft && receipt?.state!=="archived") || sheet?.kind==="edit");
  },[update,s,busy,uncertain,pendingApply,draft,receipt?.state,sheet?.kind]);
  async function request(op:()=>Promise<MysqlTableSnapshot>, after?:(result:MysqlTableSnapshot)=>void) {
    if (gate.current || !sourceActive.current || !alive.current) return;
    gate.current=true; setBusy(true); setError("");
    const issued=generation.current;
    try {
      const value = checkedTable(await op(),owner.source,initial.objectName,owner.dataId);
      if (!alive.current || !sourceActive.current || issued!==generation.current) return;
      if (value.version<snapshot.current.version) throw new Error("The returned data belongs to an earlier version of this tab.");
      snapshot.current=value; setSnapshot(value); setUncertain(false);
      if (visibleNow.current) after?.(value);
    } catch (reason) {
      if (!alive.current || issued!==generation.current) return;
      setError(dataError(reason)); setUncertain(true); setSheet(null);
    } finally { gate.current=false; if (alive.current) setBusy(false); }
  }
  function review() {
    if (locked || !draft || retired || unresolved) return;
    void request(()=>mysqlTable.review(expected), value=>{if(value.draft?.reviewId)setSheet({kind:"review"});});
  }
  function apply() {
    const id=draft?.reviewId;
    if (!id || submitted===id || locked || gate.current || !visibleNow.current || sheet?.kind!=="review") return;
    setSubmitted(id);
    void request(()=>mysqlTable.apply(owner,id), value=>setSheet(value.receipt && !["committed","archived"].includes(value.receipt.state) ? {kind:"outcome"} : null));
  }
  function turn(direction:"refresh"|"previous"|"next", focus=false) {
    if (locked || retired || unresolved || direction==="previous"&&!s.hasPrevious || direction==="next"&&!s.hasNext) return;
    void request(()=>mysqlTable.page(expected,direction),()=>{
      select(p=>({...p,row:0}));
      if(focus) requestAnimationFrame(()=>root.current?.querySelector<HTMLElement>('[role=gridcell][tabindex="0"]')?.focus());
    });
  }
  function inspect(point:Position) {
    if (!available || s.readError || !s.rows[point.row]) return;
    select(point); setSheet({kind:"inspect",position:point});
  }
  function canEdit(point:Position) {
    return !locked && !retired && !unresolved && !s.readError && !s.readOnlyReason && s.columns[point.column]?.editable &&
      s.rows[point.row]?.[point.column]?.kind==="decimal" && s.rows[point.row].every(cell=>cell!==null) && (!draft || draft.column===point.column && draftRow(s,point.row));
  }
  function edit(point:Position) {
    if (!canEdit(point)) return;
    select(point); setSheet({kind:"edit",position:point,staged:!!draft});
  }
  function stage(decimal:string) {
    if (sheet?.kind!=="edit" || locked || retired || unresolved) return;
    const {row,column}=sheet.position;
    void request(()=>mysqlTable.stage(expected,sheet.staged ? null : row,column,decimal),()=>{setSubmitted(null);setSheet(null);});
  }
  function resolve(action:"discard"|"rebase"|"archive") {
    if (busy || !available || uncertain) return;
    void request(()=>mysqlTable.resolve(expected,action),()=>{setSubmitted(null);setSheet(null);});
  }
  function verify() {
    if (receipt?.state!=="outcome_unknown" || locked) return;
    void request(()=>mysqlTable.verify(owner,receipt.reviewId),()=>setSheet({kind:"outcome"}));
  }
  function check() {
    void request(()=>mysqlTable.status(owner), value=>{
      if (value.receipt && !["committed","archived"].includes(value.receipt.state) && value.draft) setSheet({kind:"outcome"});
    });
  }
  const onScreen=useOnScreen();
  useEffect(()=>{
    if (!visible || !onScreen) return;
    function shortcut(event:KeyboardEvent) {
      if (event.defaultPrevented || event.repeat || document.querySelector("dialog[open]")) return;
      if(event.altKey && event.key.toLowerCase()==="r" && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        if (unresolved && draft) setSheet({kind:"outcome"}); else review();
      } else if (event.key==="F6" && !event.altKey && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        const tab=document.getElementById("mysql-tab-"+s.dataId);
        if (document.activeElement===tab) {
          const cell=[...(root.current?.querySelectorAll<HTMLElement>('[role=gridcell][tabindex="0"],.mt-field[aria-pressed=true]')??[])]
            .find(el=>el.getClientRects().length);
          (cell ?? root.current?.querySelector<HTMLElement>(".mt-tools button:enabled"))?.focus();
        } else tab?.focus();
      }
    }
    window.addEventListener("keydown",shortcut); return ()=>window.removeEventListener("keydown",shortcut);
  });
  const count=s.rows.length+" "+(s.rows.length===1?"row":"rows")+(s.keyColumn===null?" · Bounded sample":" · Page "+s.page);
  const message = !available ? status==="revised"?"Saved profile changed":"Database session unavailable" :
    receipt?.state==="committed" ? "Change committed" : receipt?.state==="archived" ?
    "Checked change archived · Commit outcome unknown" : receipt?.state==="outcome_unknown" ? "Commit outcome unknown" :
    receipt?.state==="conflict" ? "Row conflict" : receipt?.state==="denied" ? "Update denied" : receipt?.state==="failed" ? "Change failed" : s.readError ? "Rows unavailable" : null;
  const readLocked=locked || retired || unresolved;
  const staged=!!draft && receipt?.state!=="archived";
  return <section id={"mysql-data-"+s.dataId} role="tabpanel" aria-labelledby={"mysql-tab-"+s.dataId} className="mt-workspace" ref={root} hidden={!visible}>
    <div className="target-bar mc-target mt-target" aria-label="Table Data target"><div><span className="target-tag">{target.environment}</span>
      <strong><bdi>{target.connectionName}</bdi></strong><span>/</span><code><bdi>{target.database}</bdi></code></div><code>{target.mysqlUsername}</code></div>
    <header className="mt-heading"><div><small>{name}</small><h1 aria-label={accessibleIdentifier(s.objectName)}><bdi>{s.objectName}</bdi></h1></div>
      <span><Icon name="key"/>{s.keyColumn===null ? "No supported row key" : "Primary key · "+s.columns[s.keyColumn].name}</span></header>
    <div className="mt-tools"><button className="mc-button" disabled={readLocked} onClick={()=>turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
      <button className="mc-button" disabled={!available || !!s.readError || !s.rows.length} onClick={()=>inspect(position)}><Icon name="search"/>Inspect value</button>
      <button className="mc-button mt-edit" disabled={!canEdit(position)} onClick={()=>edit(position)}><Icon name="edit"/>Edit decimal</button></div>
    {(message || error || uncertain || pendingApply || s.readOnlyReason) && <div className="mt-notice" role="status">
      {message && <strong>{message}</strong>}
      {available && <>
        {receipt && <span>{receipt.message}</span>}
        {s.readError ? <span>{dataError(s.readError)}</span> : s.readOnlyReason && <span>{s.readOnlyReason}</span>}
        {error && <span>{error}</span>}
      </>}
      {available && pendingApply && <span>The Apply reply is unconfirmed. Check the reviewed change’s status.</span>}
      {available && (uncertain || pendingApply) && <button className="text-action" disabled={busy} onClick={check}>Check change status</button>}
      {available && pendingApply && !uncertain && <button className="text-action" disabled={busy} onClick={()=>resolve("discard")}>Discard reviewed change</button>}
      {!available && <button className="text-action" onClick={status==="unconfirmed"?checkCurrent:openProfile}>{status==="unconfirmed"?"Check session":"Open saved profile"}</button>}
      {available && receipt?.state==="archived" && <button className="text-action" onClick={()=>fresh(s)}>Open fresh Table Data</button>}</div>}
    {available && !s.readError && !retired ? <MysqlTableGrid snapshot={s} position={position} select={select} inspect={inspect} edit={edit} page={direction=>turn(direction,true)}/> :
      <div className="mt-row-body mt-unavailable">{retired ? "The original Data session has ended." : "Row data unavailable."}</div>}
    <div className="mt-pager" role="group" aria-label={available && !s.readError && !retired ? count : "No page available"}>
      <span>{s.keyColumn===null ? "Unordered sample" : s.columns[s.keyColumn].name+" ↑"}</span>
      <span>{available && !s.readError && !retired ? count : "No page available"}</span>
      <button className="mc-page prev" aria-label="Previous row page" disabled={readLocked || !s.hasPrevious} onClick={()=>turn("previous")}><Icon name="chevron"/></button>
      <button className="mc-page" aria-label="Next row page" disabled={readLocked || !s.hasNext} onClick={()=>turn("next")}><Icon name="chevron"/></button></div>
    <section className="mt-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>{unresolved?"Reviewed change":"Staged changes"}</h2><span>{available && staged?1:0}</span>
      <button className="mc-button primary" disabled={!available || !staged || locked} onClick={()=>unresolved?setSheet({kind:"outcome"}):review()}>
        {receipt?.state==="conflict"?"Resolve conflict":unresolved?"View outcome":"Review change"}</button></header>
      {available && staged && draft ? <div className="mt-draft"><div><strong>{s.columns[draft.column].name}</strong><small>{rowTitle(s,draft.row)} · {s.columns[draft.column].nativeType}</small></div>
        <div className="mt-change"><code>{dataValue(draft.row[draft.column],true)}</code> → <b>{draft.decimal}</b></div>
        {!unresolved && <div className="mt-actions"><button className="text-action" disabled={locked || !!s.readOnlyReason} onClick={()=>setSheet({kind:"edit",position:{row:0,column:draft.column},staged:true})}>Edit draft</button>
          <button className="text-action" disabled={locked} onClick={()=>resolve("discard")}>Discard</button></div>}</div> :
        <p>{available?"No staged changes.":"Staged values unavailable on this source."}</p>}</section>
    {sheet && available && visible && <MysqlTableSheet key={sheet.kind} sheet={sheet} snapshot={s} target={target} busy={busy} error={error}
      close={()=>{if(!gate.current)setSheet(null);}} stage={stage} apply={apply} rebase={()=>resolve("rebase")} discard={()=>resolve("discard")}
      verify={verify} archive={()=>resolve("archive")}/>}
  </section>;
}
