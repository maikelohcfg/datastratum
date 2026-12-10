import {useEffect,useLayoutEffect,useRef,useState} from "react";
import type {SqliteGridCommand,SqliteTableDirection,SqliteTableResolution,SqliteTableSnapshot,TableEditRequest} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {Icon} from "./icons";
import {sqliteSessionChecks,useOnScreen} from "./native";
import {sqliteDiagnostic} from "./sqlite-editor-native";
import {rowIdentity,SqliteTableGrid} from "./sqlite-table-grid";
import {cellText,checkedData,isDraftRow,sameCell,sqliteTable,tableError} from "./sqlite-table-native";
import {SqliteTableSheet,type TableSheet} from "./sqlite-table-sheets";
import type {Position} from "./table-row-grid";
import {BestEffortPaging,useGridQuery} from "./grid-query-form";
import {nextGridCell,useGridColumnOrder} from "./grid-column-order";
import {postgresInput} from "./table-values";
import {useGridSelection,type GridEditDirection} from "./grid-edit-controls";
import {localFilterValue,sqliteEditKind} from "./local-grid-query";
import {SqliteBatchDialog,SqliteInlineEditor,SqliteInsertDialog,sqliteSelectionKey} from "./sqlite-grid-edit";
import {projectedTableQuery,TableColumnChooser} from "./table-column-chooser";
import {useDocumentTabId} from "./workspace-documents";
import "./table-workspace.css";
import "./mysql-table.css";
import "./sqlite-table.css";

type Props={initial:SqliteTableSnapshot;fileName:string;filePath?:string;revealInExplorer?:()=>void;visible:boolean;available:boolean;retired:boolean;
  update:(s:SqliteTableSnapshot,atRisk:boolean,busy:boolean)=>void;catalog:()=>void;connection:()=>void;closeTab:()=>void};
