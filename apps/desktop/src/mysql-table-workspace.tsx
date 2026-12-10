import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { MysqlGridEdit, MysqlTableResolution, MysqlTableSnapshot, TableQuery, Value } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { accessibleIdentifier } from "./catalog-identifier";
import type { SourceStatus } from "./mysql-catalog-data";
import { draftRow, gridDraft, MysqlTableGrid, type Position } from "./mysql-table-grid";
import { checkedTable, dataError, dataValue, mysqlGridKind, mysqlRowKey, mysqlTable, typedTableInput } from "./mysql-table-native";
import { GridValueInput, gridEditKey, useGridSelection, type GridEditDirection } from "./grid-edit-controls";
import { BestEffortPaging, useGridQuery } from "./grid-query-form";
import { connectedGridSource, nextGridCell, useGridColumnOrder } from "./grid-column-order";
import { MysqlGridInsert, MysqlGridReview } from "./mysql-grid-sheets";
import { MysqlTableSheet, rowTitle, type Sheet } from "./mysql-table-sheets";
import { useOnScreen, type Target } from "./native";
import { useWorkspaceElements, useDocumentTabId } from "./workspace-documents";
import { TableDialog } from "./table-forms";
import { projectedTableQuery, TableColumnChooser } from "./table-column-chooser";
import { postgresInput } from "./table-values";
import "./table-workspace.css";
import "./mysql-table.css";

type Props = {
  initial:MysqlTableSnapshot; target:Target; visible:boolean; status:SourceStatus; name:string;
  update:(snapshot:MysqlTableSnapshot,atRisk:boolean)=>void; fresh:(s:MysqlTableSnapshot)=>void;
  openProfile:()=>void; checkCurrent:()=>void;
  revealInExplorer?: () => void;
};

