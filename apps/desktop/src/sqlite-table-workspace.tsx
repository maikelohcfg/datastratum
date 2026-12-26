import {useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import type {SqliteGridCommand,SqliteTableDirection,SqliteTableResolution,SqliteTableSnapshot,TableEditRequest} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {Icon} from "./icons";
import {sqliteSessionChecks,useOnScreen} from "./native";
import {sqliteDiagnostic} from "./sqlite-editor-native";
import {SqliteTableGrid} from "./sqlite-table-grid";
import {cellText,checkedData,isDraftRow,rowIdentity,sameCell,sqliteTable,tableError} from "./sqlite-table-native";
import {SqliteTableSheet,type TableSheet} from "./sqlite-table-sheets";
import type {Position} from "./table-row-grid";
import {BestEffortPaging,useGridQuery} from "./grid-query-form";
import {readTablePageSize,rememberTablePageSize,useGridColumnOrder} from "./grid-column-order";
import {postgresInput} from "./table-values";
import {indexGridRows,useGridSelection} from "./grid-edit-controls";
import {localFilterValue,sqliteEditKind} from "./local-grid-query";
import {SqliteBatchDialog,SqliteInsertDialog,sqliteSelectionKey} from "./sqlite-grid-edit";
import {projectedTableQuery,TableColumnChooser} from "./table-column-chooser";
import {useDocumentTabId} from "./workspace-documents";
import {TableCellEditor, TableDataPager} from "./table-data-controls";
import {useSlowRead} from "./table-slow-read";
import "./table-workspace.css";
import "./mysql-table.css";
import "./sqlite-table.css";

type Props={initial:SqliteTableSnapshot;fileName:string;filePath?:string;revealInExplorer?:()=>void;visible:boolean;available:boolean;retired:boolean;
  update:(s:SqliteTableSnapshot,atRisk:boolean,busy:boolean)=>void;catalog:()=>void;connection:()=>void;closeTab:()=>void};
export default function SqliteTableWorkspace({initial,fileName,filePath,revealInExplorer,visible,available,retired,update,catalog,connection,closeTab}:Props) {
  const [s,setSnapshot]=useState(initial),[selected,select]=useState<Position>({row:0,column:0});
  const tabId=useDocumentTabId()("sqlite-data-tab-"+s.dataId);
  const [sheet,setSheet]=useState<TableSheet|null>(null),[working,setWorking]=useState(false);
  const [counting,setCounting]=useState<string|null>(null);
  const slowRead=useSlowRead(reason=>setError(tableError(reason)));
  const [checking,setChecking]=useState(false);
  const [inline,setInline]=useState<{point:Position;rowId:string;text:string;isNull:boolean;version:number}|null>(null);
  const [gridDialog,setGridDialog]=useState<"insert"|"batch"|"columns"|null>(null);
  const [batchSubmitted,setBatchSubmitted]=useState("");
  const shown=useOnScreen() && visible;
  const selection=useGridSelection();
  const [confirmed,setConfirmed]=useState(true),[error,setError]=useState(""),[submitted,setSubmitted]=useState("");
  const root=useRef<HTMLElement>(null),snapshot=useRef(s),alive=useRef(true),gate=useRef(false);
  const showing=useRef(visible),active=useRef(available),activation=useRef(0),checkAgain=useRef(false);
  active.current=available;showing.current=shown;snapshot.current=s;
  const owner={sessionId:initial.sessionId,dataId:initial.dataId},versioned={...owner,version:s.version};
  const d=s.draft,r=s.receipt,typed=!!s.batch,batch=s.batch,receipt=s.batchReceipt;
  const unknown=r?.state==="outcome_unknown" || receipt?.state==="commit_unknown",conflict=r?.state==="conflict";
  const locked=!available || working || !confirmed,readable=available && confirmed && !checking && !s.readError && !unknown;
  const history=retired && unknown;
  const pendingBatch=!!batchSubmitted && !receipt && batchSubmitted===s.batchReview?.id;
  const consumed=!!submitted && submitted===d?.reviewId;
  const position={row:Math.min(selected.row,Math.max(0,s.rows.length-1)),column:Math.min(selected.column,Math.max(0,s.columns.length-1))};
  const gridSource=JSON.stringify(["sqlite",filePath??fileName,"main",s.objectName]), restoredPageSize=useRef(false);
  const columnsOrder=useGridColumnOrder(gridSource,
    s.columns.map(column=>column.name),!shown || !!inline,s.keyColumns);
  const row=s.rows[position.row];
  const keys=s.keyColumns.map(i=>catalogText(s.columns[i].name).text).join(", ");
  useLayoutEffect(()=>{alive.current=true;return ()=>{alive.current=false;};},[]);
  useLayoutEffect(()=>{
    update(s,!!d || !!batch?.changes.length || !!inline || gridDialog==="insert" || !!submitted && !r && !confirmed || sheet?.kind==="edit",working);
  },[s,d,r,batch,inline,gridDialog,update,sheet?.kind,submitted,confirmed,working]);
  async function request(op:()=>Promise<SqliteTableSnapshot>,after?:(v:SqliteTableSnapshot)=>void,keepRows=false) {
    if(gate.current || !active.current || !alive.current)return;
    gate.current=true;setWorking(true);setError("");
    const issued=activation.current;
    try{
      const result=checkedData(await op(),initial);
      if(!alive.current || !active.current)return;
      if(result.version<snapshot.current.version)throw new Error("An earlier Data tab version was returned. Check the current table state.");
      snapshot.current=result;setSnapshot(result);setConfirmed(true);
      if(result.readError && result.receipt?.state!=="outcome_unknown")setSheet(null);
      else if(issued===activation.current && showing.current)after?.(result);
    }catch(cause){
      if(alive.current){setError(tableError(cause));if(!keepRows){setConfirmed(false);setSheet(null);}}
    }finally{
      gate.current=false;
      if(alive.current){setWorking(false);if(checkAgain.current && showing.current && active.current){checkAgain.current=false;void check();}}
    }
  }
  async function check() {
    if(!showing.current || !active.current)return;
    setChecking(true);
    if(gate.current){checkAgain.current=true;return;}
    const priorVersion=snapshot.current.version;
    await request(()=>sqliteTable.status(owner),result=>{
      if(result.version!==priorVersion || result.readError)setSheet(null);
    });
    if(alive.current && !gate.current)setChecking(false);
  }
  useLayoutEffect(()=>{
    activation.current++;setSheet(null);setGridDialog(null);
    if(shown && available){setConfirmed(false);check();}
    else setConfirmed(false);
    sqliteSessionChecks.addEventListener("check",check);
    return ()=>{sqliteSessionChecks.removeEventListener("check",check);};
  },[shown,available]);
  function editReason(p:Position) {
    const record=s.rows[p.row],value=record?.values[p.column];
    if(!readable || !record)return "Rows unavailable.";
    if(s.readOnlyReason)return s.readOnlyReason;
    if(s.access==="read_only")return "Read-only file access.";
    if(record.readOnlyReason)return record.readOnlyReason;
    if(record.values.some(v=>v===null))return "A complete captured row is required for an edit.";
    if(s.keyColumns.includes(p.column))return "Identity column";
    if(value?.kind!=="int64")return "Only existing INTEGER values can be edited.";
    if(!s.columns[p.column].editable)return "This column is read-only.";
    if(conflict || unknown || consumed || d && (d.column!==p.column || !isDraftRow(s,record.values)))return "Review or discard the staged change first.";
    if(d && !d.row.every((v,i)=>sameCell(v,record.values[i])))return "The displayed row has changed. Review the captured change or discard it.";
    return "";
  }
  function inspect(p:Position){if(!inline && readable && !locked && s.rows[p.row]){select(p);setSheet({kind:"inspect",position:p});}}
  const {rowKeys,stagedRows}=useMemo(()=>{
    const {keys,staged}=indexGridRows(s.rows.map(row=>row.values),s.batch?.changes,row=>sqliteSelectionKey(s,row));
    return {rowKeys:keys.map((key,i)=>key ?? s.rows[i].rowId),stagedRows:staged};
  },[s]);
  const selectedRows=useMemo(()=>s.rows.filter((_,i)=>selection.selected.has(rowKeys[i])),[s.rows,rowKeys,selection.selected]);
  const batchConflict=receipt?.state==="conflict";
  const canChange=typed && readable && !locked && !pendingBatch && !s.readOnlyReason && !d && !batchConflict;
  function canInline(p:Position) {
    const record=s.rows[p.row],value=record?.values[p.column];
    return canChange && !batch.changes.length && !!value && value.kind!=="native_binary" &&
      !record.readOnlyReason && !!s.columns[p.column]?.editable;
  }
  function edit(p:Position) {
    if(inline)return;
    if(typed){
      if(!canInline(p))return;
      const record=s.rows[p.row], original=record.values[p.column];
      if(!original)return;
      const column=s.columns[p.column];
      const text=postgresInput(original) ?? "";
      const kind=sqliteEditKind(column.declaredType,original);
      select(p);setError("");
      setInline({point:p,rowId:record.rowId,version:s.version,
        text:kind==="boolean" && ["0","1"].includes(text) ? String(text==="1") : text,isNull:original.kind==="null"});
    }else if(!locked && !editReason(p)){select(p);setSheet({kind:"edit",position:p});}
  }
  // A read can be cancelled with its token, also while it holds the tab busy.
  function cancellable(read:(token:string)=>Promise<SqliteTableSnapshot>) {
    const version=versioned;
    return ()=>slowRead.run("Reading rows",token=>sqliteTable.page(version,{cancel_count:token}),read);
  }
  function grid(command:SqliteGridCommand,after?:(v:SqliteTableSnapshot)=>void) {
    const reads=command.kind==="query" || command.kind==="columns";
    return request(reads ? cancellable(token=>sqliteTable.grid(versioned,command,token)) : ()=>sqliteTable.grid(versioned,command),
      after,command.kind!=="apply" && command.kind!=="verify");
  }
  function stageGrid(changes:TableEditRequest[],after?:()=>void){
    if(canChange && !inline)void grid({kind:"stage",changes},after);
  }
  function reviewInsert(change: TableEditRequest) {
    if (!canChange || inline || change.kind !== "insert") return;
    const opened = activation.current;
    void request(async () => {
      const staged = checkedData(await sqliteTable.grid(versioned, {kind: "stage", changes: [change]}), initial);
      if (staged.version !== s.version + 1 || staged.batch.version !== s.batch.version + 1 || staged.batchReview ||
          !staged.batch.changes.some(item => item.id === change.changeId && item.action === "insert"))
        throw new Error("The returned draft does not match this insert. Check staged changes.");
      if (!alive.current || !active.current) return staged;
      snapshot.current = staged; setSnapshot(staged);
      if (opened !== activation.current || !showing.current) return staged;
      setGridDialog(null);
      const reviewed = checkedData(await sqliteTable.grid({...owner, version: staged.version}, {kind: "review"}), initial);
      if (reviewed.version !== staged.version + 1 || reviewed.batchReview?.tabId !== s.dataId ||
          reviewed.batchReview.version !== staged.batch.version ||
          !reviewed.batchReview.statements.some(statement => statement.changeId === change.changeId))
        throw new Error("The returned review no longer matches this table draft.");
      return reviewed;
    }, result => { if (result.batchReview) setGridDialog("batch"); }, true);
  }
  function focusCell(p:Position) {
    setInline(null);select(p);
    requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>(`[data-cell="${p.row}-${p.column}"],[data-field="${p.column}"]`)??[])]
      .find(el=>el.getClientRects().length)?.focus());
  }
  function saveCell(value:string|null) {
    if(!inline || !canInline(inline.point) || !showing.current || !document.hasFocus() || gate.current || inline.version!==s.version)return;
    const {row,column}=inline.point;
    const record=s.rows[row];
    if(record.rowId!==inline.rowId)return;
    const opened=activation.current;
    const stillHere=()=>alive.current && active.current && showing.current && activation.current===opened && document.visibilityState==="visible" && document.hasFocus();
    const matching=(result:SqliteTableSnapshot)=>{
      const change=result.batch.changes[0];
      if(result.draft || result.readError || result.batchReceipt || result.batch.changes.length!==1 ||
        change.action!=="update" || change.fields.length!==1 || change.fields[0].column!==column ||
        change.fields[0].value!==value || !change.original ||
        !change.original.every((before,index)=>sameCell(before,record.values[index])) ||
        change.original.length!==record.values.length) throw new Error("The native change did not match this cell.");
      return change;
    };
    void request(async()=>{
      const staged=checkedData(await sqliteTable.grid(versioned,{kind:"stage",changes:[
        {kind:"update",rowId:record.rowId,fields:[{column,value}]},
      ]}),initial);
      if(staged.version!==s.version+1 || staged.batch.version!==batch.version+1 || staged.batchReview)
        throw new Error("The native cell edit revision could not be confirmed.");
      if(!alive.current || !active.current)return staged;
      snapshot.current=staged;setSnapshot(staged);
      const change=matching(staged);
      setInline(null);
      if(!stillHere())return staged;
      const reviewed=checkedData(await sqliteTable.grid({...owner,version:staged.version},{kind:"review"}),initial);
      const review=reviewed.batchReview;
      if(!review || reviewed.version!==staged.version+1 || review.version!==staged.batch.version ||
        review.statements.length!==1 || review.statements[0].changeId!==change.id || matching(reviewed).id!==change.id)
        throw new Error("The reviewed change did not match this cell.");
      if(!alive.current || !active.current)return reviewed;
      snapshot.current=reviewed;setSnapshot(reviewed);
      if(!stillHere())return reviewed;
      setBatchSubmitted(review.id);
      const result=checkedData(await sqliteTable.grid({...owner,version:reviewed.version},{kind:"apply",reviewId:review.id}),initial);
      if(result.batchReceipt?.reviewId!==review.id || result.version<=reviewed.version)
        throw new Error("The native reply did not confirm this cell save. Check change status.");
      return result;
    },result=>{
      focusCell({row,column});
      if(["conflict","commit_unknown"].includes(result.batchReceipt?.state??""))setGridDialog("batch");
    });
  }
  function stage(integer:string){
    if(locked || sheet?.kind!=="edit" || editReason(sheet.position))return;
    const {row,column}=sheet.position;
    void request(()=>sqliteTable.stage(versioned,s.rows[row].rowId,column,integer),()=>{setSubmitted("");setSheet(null);});
  }
  function review(){
    if(inline || pendingBatch)return;
    if(typed && (batch?.changes.length || receipt?.state==="commit_unknown")){
      if(batchConflict || unknown){setGridDialog("batch");return;}
      if(!locked && readable)void grid({kind:"review"},()=>setGridDialog("batch"));
      return;
    }
    if((locked && !history) || !d)return;
    if(unknown || conflict){setSheet({kind:"outcome"});return;}
    if(!readable || consumed && !r)return;
    void request(()=>sqliteTable.review(versioned),result=>{if(result.draft?.reviewId)setSheet({kind:"review"});});
  }
  function apply(){
    const id=d?.reviewId;
    if(locked || !readable || !id || id===submitted || id===r?.reviewId || gate.current || sheet?.kind!=="review")return;
    setSubmitted(id);
    void request(()=>sqliteTable.apply(owner,id),result=>setSheet(["conflict","outcome_unknown"].includes(result.receipt?.state??"")?{kind:"outcome"}:null));
  }
  function resolve(resolution:SqliteTableResolution){
    if(locked || unknown)return;
    void request(()=>sqliteTable.resolve(versioned,resolution),()=>{setSubmitted("");setSheet(null);});
  }
  function verify(){
    if(!locked && unknown && r)void request(()=>sqliteTable.verify(owner,r.reviewId),()=>setSheet({kind:"outcome"}));
  }
  function turn(direction:SqliteTableDirection){
    if(locked || unknown || conflict || pendingBatch || inline || direction!=="refresh" && !readable ||
      direction==="next" && !s.hasNext || direction==="previous" && !s.hasPrevious)return;
    void request(cancellable(token=>sqliteTable.page(versioned,direction,token)),()=>{
      select(prev=>({...prev,row:0}));
    },true);
  }
  const keyField=s.keyColumns.length===1 ? s.columns[s.keyColumns[0]] : undefined;
  const goToKey=keyField ? {label:keyField.name, go:(text:string)=>{
    const integer=/^integer$/i.test(keyField.declaredType);
    if(integer && !/^-?\d{1,19}$/.test(text.trim())){setError(`Enter a whole number for ${keyField.name}.`);return;}
    turn({go_to_key:[integer ? {kind:"int64",value:BigInt(text.trim()).toString()} : {kind:"text",value:text}]});
  }} : undefined;
  // Count automatically only when ANALYZE statistics say the table is small.
  const autoCounted=useRef("");
  useEffect(()=>{
    const estimate=s.estimate && /^\d+$/.test(s.estimate) ? Number(s.estimate) : null;
    const key=s.dataId+"\u0000"+JSON.stringify(s.query);
    // No statistics, or none yet (0), say nothing about the size: no automatic count.
    if(estimate===null || estimate<=0 || estimate>100_000 || s.rowCount!=null || counting || locked || !readable || !useBatch || autoCounted.current===key)return;
    autoCounted.current=key;
    countRows();
  });
  function countRows(){
    if(locked || !readable || gate.current)return;
    const token=crypto.randomUUID();
    setCounting(token);
    void request(()=>sqliteTable.page(versioned,{count:token}),undefined,true).finally(()=>setCounting(null));
  }
  useEffect(()=>{
    if(!shown)return;
    function shortcut(e:KeyboardEvent){
      if(e.defaultPrevented || e.repeat || e.isComposing || document.querySelector("dialog[open]"))return;
      if(inline)return;
      if(e.altKey && !e.metaKey && !e.ctrlKey && e.key.toLowerCase()==="r"){e.preventDefault();review();}
      if(e.key==="F6" && !e.metaKey && !e.ctrlKey && !e.altKey){
        e.preventDefault();const tab=document.getElementById(tabId);
        if(document.activeElement!==tab)tab?.focus();
        else [...(root.current?.querySelectorAll<HTMLElement>('[role=gridcell][tabindex="0"],.mt-field[aria-pressed=true],.mt-stage button:enabled')??[])].find(el=>el.getClientRects().length)?.focus();
      }
    }
    window.addEventListener("keydown",shortcut);return ()=>window.removeEventListener("keydown",shortcut);
  });
  const noRead=s.readError,sessionEnded=retired || noRead?.kind==="closed";
  const stale=noRead?.kind==="changed" || noRead?.kind==="stale";
  const visibleReceipt=available && confirmed || history;
  const missingReceipt=confirmed && consumed && !r ? "The native session has no receipt for this review. Discard the staged change to start a new review.":"";
  const issue=!available ? (retired?"File session ended.":"The file session is unconfirmed.") : error || missingReceipt || (noRead?tableError(noRead):"") || (visibleReceipt?(r?.message || receipt?.message):"") || s.readOnlyReason ||
    (s.limited?"Some values exceed this page’s capture limit.":"");
  const localReason=readable && row ? editReason(position):"";
  const useBatch=typed && !d;
  const gridQuery=useGridQuery({maxFilters:8,
    columns:s.columns.map((c,i)=>{
      const kind=sqliteEditKind(c.declaredType,null);
      return {number:i,name:catalogText(c.name).text,nativeType:c.declaredType || "TEXT",comparable:true,nullable:c.nullable,
        contains:kind==="long_text" || kind==="text" && c.declaredType.toUpperCase()!=="BLOB",
        between:/^(integer|decimal|date|time|datetime)$/.test(kind),kind};
    }),
    keyColumns:s.keyColumns, query:useBatch?s.query:undefined, active:shown && readable, disabled:locked || !!inline || pendingBatch,
    parseValue:(c,value)=>localFilterValue(c,value,true),
    submit:query=>{void grid({kind:"query",query},()=>{selection.clear();select(prev=>({...prev,row:0}));});},
  });
  const stagedCount=batch?.changes.length ?? 0;
  const editingColumn=inline && s.columns[inline.point.column];
  const original=inline && s.rows[inline.point.row]?.values[inline.point.column];
  const inputKind=sqliteEditKind(editingColumn?.declaredType??"",original??null);
  const before=original ? postgresInput(original)??"" : "";
  const changed=inline && (inline.isNull !== (original?.kind==="null") ||
    !inline.isNull && (inputKind==="boolean" && ["0","1"].includes(before) ? String(before==="1") : before)!==inline.text);
  const canSave=!!inline && !!changed && (inline.isNull || new TextEncoder().encode(inline.text).length<=8192) &&
    inline.version===s.version && canInline(inline.point);
  function resizePage(limit:number) {
    if(locked || !readable || inline || pendingBatch || stagedCount)return;
    const key=rowKeys[position.row];
    void grid({kind:"query",query:{...s.query,limit}},result=>{
      if(result.query.limit===limit)rememberTablePageSize(gridSource,limit);
      const row=key ? result.rows.findIndex(candidate=>sqliteSelectionKey(result,candidate.values)===key) : -1;
      selection.clear();select({...position,row:Math.max(0,row)});
    });
  }
  useEffect(()=>{
    if(!shown || !useBatch || locked || !readable || inline || pendingBatch || stagedCount || gate.current || restoredPageSize.current)return;
    restoredPageSize.current=true;
    const limit=readTablePageSize(gridSource);
    if(limit!==s.query.limit)resizePage(limit);
  });
  // A tab that was just opened, or whose table a save or resolution changed, holds no
  // rows. Read them with a read token, so the slow-read prompt and Cancel cover this
  // read too. After an error or Cancel, Refresh rows reads them again. A status check
  // finishes first: it clears `checking` only when no other request holds the gate.
  const pendingRead=useRef(-1);
  useEffect(()=>{
    if(!s.needsRead || !shown || locked || checking || unknown || conflict || pendingBatch || inline || s.readError || gate.current ||
      pendingRead.current===s.version)return;
    pendingRead.current=s.version;
    turn("refresh");
  });
  useLayoutEffect(() => {
    const source = document.activeElement;
    if (!shown || !readable || !source?.matches("#window-explorer [data-object-row]")) return;
    // Loading an Explorer table can cross a lazy import. Don't move the focus
    // if the user has gone somewhere else while that request was in flight.
    const frame = requestAnimationFrame(() => {
      if (document.activeElement !== source || !source.matches('[aria-current="true"]')) return;
      const cells = root.current?.querySelectorAll<HTMLElement>('[role=gridcell][tabindex="0"],.mt-field[aria-pressed=true]');
      [...(cells ?? [])].find(cell => cell.getClientRects().length)?.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [shown, readable]);
  const deleting=selectedRows.length ? selectedRows : row ? [row] : [];
  return <section className="mt-workspace st-workspace" role="tabpanel" ref={root} hidden={!visible} aria-labelledby={tabId} id={"sqlite-data-"+s.dataId}>
    <div className="sc-target"><Icon name="database"/><strong>{catalogText(fileName).text}</strong><span>/</span><code>main</code>
      <small>{s.access==="read_only"?"Read only":"Read and write"}</small></div>
    <header className="mt-heading"><div><small>SQLite · {s.objectKind==="view"?"View":"Table"}</small><h1>{catalogText(s.objectName).text}</h1></div>
      <span><Icon name="key"/>{keys?"Primary key · "+keys:"No supported declared key"}</span></header>
    <div className="mt-tools"><button className="sc-button" disabled={locked || unknown || conflict || pendingBatch || stale || sessionEnded || !!inline} onClick={()=>turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
      <button className="sc-button" disabled={locked || !readable || !row || !!inline} onClick={()=>inspect(position)}><Icon name="search"/>Inspect value</button>
      {useBatch ? <>
        {s.columnOptions?.length>s.columns.length && <button className="sc-button" disabled={locked || !readable || !!inline || !!stagedCount || !!d}
          onClick={()=>{setError("");setGridDialog("columns");}}><Icon name="columns"/>
          {s.columnOptions.length > s.columns.length ? "Columns ("+s.columns.length+" of "+s.columnOptions.length+")" : "Columns"}</button>}
        <button className="sc-button" disabled={locked || !readable || !!inline} onClick={()=>gridQuery.open("filter")}>Filter rows{s.query.filters.length?" ("+s.query.filters.length+")":""}</button>
        <button className="sc-button" disabled={locked || !readable || !!inline} onClick={()=>gridQuery.open("sort")}>Sort rows{s.query.order.length?" ("+s.query.order.length+")":""}</button>
        <button className="sc-button mt-edit" disabled={!canInline(position) || !!inline} onClick={()=>edit(position)}><Icon name="edit"/>Edit cell</button>
        <button className="sc-button" disabled={!canChange || !!inline || !s.columns.some(c=>c.insertable)} onClick={()=>{setError("");setGridDialog("insert");}}><Icon name="plus"/>Insert row</button>
        <button className="sc-button" disabled={!canChange || !!inline || !s.canDelete || !deleting.length || deleting.some(row=>!!row.readOnlyReason)}
          onClick={()=>stageGrid(deleting.map(row=>({kind:"delete",rowId:row.rowId})),selection.clear)}>
          Stage delete{selectedRows.length?" ("+selectedRows.length+")":""}</button>
      </> : <button className="sc-button mt-edit" disabled={locked || !row || !!localReason || !readable} onClick={()=>edit(position)}><Icon name="edit"/>Edit integer</button>}
      {revealInExplorer && <button className="sc-button" onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}</div>
    {!useBatch && localReason && localReason!==issue && <div className="st-reason">{localReason}</div>}
    {(issue || pendingBatch || !confirmed || checking) && <div className="mt-notice" role="status">{visibleReceipt && noRead && r && <strong>{r.message}</strong>}{issue || (pendingBatch?"The save reply is unconfirmed. Check change status.":"Checking table state…")}
      {visibleReceipt && !noRead && r?.code!=null && <code>{sqliteDiagnostic(r.code)}</code>}
      {sessionEnded || !available ? <button className="text-action" onClick={connection}>Open connection receipt</button>
       : stale ? <button className="text-action" onClick={catalog}>Return to catalog</button>
       : (error || pendingBatch) && <button className="text-action" disabled={working} onClick={check}>Check change status</button>}</div>}
    {gridQuery.chips}
    {useBatch && shown && inline && editingColumn && <TableCellEditor
      field={catalogText(editingColumn.name).text} nativeType={editingColumn.declaredType} kind={inputKind}
      rowLabel={rowIdentity(s,s.rows[inline.point.row]?.values??[])} value={inline.text}
      onChange={text=>setInline({...inline,text,isNull:false})} isNull={inline.isNull}
      onNullChange={editingColumn.nullable ? isNull=>setInline({...inline,isNull}) : undefined}
      canSave={canSave} busy={working}
      error={error || (inline.version!==s.version ? "The table state changed while this cell was open. Cancel and reopen the cell." : undefined)}
      onSave={()=>saveCell(inline.isNull?null:inline.text)} onCancel={()=>{if(!gate.current)focusCell(inline.point);}}/>}
    {readable ? <SqliteTableGrid snapshot={s} stagedRows={stagedRows} position={position} select={select} inspect={inspect} edit={edit} page={turn} editing={inline?.point}
      canEdit={useBatch && !s.readOnlyReason ? canInline : undefined}
      interactions={{order:columnsOrder, query:gridQuery, revision:s.version, active:shown && !locked && !inline,
        copy:({row,column})=>{
          const record=s.rows[row],value=record.values[column];
          const field=stagedRows[row]?.fields.find(field=>field.column===column);
          if(field)return field.value ?? "SQL NULL";
          return value ? postgresInput(value) ?? "SQL NULL" : null;
        },
        cellActions:({row,column})=>gridQuery.filterCell(column,s.rows[row].values[column]),
        rowActions:index=>{
          const record=s.rows[index];
          if(!canChange || inline || !s.canDelete || !record || record.readOnlyReason ||
            stagedRows[index]?.action==="delete")return [];
          return [{label:"Stage row deletion",run:()=>stageGrid([{kind:"delete",rowId:record.rowId}],selection.clear)}];
        } }}
      selection={useBatch && s.keyColumns.length ? {keys:selection.selected,rowKey:i=>rowKeys[i],toggle:(key,range)=>selection.toggle(key,rowKeys,range),togglePage:()=>selection.togglePage(rowKeys)} : undefined}/>
      : <div className="mt-row-body mt-unavailable">{unknown?"Previous Data session ended.":s.needsRead && !s.readError?"Reading rows…":"Rows withdrawn."}</div>}
    {useBatch ? <TableDataPager page={s.page} positionUnknown={s.rowStart==null && !s.fromEnd} rowCount={s.rows.length} pageSize={s.query.limit}
      disabled={locked || !readable || !!inline || batchConflict || pendingBatch} pageSizeDisabled={!!stagedCount}
      rowStart={s.rowStart} total={s.rowCount} count={countRows} counting={!!counting}
      cancelCount={counting ? ()=>void sqliteTable.page(versioned,{cancel_count:counting}).catch(reason=>setError(tableError(reason))) : undefined}
      first={()=>turn("first")} seek={offset=>turn({seek:offset})} seekLimit={4_294_967_295}
      last={()=>turn("last")} fromEnd={s.fromEnd} estimate={s.estimate} slow={slowRead.slow} goToKey={goToKey}
      canPrevious={s.hasPrevious} canNext={s.hasNext} previous={()=>turn("previous")} next={()=>turn("next")} onPageSize={resizePage}>
      {s.query.order.length ? "Custom sort" : !keys ? <BestEffortPaging/> : null}
    </TableDataPager> : <div className="mt-pager" role="group" aria-label="Row pages">
      {!keys && <BestEffortPaging/>}
      {readable && <span>Page {s.page} · {s.rows.length} {s.rows.length===1?"row":"rows"}</span>}
      <button className="icon-button prev" aria-label="Previous row page" disabled={locked || !readable || conflict || !s.hasPrevious} onClick={()=>turn("previous")}><Icon name="chevron"/></button>
      <button className="icon-button" aria-label="Next row page" disabled={locked || !readable || conflict || !s.hasNext} onClick={()=>turn("next")}><Icon name="chevron"/></button>
    </div>}
    {useBatch ? (!!stagedCount || receipt?.state==="commit_unknown") && <div className="mt-tools" aria-label="Change actions">
      <button className="sc-button primary" onClick={review} disabled={locked && !history || !!inline || pendingBatch}>
        {unknown?"View unknown outcome":batchConflict?"Compare row":"Review changes"}</button>
      {!unknown && <button className="text-action" disabled={locked || !!inline}
        onClick={()=>void grid({kind:"discard",changeId:null},()=>setBatchSubmitted(""))}>Discard {stagedCount===1?"change":"changes"}</button>}
    </div> : <section className="mt-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>{unknown?"Unconfirmed change":"Staged changes"}</h2><span>{d&&visibleReceipt?1:0}</span>
      <button className="sc-button primary" disabled={locked && !history || !d || !!noRead && !unknown || consumed && !r} onClick={review}>
        {unknown?(r?.verification?"View verification":"View unknown outcome"):conflict?"Compare row":"Review change"}</button></header>
      {d && visibleReceipt ? <div className="mt-draft"><div><strong>{catalogText(s.columns[d.column].name).text}</strong><small>{rowIdentity(s,d.row)}</small></div>
        <div className="mt-change">{cellText(d.row[d.column],true)} → <b>{d.integer}</b></div>
        {!unknown && !conflict && <div className="mt-actions"><button className="text-action" disabled={locked} onClick={()=>resolve("discard")}>Discard</button></div>}</div>:
        <p>{visibleReceipt?"No staged changes.":"Staged values unavailable."}</p>}</section>}
    {sheet && shown && visibleReceipt && <SqliteTableSheet key={sheet.kind} s={s} fileName={fileName} sheet={sheet} busy={working} canVerify={available && !sessionEnded && !stale}
      close={()=>{if(!gate.current)setSheet(null);}} stage={stage} apply={apply} discard={()=>resolve("discard")} rebase={()=>resolve("rebase")} verify={verify}
      closeTab={()=>{setSheet(null);closeTab();}}/>}
    {shown && gridDialog==="columns" && <TableColumnChooser options={s.columnOptions}
      current={s.columns.map(c=>c.name)} required={s.keyColumns.map(i=>s.columns[i].name)}
      limit={s.columnLimit} busy={working} problem={error} close={()=>{if(!working)setGridDialog(null);}}
      apply={columns=>void grid({kind:"columns",columns,query:projectedTableQuery(s.query,s.columns.map(c=>c.name),columns)},
        ()=>{setGridDialog(null);selection.clear();select({row:0,column:0});})}/>}
    {gridQuery.dialog}
    {shown && gridDialog==="insert" && <SqliteInsertDialog snapshot={s} busy={working} problem={error}
      close={()=>{if(!working)setGridDialog(null);}} save={reviewInsert}/>}
    {shown && gridDialog==="batch" && <SqliteBatchDialog snapshot={s} fileName={fileName} busy={working}
      close={()=>{if(!working)setGridDialog(null);}}
      apply={()=>{if(s.batchReview)void grid({kind:"apply",reviewId:s.batchReview.id},result=>{
        if(result.batchReceipt?.state!=="conflict" && result.batchReceipt?.state!=="commit_unknown")setGridDialog(null);
      });}}
      verify={()=>{if(receipt && available)void grid({kind:"verify",reviewId:receipt.reviewId});}}
      discard={changeId=>void grid({kind:"discard",changeId},()=>setGridDialog(null))}/>}
  </section>;
}