export default function SqliteTableWorkspace({initial,fileName,filePath,revealInExplorer,visible,available,retired,update,catalog,connection,closeTab}:Props) {
  const [s,setSnapshot]=useState(initial),[selected,select]=useState<Position>({row:0,column:0});
  const tabId=useDocumentTabId()("sqlite-data-tab-"+s.dataId);
  const [sheet,setSheet]=useState<TableSheet|null>(null),[working,setWorking]=useState(false);
  const [checking,setChecking]=useState(false);
  const [inline,setInline]=useState<Position|null>(null),[gridDialog,setGridDialog]=useState<"insert"|"batch"|"columns"|null>(null);
  const selection=useGridSelection();
  const [confirmed,setConfirmed]=useState(true),[error,setError]=useState(""),[submitted,setSubmitted]=useState("");
  const root=useRef<HTMLElement>(null),snapshot=useRef(s),alive=useRef(true),gate=useRef(false);
  const showing=useRef(visible),active=useRef(available),activation=useRef(0),checkAgain=useRef(false);
  active.current=available;showing.current=visible;snapshot.current=s;
  const owner={sessionId:initial.sessionId,dataId:initial.dataId},versioned={...owner,version:s.version};
  const d=s.draft,r=s.receipt,typed=!!s.batch,batch=s.batch,receipt=s.batchReceipt;
  const unknown=r?.state==="outcome_unknown" || receipt?.state==="commit_unknown",conflict=r?.state==="conflict";
  const locked=!available || working || !confirmed,readable=available && confirmed && !checking && !s.readError && !unknown;
  const history=retired && unknown;
  const consumed=!!submitted && submitted===d?.reviewId;
  const position={row:Math.min(selected.row,Math.max(0,s.rows.length-1)),column:Math.min(selected.column,Math.max(0,s.columns.length-1))};
  const columnsOrder=useGridColumnOrder(JSON.stringify(["sqlite",filePath ?? fileName,"main",s.objectName]),
    s.columns.map(column=>column.name),!visible || !!inline);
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
    activation.current++;setSheet(null);setInline(null);setGridDialog(null);
    if(visible && available){setConfirmed(false);check();}
    else setConfirmed(false);
    sqliteSessionChecks.addEventListener("check",check);
    return ()=>{sqliteSessionChecks.removeEventListener("check",check);};
  },[visible,available]);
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
  function inspect(p:Position){if(readable && !locked && s.rows[p.row]){select(p);setSheet({kind:"inspect",position:p});}}
  const rowKeys=s.rows.map(record=>sqliteSelectionKey(s,record.values) ?? record.rowId);
  const selectedRows=s.rows.filter((_,i)=>selection.selected.has(rowKeys[i]));
  const batchConflict=receipt?.state==="conflict";
  const canChange=typed && readable && !locked && !s.readOnlyReason && !d && !batchConflict;
  function canInline(p:Position) {
    const record=s.rows[p.row],value=record?.values[p.column];
    const staged=batch?.changes.find(c=>c.original && record && sqliteSelectionKey(s,c.original)===rowKeys[p.row]);
    return canChange && !!value && value.kind!=="native_binary" && !record.readOnlyReason &&
      !!s.columns[p.column]?.editable && staged?.action!=="delete" &&
      (!staged?.original || staged.original.every((v,i)=>sameCell(v,record.values[i])));
  }
  function edit(p:Position){if(typed){if(canInline(p)){select(p);setInline(p);setError("");}}
    else if(!locked && !editReason(p)){select(p);setSheet({kind:"edit",position:p});}}
  function grid(command:SqliteGridCommand,after?:(v:SqliteTableSnapshot)=>void) {
    return request(()=>sqliteTable.grid(versioned,command),after,command.kind!=="apply" && command.kind!=="verify");
  }
  function stageGrid(changes:TableEditRequest[],after?:()=>void){
    if(canChange)void grid({kind:"stage",changes},after);
  }
  function focusCell(p:Position) {
    setInline(null);select(p);
    requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>(`[data-cell="${p.row}-${p.column}"],[data-field="${p.column}"]`)??[])]
      .find(el=>el.getClientRects().length)?.focus());
  }
  function moveInline(p:Position,movement:GridEditDirection){
    focusCell(nextGridCell(columnsOrder.order,s.rows.length,p,movement));
  }
  function renderInline(row:number,column:number){
    if(inline?.row!==row || inline.column!==column)return;
    const record=s.rows[row],original=record?.values[column];
    if(!original)return;
    const field=batch?.changes.find(c=>c.original && sqliteSelectionKey(s,c.original)===rowKeys[row])?.fields.find(f=>f.column===column);
    return <SqliteInlineEditor key={record.rowId+"-"+column} column={s.columns[column]} original={original}
      staged={field?.value} busy={working} cancel={()=>focusCell(inline)} unchanged={direction=>moveInline(inline,direction)}
      stage={(value,movement)=>stageGrid([{kind:"update",rowId:record.rowId,fields:[{column,value}]}],()=>moveInline(inline,movement))}/>;
  }
  function stage(integer:string){
    if(locked || sheet?.kind!=="edit" || editReason(sheet.position))return;
    const {row,column}=sheet.position;
    void request(()=>sqliteTable.stage(versioned,s.rows[row].rowId,column,integer),()=>{setSubmitted("");setSheet(null);});
  }
  function review(){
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
  function turn(direction:SqliteTableDirection,keyboard=false){
    if(locked || unknown || conflict || inline || direction!=="refresh" && (!readable || !(direction==="next"?s.hasNext:s.hasPrevious)))return;
    void request(()=>sqliteTable.page(versioned,direction),()=>{
      select(prev=>({...prev,row:0}));
      if(keyboard)requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>('[role=gridcell][tabindex="0"],.mt-field[aria-pressed=true]')??[])].find(el=>el.getClientRects().length)?.focus());
    });
  }
  const onScreen=useOnScreen();
  useEffect(()=>{
    if(!visible || !onScreen)return;
    function shortcut(e:KeyboardEvent){
      if(e.defaultPrevented || e.repeat || document.querySelector("dialog[open]"))return;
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
    columns:s.columns.map((c,i)=>({number:i,name:catalogText(c.name).text,nativeType:c.declaredType || "TEXT",
      comparable:true,contains:sqliteEditKind(c.declaredType,null)==="text" && c.declaredType.toUpperCase()!=="BLOB",
      between:!["BLOB","BOOLEAN"].includes(c.declaredType.toUpperCase()),kind:sqliteEditKind(c.declaredType,null)})),
    keyColumns:s.keyColumns, query:useBatch?s.query:undefined, active:visible && readable, disabled:locked || !!inline,
    parseValue:(c,value)=>localFilterValue(c,value,true),
    submit:query=>{void grid({kind:"query",query},()=>{selection.clear();select(prev=>({...prev,row:0}));});},
  });
  const stagedCount=batch?.changes.length ?? 0;
  const deleting=selectedRows.length ? selectedRows : row ? [row] : [];
  return <section className="mt-workspace st-workspace" role="tabpanel" ref={root} hidden={!visible} aria-labelledby={tabId} id={"sqlite-data-"+s.dataId}>
    <div className="sc-target"><Icon name="database"/><strong>{catalogText(fileName).text}</strong><span>/</span><code>main</code>
      <small>{s.access==="read_only"?"Read only":"Read and write"}</small></div>
    <header className="mt-heading"><div><small>SQLite · {s.objectKind==="view"?"View":"Table"}</small><h1>{catalogText(s.objectName).text}</h1></div>
      <span><Icon name="key"/>{keys?"Primary key · "+keys:"No supported declared key"}</span></header>
    <div className="mt-tools"><button className="sc-button" disabled={locked || unknown || conflict || stale || sessionEnded || !!inline} onClick={()=>turn("refresh")}><Icon name="refresh"/>Refresh rows</button>
      <button className="sc-button" disabled={locked || !readable || !row} onClick={()=>inspect(position)}><Icon name="search"/>Inspect value</button>
      {useBatch ? <>
        {!!s.columnOptions?.length && <button className="sc-button" disabled={locked || !readable || !!inline || !!stagedCount || !!d}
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
    {(issue || !confirmed || checking) && <div className="mt-notice" role="status">{visibleReceipt && noRead && r && <strong>{r.message}</strong>}{issue || "Checking table state…"}
      {visibleReceipt && !noRead && r?.code!=null && <code>{sqliteDiagnostic(r.code)}</code>}
      {sessionEnded || !available ? <button className="text-action" onClick={connection}>Open connection receipt</button>
       : stale ? <button className="text-action" onClick={catalog}>Return to catalog</button>
       : error && <button className="text-action" disabled={working} onClick={check}>Check change status</button>}</div>}
    {gridQuery.chips}
    {readable ? <SqliteTableGrid snapshot={s} position={position} select={select} inspect={inspect} edit={edit} page={dir=>turn(dir,true)}
      canEdit={useBatch && !s.readOnlyReason ? canInline : undefined} inlineEditor={useBatch ? renderInline : undefined}
      interactions={{order:columnsOrder, query:gridQuery, revision:s.version, active:visible && !locked && !inline,
        copy:({row,column})=>{
          const record=s.rows[row],value=record.values[column];
          const field=batch?.changes.find(change=>change.original && sqliteSelectionKey(s,change.original)===rowKeys[row])?.fields.find(field=>field.column===column);
          if(field)return field.value ?? "SQL NULL";
          return value ? postgresInput(value) ?? "SQL NULL" : null;
        },
        cellActions:({row,column})=>gridQuery.filterCell(column,s.rows[row].values[column]),
        rowActions:index=>{
          const record=s.rows[index];
          if(!canChange || !s.canDelete || !record || record.readOnlyReason ||
            batch?.changes.some(change=>change.action==="delete" && change.original && sqliteSelectionKey(s,change.original)===rowKeys[index]))return [];
          return [{label:"Stage row deletion",run:()=>stageGrid([{kind:"delete",rowId:record.rowId}],selection.clear)}];
        } }}
      selection={useBatch && s.keyColumns.length ? {keys:selection.selected,rowKey:i=>rowKeys[i],toggle:(key,range)=>selection.toggle(key,rowKeys,range),togglePage:()=>selection.togglePage(rowKeys)} : undefined}/>
      : <div className="mt-row-body mt-unavailable">{unknown?"Previous Data session ended.":"Rows withdrawn."}</div>}
    <div className="mt-pager" role="group" aria-label="Row pages"><span>{s.query?.order.length ? "Custom sort" : keys?"Order by "+keys:null}
      {!keys && <>{s.query?.order.length ? " · " : ""}<BestEffortPaging/></>}</span>
      {readable && <span>Page {s.page} · {s.rows.length} {s.rows.length===1?"row":"rows"}</span>}
      <button className="icon-button prev" aria-label="Previous row page" disabled={locked || !readable || conflict || !!inline || !s.hasPrevious} onClick={()=>turn("previous")}><Icon name="chevron"/></button>
      <button className="icon-button" aria-label="Next row page" disabled={locked || !readable || conflict || !!inline || !s.hasNext} onClick={()=>turn("next")}><Icon name="chevron"/></button></div>
    {useBatch ? <section className="mt-stage" aria-label="Staged changes">
      <header><Icon name="stack"/><h2>{unknown?"Unconfirmed transaction":"Staged changes"}</h2><span>{stagedCount}</span>
        <button className="sc-button primary" onClick={review} disabled={locked && !history || !stagedCount || !!inline}>
          {unknown?"View unknown outcome":batchConflict?"Compare row":"Review changes"}</button>
      </header>
      {!stagedCount && <p>No staged changes.</p>}
      {!!stagedCount && !unknown && <p><button className="text-action" disabled={locked} onClick={()=>void grid({kind:"discard",changeId:null})}>Discard all</button></p>}
      {batch.changes.map(change=><div className="mt-draft" key={change.id}>
        <div><strong>{change.action[0].toUpperCase()+change.action.slice(1)} row</strong>
          <small>{change.original?rowIdentity(s,change.original):"New row"}</small></div>
        <div className="mt-change">{change.fields.length ? change.fields.length+(change.fields.length===1?" field":" fields") : change.action==="insert"?"Database defaults":""}</div>
        {!unknown && <button className="text-action" disabled={locked} onClick={()=>void grid({kind:"discard",changeId:change.id})}>Discard</button>}
      </div>)}
    </section> : <section className="mt-stage" aria-label="Staged changes"><header><Icon name="stack"/><h2>{unknown?"Unconfirmed change":"Staged changes"}</h2><span>{d&&visibleReceipt?1:0}</span>
      <button className="sc-button primary" disabled={locked && !history || !d || !!noRead && !unknown || consumed && !r} onClick={review}>
        {unknown?(r?.verification?"View verification":"View unknown outcome"):conflict?"Compare row":"Review change"}</button></header>
      {d && visibleReceipt ? <div className="mt-draft"><div><strong>{catalogText(s.columns[d.column].name).text}</strong><small>{rowIdentity(s,d.row)}</small></div>
        <div className="mt-change">{cellText(d.row[d.column],true)} → <b>{d.integer}</b></div>
        {!unknown && !conflict && <div className="mt-actions"><button className="text-action" disabled={locked} onClick={()=>resolve("discard")}>Discard</button></div>}</div>:
        <p>{visibleReceipt?"No staged changes.":"Staged values unavailable."}</p>}</section>}
    {sheet && visible && visibleReceipt && <SqliteTableSheet key={sheet.kind} s={s} fileName={fileName} sheet={sheet} busy={working} canVerify={available && !sessionEnded && !stale}
      close={()=>{if(!gate.current)setSheet(null);}} stage={stage} apply={apply} discard={()=>resolve("discard")} rebase={()=>resolve("rebase")} verify={verify}
      closeTab={()=>{setSheet(null);closeTab();}}/>}
    {visible && gridDialog==="columns" && <TableColumnChooser options={s.columnOptions}
      current={s.columns.map(c=>c.name)} required={s.keyColumns.map(i=>s.columns[i].name)}
      limit={s.columnLimit} busy={working} problem={error} close={()=>{if(!working)setGridDialog(null);}}
      apply={columns=>void grid({kind:"columns",columns,query:projectedTableQuery(s.query,s.columns.map(c=>c.name),columns)},
        ()=>{setGridDialog(null);selection.clear();select({row:0,column:0});})}/>}
    {gridQuery.dialog}
    {visible && gridDialog==="insert" && <SqliteInsertDialog snapshot={s} busy={working} problem={error}
      close={()=>{if(!working)setGridDialog(null);}} save={change=>stageGrid([change],()=>setGridDialog(null))}/>}
    {visible && gridDialog==="batch" && <SqliteBatchDialog snapshot={s} fileName={fileName} busy={working}
      close={()=>{if(!working)setGridDialog(null);}}
      apply={()=>{if(s.batchReview)void grid({kind:"apply",reviewId:s.batchReview.id},result=>{
        if(result.batchReceipt?.state!=="conflict" && result.batchReceipt?.state!=="commit_unknown")setGridDialog(null);
      });}}
      verify={()=>{if(receipt && available)void grid({kind:"verify",reviewId:receipt.reviewId});}}
      discard={changeId=>void grid({kind:"discard",changeId},()=>setGridDialog(null))}/>}
  </section>;
}