export default function MysqlTableWorkspace({initial,target,visible,status,name,update,fresh,openProfile,checkCurrent,revealInExplorer}:Props) {
  const documentTabId = useDocumentTabId();
  const [s,setSnapshot] = useState(initial);
  const shown = useOnScreen() && visible, workspaceElement = useWorkspaceElements();
  const [selected,select] = useState<Position>({row:0,column:0}), [sheet,setSheet] = useState<Sheet|{kind:"insert"|"delete"|"columns"}|null>(null);
  const selectedRows = useGridSelection();
  const [contextDelete, setContextDelete] = useState<string | null>(null);
  const [inline,setInline] = useState<{point:Position; text:string; nullValue:boolean; staged:boolean} | null>(null);
  const [busy,setBusy] = useState(false), [error,setError] = useState(""), [uncertain,setUncertain] = useState(false);
  const [submitted,setSubmitted] = useState<string|null>(null);
  const alive = useRef(true), gate = useRef(false), generation = useRef(0), visibleNow = useRef(visible), sourceActive = useRef(status==="active");
  const snapshot = useRef(s), root = useRef<HTMLElement>(null);
  snapshot.current=s; visibleNow.current=shown; sourceActive.current=status==="active";
  const owner = {source:initial.source,dataId:initial.dataId}, expected = {...owner,version:s.version};
  const available = status==="active", receipt=s.receipt, draft=s.draft, batch=s.batch;
  const rich = !!s.query && !draft;
  const pendingApply = !!submitted && !receipt && (draft?.reviewId===submitted || batch?.reviewId===submitted);
  const retired = receipt?.state==="outcome_unknown" || receipt?.state==="archived";
  const unresolved = !!receipt && !["committed","archived"].includes(receipt.state);
  const locked = !available || busy || uncertain || pendingApply;
  const position = { row:Math.min(selected.row,Math.max(0,s.rows.length-1)), column:Math.min(selected.column,Math.max(0,s.columns.length-1)) };
  const keys = s.keyColumns ?? (s.keyColumn === null ? [] : [s.keyColumn]);
  const pageKeys = s.rows.map(row => mysqlRowKey(s, row));
  const selectable = pageKeys.filter(key => key !== null);
  const selectedIndices = pageKeys.flatMap((key, index) => key && selectedRows.selected.has(key) ? [index] : []);
  const columnsOrder = useGridColumnOrder(connectedGridSource(target, s.objectName), s.columns.map(field => field.name), !shown || !!inline);
  const requestedDeletes = sheet?.kind === "delete" && contextDelete ? pageKeys.flatMap((key, index) => key === contextDelete ? [index] : [])
    : selectedIndices.length ? selectedIndices : s.rows[position.row] ? [position.row] : [];
  const unavailableDeletion = requestedDeletes.some(index => s.rows[index].some(value => value === null));
  const deleteIndices = requestedDeletes
    .filter(index => pageKeys[index] && s.rows[index].every(value => value !== null) && gridDraft(s,index)?.action !== "delete");
  useLayoutEffect(() => {
    alive.current=true;
    return () => {alive.current=false;generation.current++;};
  },[]);
  useLayoutEffect(() => {
    generation.current++; setSheet(null); setInline(null); selectedRows.clear();
  },[status]);
  useLayoutEffect(() => { if (!shown) { setSheet(null); setInline(null); } },[shown]);
  useLayoutEffect(() => {
    update(s, busy || uncertain || pendingApply || ((!!draft || !!batch) && receipt?.state!=="archived") || !!inline);
  },[update,s,busy,uncertain,pendingApply,draft,batch,receipt?.state,!!inline]);
  async function request(op:()=>Promise<MysqlTableSnapshot>, after?:(result:MysqlTableSnapshot)=>void, staging=false) {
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
      setError(dataError(reason));
      if (staging && reason && typeof reason === "object" && "kind" in reason &&
          (reason.kind === "read" || reason.kind === "limit" || reason.kind === "denied")) return;
      setUncertain(true); setSheet(null); setInline(null);
    } finally { gate.current=false; if (alive.current) setBusy(false); }
  }
  function review() {
    if (locked || (!draft && !batch) || retired || unresolved) return;
    void request(()=>mysqlTable.review(expected), value=>{if(value.draft?.reviewId || value.batch?.reviewId)setSheet({kind:"review"});});
  }
  function apply() {
    const id=draft?.reviewId ?? batch?.reviewId;
    if (!id || submitted===id || locked || gate.current || !visibleNow.current || sheet?.kind!=="review") return;
    setSubmitted(id);
    void request(()=>mysqlTable.apply(owner,id), applied);
  }
  function applied(value: MysqlTableSnapshot) {
    setSheet(value.receipt && !["committed","archived"].includes(value.receipt.state) ? {kind:"outcome"} : null);
    if (value.receipt?.state === "committed") selectedRows.clear();
  }
  function saveRows() {
    if (inline || locked || retired || unresolved || !batch || !visibleNow.current || gate.current) return;
    void request(async () => {
      const review = checkedTable(await mysqlTable.review(expected), owner.source, initial.objectName, owner.dataId);
      const id = review.batch?.reviewId;
      if (!id || review.version < snapshot.current.version || review.batch?.changes.length !== batch.changes.length ||
          !review.batch.changes.every((change,index) => change.id === batch.changes[index].id)) {
        throw new Error("The reviewed batch does not match the staged rows.");
      }
      snapshot.current = review;
      if (alive.current) setSnapshot(review);
      if (!alive.current || !visibleNow.current || !sourceActive.current) return review;
      setSubmitted(id);
      return mysqlTable.apply(owner,id);
    }, applied);
  }
  function turn(direction:"refresh"|"previous"|"next", focus=false) {
    if (inline || locked || retired || unresolved || direction==="previous"&&!s.hasPrevious || direction==="next"&&!s.hasNext) return;
    void request(()=>mysqlTable.page(expected,direction),()=>{
      select(p=>({...p,row:0}));
      selectedRows.clear();
      if(focus) requestAnimationFrame(()=>root.current?.querySelector<HTMLElement>('[role=gridcell][tabindex="0"]')?.focus());
    });
  }
  function inspect(point:Position) {
    if (!available || s.readError || !s.rows[point.row]) return;
    select(point); setSheet({kind:"inspect",position:point});
  }
  function canEdit(point:Position) {
    return !locked && !retired && !unresolved && !s.readError && !s.readOnlyReason && s.columns[point.column]?.editable &&
      s.rows[point.row]?.[point.column] != null && (!draft || draft.column===point.column && draftRow(s,point.row)) &&
      (!rich || gridDraft(s,point.row)?.action !== "delete" && !!pageKeys[point.row]);
  }
  function edit(point:Position) {
    if (!canEdit(point)) return;
    const value=draft?.proposed ?? gridDraft(s,point.row)?.fields.find(field => field.column === point.column)?.value ?? s.rows[point.row][point.column];
    if (!value) return;
    select(point); setError("");
    setInline({point,staged:!!draft,text:postgresInput(value) ?? "",nullValue:value.kind==="null"});
    requestAnimationFrame(()=>{
      const input=[...(root.current?.querySelectorAll<HTMLInputElement|HTMLTextAreaElement|HTMLSelectElement>(".mt-inline-editor input, .mt-inline-editor textarea, .mt-inline-editor select") ?? [])]
        .find(node=>!node.disabled && node.getClientRects().length);
      input?.focus(); if (input instanceof HTMLTextAreaElement || input instanceof HTMLInputElement && input.type === "text") input.select();
    });
  }
  function closeInline(next?: Position) {
    setInline(null);
    if (next) select(next);
    requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>('[role="gridcell"][tabindex="0"], .mt-field[aria-pressed="true"]') ?? [])]
      .find(node=>node.getClientRects().length)?.focus());
  }
  function stage(proposed:Value, next?: Position) {
    if (!inline || locked || retired || unresolved) return;
    const {row,column}=inline.point;
    void request(()=>rich ? mysqlTable.stageGrid(expected, {kind:"update", row, field:{column, value:proposed}})
      : mysqlTable.stage(expected,inline.staged ? null : row,column,proposed),()=>{setSubmitted(null);closeInline(next);},true);
  }
  function inlineEditor(row:number,column:number) {
    if (inline?.point.row!==row || inline.point.column!==column) return null;
    const field=s.columns[column], proposed=typedTableInput(field,inline.text,inline.nullValue);
    const before=rich ? gridDraft(s,row)?.fields.find(field => field.column === column)?.value ?? s.rows[row][column]
      : inline.staged ? draft?.proposed : s.rows[row][column];
    const changed=!!proposed && JSON.stringify(proposed)!==JSON.stringify(before);
    function accept(direction?: GridEditDirection) {
      if (busy || !proposed) return;
      const next = nextGridCell(columnsOrder.order, s.rows.length, {row, column}, direction, true);
      if (changed) stage(proposed, next);
      else closeInline(next);
    }
    return <form className="mt-inline-editor" onSubmit={event=>{event.preventDefault();if(changed && !busy)stage(proposed);}}
      onKeyDown={event=>{
        if(event.altKey && event.key.toLowerCase() === "n" && field.nullable) {
          event.preventDefault();
          setInline({...inline,nullValue:!inline.nullValue});
          return;
        }
        gridEditKey(event, {cancel:()=>{if(!busy)closeInline();}, accept});
      }}>
      <GridValueInput label={"Edit "+field.name} nativeType={field.nativeType} kind={mysqlGridKind(field)} options={field.options}
        value={inline.text} disabled={busy} maxLength={16*1024} onChange={text=>setInline({...inline,text,nullValue:false})}/>
      {field.nullable && <label><input type="checkbox" checked={inline.nullValue} disabled={busy} onChange={event=>setInline({...inline,nullValue:event.target.checked})}/> SQL NULL</label>}
      <button type="submit" className="mc-button" disabled={busy || !changed}>Stage</button>
      <button type="button" className="text-action" disabled={busy} onClick={()=>closeInline()}>Cancel edit</button>
    </form>;
  }
  function stageGrid(edit: MysqlGridEdit) {
    if (locked || retired || unresolved) return;
    void request(()=>mysqlTable.stageGrid(expected,edit),()=>{
      setSubmitted(null);
      setSheet(null);
      if(edit.kind==="delete") selectedRows.clear();
    },true);
  }
  function queryRows(query: TableQuery) {
    if (locked || retired || unresolved || inline) return;
    setSheet(null);
    void request(()=>mysqlTable.page(expected,"refresh",query),()=>{
      selectedRows.clear();
      select({row:0,column:0});
    },true);
  }
  function chooseColumns(columns: string[]) {
    if (locked || retired || unresolved || draft || batch) return;
    const query = projectedTableQuery(s.query, s.columns.map(field => field.name), columns);
    void request(() => mysqlTable.page(expected, "refresh", query, columns), () => {
      setSheet(null);
      selectedRows.clear();
      select({row:0,column:0});
    }, true);
  }
  function resolve(action:MysqlTableResolution) {
    if (busy || !available || uncertain) return;
    void request(()=>mysqlTable.resolve(expected,action),()=>{setSubmitted(null);setSheet(null);});
  }
  function verify() {
    if (receipt?.state!=="outcome_unknown" || locked) return;
    void request(()=>mysqlTable.verify(owner,receipt.reviewId),()=>setSheet({kind:"outcome"}));
  }
  function check() {
    void request(()=>mysqlTable.status(owner), value=>{
      if (value.receipt && !["committed","archived"].includes(value.receipt.state) && (value.draft || value.batch)) setSheet({kind:"outcome"});
    });
  }
  useEffect(()=>{
    if (!shown || inline) return;
    function shortcut(event:KeyboardEvent) {
      if (event.defaultPrevented || event.repeat || document.querySelector("dialog[open]")) return;
      if(event.altKey && event.key.toLowerCase()==="r" && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        if (unresolved && (draft || batch)) setSheet({kind:"outcome"}); else review();
      } else if (event.key==="F6" && !event.altKey && !event.ctrlKey && !event.metaKey) {
        event.preventDefault();
        const tab=workspaceElement("mysql-tab-"+s.dataId);
        if (document.activeElement===tab) {
          const cell=[...(root.current?.querySelectorAll<HTMLElement>('[role=gridcell][tabindex="0"],.mt-field[aria-pressed=true]')??[])]
            .find(el=>el.getClientRects().length);
          (cell ?? root.current?.querySelector<HTMLElement>(".mt-tools button:enabled"))?.focus();
        } else tab?.focus();
      }
    }
    window.addEventListener("keydown",shortcut); return ()=>window.removeEventListener("keydown",shortcut);
  });
  const count=s.rows.length+" "+(s.rows.length===1?"row":"rows")+" · Page "+s.page;
  const message = !available ? status==="revised"?"Saved profile changed":"Database session unavailable" :
    receipt?.state==="committed" ? (receipt.affectedRows == null ? "Change committed" : null) : receipt?.state==="archived" ?
    "Checked change archived · Commit outcome unknown" : receipt?.state==="outcome_unknown" ? "Commit outcome unknown" :
    receipt?.state==="conflict" ? "Row conflict" : receipt?.state==="denied" ? "Update denied" : receipt?.state==="failed" ? "Change failed" : s.readError ? "Rows unavailable" : null;
  const readLocked=locked || retired || unresolved || !!inline;
  const gridQuery = useGridQuery({
    columns:s.columns.map((field, number) => ({...field, number, kind:mysqlGridKind(field),
      contains:field.editKind === "text",
      between:field.comparable && /^(integer|decimal|date|time|datetime)$/.test(mysqlGridKind(field)),
    })), keyColumns:keys, query:rich ? s.query : undefined, active:available && shown,
    disabled:readLocked, parseValue:(field,text)=>typedTableInput(s.columns[field.number],text,false), submit:queryRows,
  });
  const staged=!!draft && receipt?.state!=="archived";
  const field=s.columns[position.column];
  const editHint=canEdit(position) ? "Double-click or press F2 to edit."
    : s.readOnlyReason || !field || !s.rows[position.row] || readLocked ? ""
    : keys.includes(position.column) ? "The primary key identifies the row."
    : !field.editKind ? "This field’s type is read-only."
    : s.rows[position.row][position.column]==null ? "The original value is unavailable."
    : !field.editable ? "This field is read-only."
    : draft ? "Save or discard the staged change first." : "";
  return <section id={"mysql-data-"+s.dataId} role="tabpanel" aria-labelledby={documentTabId("mysql-tab-"+s.dataId)} className="mt-workspace" ref={root} hidden={!visible}>
    <div className="target-bar mc-target mt-target" aria-label="Table Data target"><div><span className="target-tag">{target.environment}</span>
      <strong><bdi>{target.connectionName}</bdi></strong><span>/</span><code><bdi>{target.database}</bdi></code></div><code>{target.mysqlUsername}</code></div>
    <header className="mt-heading"><div><small>{name}</small><h1 aria-label={accessibleIdentifier(s.objectName)}><bdi>{s.objectName}</bdi></h1></div>
      <span><Icon name="key"/>{!keys.length ? "No supported row key" : "Primary key · "+keys.map(key => s.columns[key].name).join(", ")}</span></header>
    <div className="mt-tools"><button className="mc-button" disabled={readLocked} onClick={()=>turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
      <button className="mc-button" disabled={!available || !!s.readError || !s.rows.length} onClick={()=>inspect(position)}><Icon name="search"/>Inspect value</button>
      <button className="mc-button mt-edit" title={editHint || undefined} disabled={!!inline || !canEdit(position)} onClick={()=>edit(position)}><Icon name="edit"/>Edit value</button>
      {rich && <>
        {!!s.columnOptions?.length && <button className="mc-button" disabled={readLocked || !!draft || !!batch}
          onClick={()=>{setError("");setSheet({kind:"columns"});}}><Icon name="columns"/>
          {s.columnOptions.length > s.columns.length ? "Columns ("+s.columns.length+" of "+s.columnOptions.length+")" : "Columns"}</button>}
        <button className="mc-button" disabled={readLocked || !s.columns.length} onClick={()=>gridQuery.open("filter")}>
          <Icon name="sliders"/>Filter{s.query.filters.length > 0 ? " (" + s.query.filters.length + ")" : ""}</button>
        <button className="mc-button" disabled={readLocked || !s.columns.some(field => field.comparable)} onClick={()=>gridQuery.open("sort")}>
          <Icon name="format"/>Sort</button>
        <button className="mc-button" disabled={readLocked || !s.canInsert || !!s.readError} onClick={()=>setSheet({kind:"insert"})}>
          <Icon name="plus"/>Insert row</button>
        <button className="mc-button" disabled={readLocked || !s.canDelete || !!s.readError || !deleteIndices.length || unavailableDeletion}
          title={s.canDelete && unavailableDeletion ? "Deleting a row requires all original values." : undefined}
          onClick={()=>{setContextDelete(null);setSheet({kind:"delete"});}}><Icon name="stop"/>
          {selectedIndices.length ? "Delete selected (" + selectedIndices.length + ")" : "Delete row"}</button>
        {!!selectedIndices.length && <span role="status">{selectedIndices.length} selected</span>}
      </>}
      {revealInExplorer && <button className="mc-button" onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}
      {editHint && !inline && <small className="mt-edit-hint">{editHint}</small>}</div>
    {receipt?.state === "committed" && receipt.affectedRows != null && <div className="mt-saved" role="status">{receipt.message}</div>}
    {(message || error || uncertain || pendingApply || s.readOnlyReason) && <div className="mt-notice" role="status">
      {message && <strong>{message}</strong>}
      {available && <>
        {receipt && (receipt.state !== "committed" || receipt.affectedRows == null) && <span>{receipt.message}</span>}
        {s.readError ? <span>{dataError(s.readError)}</span> : s.readOnlyReason && <span>{s.readOnlyReason}</span>}
        {error && <span>{error}</span>}
      </>}
      {available && pendingApply && <span>The Apply reply is unconfirmed. Check the reviewed change’s status.</span>}
      {available && (uncertain || pendingApply) && <button className="text-action" disabled={busy} onClick={check}>Check change status</button>}
      {available && pendingApply && !uncertain && <button className="text-action" disabled={busy} onClick={()=>resolve("discard")}>Discard reviewed change</button>}
      {!available && <button className="text-action" onClick={status==="unconfirmed"?checkCurrent:openProfile}>{status==="unconfirmed"?"Check session":"Open saved profile"}</button>}
      {available && receipt?.state==="archived" && <button className="text-action" onClick={()=>fresh(s)}>Open fresh Table Data</button>}</div>}
    {gridQuery.chips}
    {available && !s.readError && !retired ? <MysqlTableGrid snapshot={s} position={position} select={select} inspect={inspect} edit={edit} canEdit={canEdit} inlineEditor={inlineEditor} page={direction=>turn(direction,true)}
      interactions={{ order:columnsOrder, query:gridQuery, revision:s.version, active:shown && !readLocked,
        copy:({row,column})=>{
          const field=gridDraft(s,row)?.fields.find(field=>field.column===column);
          const value=field?.value ?? (draft && draft.column===column && draftRow(s,row) ? draft.proposed : s.rows[row][column]);
          return value ? postgresInput(value) ?? "SQL NULL" : null;
        },
        cellActions:({row,column})=>gridQuery.filterCell(column,s.rows[row][column]),
        rowActions:row=>{
          const rowKey=pageKeys[row];
          if(!rich || readLocked || !s.canDelete || !rowKey || !s.rows[row].every(value=>value!==null) || gridDraft(s,row)?.action==="delete") return [];
          return [{label:"Stage row deletion…",run:()=>{setContextDelete(rowKey);setSheet({kind:"delete"});}}];
        } }}
      selection={rich && keys.length ? {keys:selectedRows.selected,rowKey:index=>pageKeys[index],
        toggle:(key,range)=>{if(!readLocked)selectedRows.toggle(key,selectable,range);},
        togglePage:()=>{if(!readLocked)selectedRows.togglePage(selectable);}} : undefined}/> :
      <div className="mt-row-body mt-unavailable">{retired ? "The original Data session has ended." : "Row data unavailable."}</div>}
    <div className="mt-pager" role="group" aria-label={available && !s.readError && !retired ? count : "No page available"}>
      <span>{s.query?.order.length ? s.query.order.map(sort=>s.columns[sort.column]?.name+(sort.descending?" ↓":" ↑")).join(", ")
        : keys.map(key=>s.columns[key].name+" ↑").join(", ")}
        {!keys.length && <>{s.query?.order.length ? " · " : ""}<BestEffortPaging/></>}</span>
      <span>{available && !s.readError && !retired ? count : "No page available"}</span>
      <button className="mc-page prev" aria-label="Previous row page" disabled={readLocked || !s.hasPrevious} onClick={()=>turn("previous")}><Icon name="chevron"/></button>
      <button className="mc-page" aria-label="Next row page" disabled={readLocked || !s.hasNext} onClick={()=>turn("next")}><Icon name="chevron"/></button></div>
    {rich ? <section className="mt-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>{unresolved?"Reviewed changes":"Staged changes"}</h2>
      <span>{available ? batch?.changes.length ?? 0 : 0}</span>
      <div className="mt-actions">
        <button className="mc-button" disabled={!batch || locked || !!inline} onClick={()=>unresolved?setSheet({kind:"outcome"}):review()}>
          {receipt?.state === "conflict" ? "Resolve conflict" : unresolved ? "View outcome" : "Review changes"}</button>
        {!unresolved && <button className="mc-button primary" disabled={!batch || locked || !!inline || !!s.readError} onClick={saveRows}>
          Save {batch?.changes.length ?? 0} {batch?.changes.length === 1 ? "row" : "rows"}</button>}
      </div></header>
      {available && batch ? <div className="mt-grid-drafts">{batch.changes.map(change => <div className="mt-draft" key={change.id}>
        <div><strong>{change.action === "insert" ? "Insert" : change.action === "update" ? "Update" : "Delete"}</strong>
          {change.original && <small>{rowTitle(s, change.original)}</small>}</div>
        <div className="mt-change">{change.fields.map(field=>s.columns[field.column].name).join(", ")}</div>
        {!unresolved && <button className="text-action mt-actions" disabled={locked || !!inline}
          onClick={()=>stageGrid({kind:change.action === "delete" ? "undo_delete" : "discard",changeId:change.id})}>
          {change.action === "delete" ? "Undo deletion" : "Discard"}</button>}
      </div>)}</div> : <p>{available?"No staged changes.":"Staged values unavailable on this source."}</p>}
    </section> : <section className="mt-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>{unresolved?"Reviewed change":"Staged changes"}</h2><span>{available && staged?1:0}</span>
      <button className="mc-button primary" disabled={!available || !staged || locked || !!inline} onClick={()=>unresolved?setSheet({kind:"outcome"}):review()}>
        {receipt?.state==="conflict"?"Resolve conflict":unresolved?"View outcome":"Save change"}</button></header>
      {available && staged && draft ? <div className="mt-draft"><div><strong>{s.columns[draft.column].name}</strong><small>{rowTitle(s,draft.row)} · {s.columns[draft.column].nativeType}</small></div>
        <div className="mt-change"><code>{dataValue(draft.row[draft.column],true)}</code> → <b>{dataValue(draft.proposed,true)}</b></div>
        {!unresolved && <div className="mt-actions"><button className="text-action" disabled={locked || !!inline || !s.rows.some((_,i)=>draftRow(s,i))} onClick={()=>edit({row:s.rows.findIndex((_,i)=>draftRow(s,i)),column:draft.column})}>Edit draft</button>
          <button className="text-action" disabled={locked || !!inline} onClick={()=>resolve("discard")}>Discard</button></div>}</div> :
        <p>{available?"No staged changes.":"Staged values unavailable on this source."}</p>}</section>}
    {available && shown && sheet?.kind === "columns" && <TableColumnChooser options={s.columnOptions}
      current={s.columns.map(field => field.name)} required={keys.map(key => s.columns[key].name)}
      limit={s.columnLimit} busy={busy} problem={error} close={()=>{if(!gate.current)setSheet(null);}} apply={chooseColumns}/>}
    {gridQuery.dialog}
    {available && shown && sheet?.kind === "insert" && <MysqlGridInsert snapshot={s} busy={busy} problem={error}
      close={()=>{if(!gate.current)setSheet(null);}} stage={fields=>stageGrid({kind:"insert",fields})}/>}
    {available && shown && sheet?.kind === "delete" && <TableDialog compact
      title={deleteIndices.length === 1 ? "Stage row deletion?" : "Stage "+deleteIndices.length+" row deletions?"}
      close={()=>{if(!gate.current)setSheet(null);}} footer={<>
        <button className="mc-button" disabled={busy} onClick={()=>setSheet(null)}>Cancel</button>
        <button className="mc-button primary" disabled={busy || !deleteIndices.length}
          onClick={()=>stageGrid({kind:"delete",rows:deleteIndices})}>Stage deletion</button></>}>
      <p>The deletion takes effect when you save the staged changes.</p>{error && <p role="alert">{error}</p>}
    </TableDialog>}
    {available && shown && rich && (sheet?.kind === "review" || sheet?.kind === "outcome") && <MysqlGridReview snapshot={s}
      target={target} outcome={sheet.kind === "outcome"} busy={busy} problem={error} close={()=>{if(!gate.current)setSheet(null);}}
      resolve={resolve} apply={apply} verify={verify}/>}
    {sheet && available && shown && (sheet.kind === "inspect" || !rich && (sheet.kind === "review" || sheet.kind === "outcome")) &&
      <MysqlTableSheet key={sheet.kind} sheet={sheet} snapshot={s} target={target} busy={busy} error={error}
      close={()=>{if(!gate.current)setSheet(null);}} apply={apply} rebase={()=>resolve("rebase")} discard={()=>resolve("discard")}
      verify={verify} archive={()=>resolve("archive")}/>}
  </section>;
}
