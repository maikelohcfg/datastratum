import { useDocumentTabId, useLocalFileName } from "./workspace-documents";
import {useEffect, useLayoutEffect, useMemo, useRef, useState} from "react";
import type {DuckdbDataCommand, DuckdbDataDirection, DuckdbDataPage, DuckdbSourceReceipt, TableEditRequest, Value} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {sourceProblem} from "./duckdb-source-native";
import {gridValueKind,indexGridRows,useGridSelection} from "./grid-edit-controls";
import {BestEffortPaging,useGridQuery} from "./grid-query-form";
import {readTablePageSize,rememberTablePageSize,useGridColumnOrder} from "./grid-column-order";
import {Icon} from "./icons";
import {localFilterValue} from "./local-grid-query";
import {invoke,useOnScreen} from "./native";
import {sqlValueText} from "./sql-result-grid";
import {TableDialog} from "./table-forms";
import {projectedTableQuery,TableColumnChooser} from "./table-column-chooser";
import {SqliteBatchDialog,SqliteInsertDialog} from "./sqlite-grid-edit";
import {postgresInput,textLabel} from "./table-values";
import {TableRowGrid, type Position} from "./table-row-grid";
import {TableCellEditor,TableDataPager,type SlowRead} from "./table-data-controls";
import "./table-workspace.css";
import "./mysql-table.css";
import "./sqlite-table.css";

export function duckdbDataCommand(sessionId: string, dataId: string, command: DuckdbDataCommand, workspace?: string | null) {
  return invoke<DuckdbDataPage | null>("duckdb_source_data", {sessionId, dataId, command}, {workspace});
}

/** A read or count shows Keep waiting and Cancel after this long. */
export const DUCKDB_READ_BUDGET_MS = 5000;

/** The typed key for one key column, or for a composite key its comma-separated parts. DuckDB parses each part. */
/** One value per key column. Text parts keep their spaces; other types drop the space around the commas. */
export function duckdbKeyValues(text:string, types:string[]):Value[]|null {
  const parts=types.length;
  const isText=(type:string)=>/^(VARCHAR|TEXT|STRING|CHAR|BPCHAR)\b/i.test(type);
  const values = parts===1 ? [text] : text.split(",").map((part,i)=>types[i]!==undefined && isText(types[i]) ? part : part.trim());
  return values.length===parts && values.every(part=>part.length>0 && part.length<=1024) ? values.map(value=>({kind:"text",value})) : null;
}

export function checkedDuckdbData(page: DuckdbDataPage|null, sessionId:string, dataId:string, tableId:string|null) {
  if(!page || page.sessionId!==sessionId || page.dataId!==dataId || page.tableId!==tableId ||
    !Number.isSafeInteger(page.version) || page.version<1 || !Number.isSafeInteger(page.page) || page.page<1 ||
    !Array.isArray(page.rows) || !Array.isArray(page.columns) || !page.columns.length ||
    page.rows.length>1000 || page.rows.some(row=>!Array.isArray(row) || row.length!==page.columns.length) ||
    !Array.isArray(page.rowIds) || page.rowIds.length!==page.rows.length || page.rowIds.some(id=>!id) ||
    new Set(page.rowIds).size!==page.rowIds.length || page.columns.some((column,i)=>column.number!==i) ||
    !Array.isArray(page.keyColumns) || page.keyColumns.some(i=>!Number.isInteger(i) || i<0 || i>=page.columns.length) ||
    new Set(page.keyColumns).size!==page.keyColumns.length || !Array.isArray(page.batch?.changes) ||
    typeof page.fromEnd!=="boolean" || typeof page.keyedPaging!=="boolean" ||
    page.estimate!=null && !/^\d+$/.test(page.estimate) ||
    page.batchReview && (page.batchReview.tabId!==dataId || page.batchReview.version!==page.batch.version)){
    throw new Error("Could not confirm the native Table Data page.");
  }
  return page;
}

export function DuckdbTableData({initial, receipt, name, schema, visible, available, check, update, editState, revealInExplorer}:{
  initial:DuckdbDataPage; receipt:DuckdbSourceReceipt; name:string; schema?:string; visible:boolean; available:boolean; check:()=>void;
  update:(page:DuckdbDataPage)=>void; editState:(id:string,atRisk:boolean,working:boolean)=>void; revealInExplorer?:()=>void;
}) {
  const documentTabId = useDocumentTabId();
  const [page,setPage]=useState(initial),[position,setPosition]=useState<Position>({row:0,column:0});
  const [pending,setPending]=useState(false),[problem,setProblem]=useState(""),[uncertain,setUncertain]=useState(false);
  const [reading,setReading]=useState<{token:string;startedAt:number;label:string}|null>(null);
  const [slowAfter,setSlowAfter]=useState(DUCKDB_READ_BUDGET_MS),[clock,setClock]=useState(()=>Date.now());
  const readingToken=useRef<string|null>(null), cancelled=useRef<string|null>(null);
  const counting=reading?.label==="Counting rows" ? reading.token : null;
  const [modal,setModal]=useState<"inspect"|"insert"|"batch"|"columns"|null>(null);
  const [inline,setInline]=useState<{point:Position;rowId:string;version:number;text:string;isNull:boolean}|null>(null);
  const [submitted,setSubmitted]=useState("");
  const shown=useOnScreen() && visible;
  const activation=useRef(0),isVisible=useRef(shown && available);isVisible.current=shown && available;
  const selection=useGridSelection();
  const alive=useRef(true), busy=useRef(false), root=useRef<HTMLElement>(null);
  useLayoutEffect(()=>{alive.current=true;return ()=>{alive.current=false;
    // A read still running when the tab closes is cancelled on the server.
    if(readingToken.current)void duckdbDataCommand(initial.sessionId,initial.dataId,{kind:"cancel",token:readingToken.current}).catch(()=>{});};},[]);
  useEffect(()=>{
    if(!reading)return;
    setClock(Date.now());
    const timer=setInterval(()=>setClock(Date.now()),500);
    return ()=>clearInterval(timer);
  },[reading]);
  useLayoutEffect(()=>{activation.current++;if(!shown || !available)setModal(null);},[shown,available]);
  useLayoutEffect(()=>{editState(page.dataId,!!inline || modal==="insert" || uncertain,pending);},[editState,page.dataId,inline,modal,uncertain,pending]);
  const {query, columns, rows, keyColumns, batch, batchReceipt}=page;
  const gridSource=JSON.stringify(["duckdb",receipt.kind,receipt.path,receipt.databaseName,schema??"",name]), restoredPageSize=useRef(false);
  const columnsOrder=useGridColumnOrder(gridSource,
    columns.map(column=>column.name),!shown || !!inline,keyColumns);
  const point={row:Math.min(position.row,Math.max(0,rows.length-1)),column:Math.min(position.column,columns.length-1)};
  const {keys,stagedRows}=useMemo(()=>{
    const index=indexGridRows(rows,batch.changes,row=>keyColumns.length ? JSON.stringify(keyColumns.map(i=>row[i])) : null);
    return {keys:index.keys.map((key,i)=>key ?? page.page+"-"+i),stagedRows:index.staged};
  },[rows,keyColumns,batch.changes,page.page]);
  const unknown=batchReceipt?.state==="commit_unknown",conflict=batchReceipt?.state==="conflict";
  const awaitingReceipt=!!submitted && !batchReceipt && page.batchReview?.id===submitted;
  const isOpen = available && !uncertain && !unknown;
  const canWrite=isOpen && page.canWrite && !pending && !conflict && !awaitingReceipt;
  const selectedRows=useMemo(()=>keys.flatMap((key,i)=>selection.selected.has(key)?[i]:[]),[keys,selection.selected]);
  const editingColumns=columns.map(c=>({name:c.name,declaredType:c.nativeType,editable:c.updatable,nullable:c.nullable,
    hasDefault:c.hasDefault,insertable:c.insertable}));
  const fileName=useLocalFileName(receipt.name);
  const portableSnapshot={dataId:page.dataId, objectName:name, columns:editingColumns, keyColumns, batch,
    batchReceipt,batchReview:page.batchReview,batchVerification:page.batchVerification};

  const send=(command:DuckdbDataCommand)=>duckdbDataCommand(page.sessionId,page.dataId,command)
    .then(response=>checkedDuckdbData(response,page.sessionId,page.dataId,page.tableId));
  async function run(command: DuckdbDataCommand, after?:(result:DuckdbDataPage)=>void,
    transaction?:()=>Promise<DuckdbDataPage>) {
    if(busy.current || !isVisible.current)return;
    const count=command.kind==="page" && command.direction==="count";
    const token=command.kind==="page" || command.kind==="query" || command.kind==="columns" || command.kind==="open" ? command.token : undefined;
    const issued=activation.current;
    busy.current=true;setPending(true);setProblem("");
    if(token){
      readingToken.current=token;cancelled.current=null;
      setReading({token,startedAt:Date.now(),label:count?"Counting rows":"Reading rows"});setSlowAfter(DUCKDB_READ_BUDGET_MS);
    }
    try {
      const response=await (transaction?.() ?? send(command));
      if(!alive.current)return;
      if(response.version<page.version)throw new Error("An earlier native page was returned.");
      setPage(response);update(response);setUncertain(false);
      // Only a read the cancel stopped keeps the previous page; a read that finished first shows its page.
      if(token && cancelled.current===token && response.stopped){
        setProblem(count?"The count was cancelled.":"The read was cancelled. The previous page is still shown.");
        return;
      }
      if(command.kind==="query" || command.kind==="columns" || command.kind==="open" || command.kind==="page" && !count && !keyColumns.length)selection.clear();
      if(!count && ["query","open","page"].includes(command.kind))setPosition(point=>({...point,row:0}));
      if(isVisible.current && issued===activation.current)after?.(response);
    } catch(cause) {
      if(!alive.current)return;
      const reason=sourceProblem(cause,receipt.kind);
      setProblem(cause instanceof Error?cause.message:[reason.message,reason.nativeType].filter(Boolean).join(" · "));
      if(command.kind==="apply" || cause instanceof Error || ["stale","missing","replaced","protected"].includes(reason.kind) || !count && reason.kind==="unavailable"){
        setUncertain(true);
        if(["missing","replaced","protected"].includes(reason.kind))check();
      }
    } finally {
      if(alive.current)setPending(false);
      busy.current=false;
      if(token && readingToken.current===token){
        readingToken.current=null;
        if(alive.current)setReading(null);
      }
    }
  }

  function turn(direction:DuckdbDataDirection) {
    if(inline || awaitingReceipt || direction==="next"&&!page.hasNext || direction==="previous"&&!page.hasPrevious)return;
    void run({kind:"page",version:page.version,direction,token:crypto.randomUUID()});
  }
  function countRows() {
    if(busy.current || !isVisible.current)return;
    void run({kind:"page",version:page.version,direction:"count",token:crypto.randomUUID()});
  }
  function cancelRead(token:string) {
    cancelled.current=token;
    void duckdbDataCommand(page.sessionId,page.dataId,{kind:"cancel",token})
      .catch(cause=>setProblem(sourceProblem(cause,receipt.kind).message));
  }
  function goToKey(text:string) {
    const values=duckdbKeyValues(text,keyColumns.map(i=>columns[i].nativeType));
    if(!values){setProblem(keyColumns.length>1?"Enter one value per key column, separated by commas.":"Enter a key value.");return;}
    turn({key:values});
  }
  const slow:SlowRead|null=reading && clock-reading.startedAt>=slowAfter ? {startedAt:reading.startedAt,label:reading.label,
    keepWaiting:()=>setSlowAfter(Date.now()-reading.startedAt+DUCKDB_READ_BUDGET_MS),cancel:()=>cancelRead(reading.token)} : null;
  const display=(row:number,column:number,full=false)=>sqlValueText(rows[row][column],full,false);
  function canEdit(p:Position) {
    return canWrite && !batch.changes.length && !!rows[p.row] && !!columns[p.column]?.updatable;
  }
  function edit(p:Position) {
    if(inline || !canEdit(p))return;
    const original=rows[p.row][p.column];
    setPosition(p);setProblem("");
    setInline({point:p,rowId:page.rowIds[p.row],version:page.version,text:postgresInput(original)??"",isNull:original.kind==="null"});
  }
  function stage(changes:TableEditRequest[],after?:()=>void) {
    if(canWrite && !inline)void run({kind:"stage",version:page.version,changes},after);
  }
  function reviewInsert(change: TableEditRequest) {
    if (!canWrite || inline || change.kind !== "insert") return;
    const opened = activation.current;
    const command: DuckdbDataCommand = {kind: "stage", version: page.version, changes: [change]};
    void run(command, result => { if (result.batchReview) setModal("batch"); }, async () => {
      const staged = await send(command);
      if (staged.version !== page.version + 1 || staged.batch.version !== batch.version + 1 || staged.batchReview ||
          !staged.batch.changes.some(item => item.id === change.changeId && item.action === "insert"))
        throw new Error("The returned draft does not match this insert. Check staged changes.");
      if (!alive.current) return staged;
      setPage(staged); update(staged);
      if (opened !== activation.current || !isVisible.current) return staged;
      setModal(null);
      const reviewed = await send({kind: "review", version: staged.version});
      if (reviewed.version !== staged.version + 1 || reviewed.batchReview?.tabId !== page.dataId ||
          reviewed.batchReview.version !== staged.batch.version ||
          !reviewed.batchReview.statements.some(statement => statement.changeId === change.changeId))
        throw new Error("The returned review no longer matches this table draft.");
      return reviewed;
    });
  }
  function focus(p:Position) {
    setInline(null);setPosition(p);
    requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>(`[data-cell="${p.row}-${p.column}"],[data-field="${p.column}"]`)??[])]
      .find(el=>el.getClientRects().length)?.focus());
  }
  const editingColumn=inline && columns[inline.point.column];
  const original=inline && rows[inline.point.row]?.[inline.point.column];
  const proposed=inline?.isNull ? null : inline?.text ?? "";
  const canSave=!!inline && inline.version===page.version && canEdit(inline.point) &&
    proposed!==(original ? postgresInput(original) : undefined) &&
    (proposed===null || new TextEncoder().encode(proposed).length<=8192);
  function saveCell() {
    if(!inline || !canSave || !isVisible.current || !document.hasFocus() || busy.current)return;
    const {row,column}=inline.point;
    if(inline.rowId!==page.rowIds[row])return;
    const opened=activation.current;
    const stillHere=()=>alive.current && isVisible.current && activation.current===opened && document.visibilityState==="visible" && document.hasFocus();
    const matching=(result:DuckdbDataPage)=>{
      const change=result.batch.changes[0];
      if(result.batchReceipt || result.batch.changes.length!==1 || change.action!=="update" ||
        JSON.stringify(change.original)!==JSON.stringify(rows[row]) || change.fields.length!==1 ||
        change.fields[0].column!==column || change.fields[0].value!==proposed)
        throw new Error("The native change did not match this cell.");
      return change;
    };
    const command:DuckdbDataCommand={kind:"stage",version:page.version,changes:[
      {kind:"update",rowId:inline.rowId,fields:[{column,value:proposed}]},
    ]};
    void run(command,result=>{
      focus({row,column});
      if(["conflict","commit_unknown"].includes(result.batchReceipt?.state??""))setModal("batch");
    },async()=>{
      const staged=await send(command);
      if(staged.version!==page.version+1 || staged.batch.version!==batch.version+1 || staged.batchReview)
        throw new Error("The native cell edit revision could not be confirmed.");
      if(!alive.current)return staged;
      setPage(staged);update(staged);
      const change=matching(staged);
      setInline(null);
      if(!stillHere())return staged;
      const reviewed=await send({kind:"review",version:staged.version});
      const review=reviewed.batchReview;
      if(!review || reviewed.version!==staged.version+1 || review.version!==staged.batch.version ||
        review.statements.length!==1 || review.statements[0].changeId!==change.id || matching(reviewed).id!==change.id)
        throw new Error("The reviewed change did not match this cell.");
      if(!alive.current)return reviewed;
      setPage(reviewed);update(reviewed);
      if(!stillHere())return reviewed;
      setSubmitted(review.id);
      try{
        const result=await send({kind:"apply",reviewId:review.id});
        if(result.batchReceipt?.reviewId!==review.id || result.version<=reviewed.version)
          throw new Error("The native reply did not confirm this cell save.");
        return result;
      }catch{
        throw new Error("The save reply is unconfirmed. Check table state.");
      }
    });
  }
  function resizePage(limit:number){
    if(!isOpen || pending || inline || batch.changes.length || awaitingReceipt)return;
    const key=keyColumns.length ? keys[point.row] : undefined;
    void run({kind:"query",version:page.version,query:{...query,limit},token:crypto.randomUUID()},result=>{
      if(result.query.limit===limit)rememberTablePageSize(gridSource,limit);
      const row=key ? result.rows.findIndex(candidate=>JSON.stringify(result.keyColumns.map(index=>candidate[index]))===key) : -1;
      setPosition({...point,row:Math.max(0,row)});
    });
  }
  useEffect(()=>{
    if(!shown || !isOpen || pending || inline || batch.changes.length || awaitingReceipt || busy.current || restoredPageSize.current)return;
    restoredPageSize.current=true;
    const limit=readTablePageSize(gridSource);
    if(limit!==query.limit)resizePage(limit);
  });
  function review() {
    if(inline || awaitingReceipt)return;
    if(unknown || conflict){setModal("batch");return;}
    if(canWrite)void run({kind:"review",version:page.version},()=>setModal("batch"));
  }
  const gridQuery=useGridQuery({maxFilters:8, columns:columns.map(c=>({...c, name:catalogText(c.name).text,
    contains:c.nativeType==="VARCHAR",between:c.comparable && !["BLOB","BOOLEAN"].includes(c.nativeType)})),
    keyColumns, query, active:shown && isOpen, disabled:pending || !!inline || awaitingReceipt,
    parseValue:(column,text)=>localFilterValue(column,text),
    submit:next=>{void run({kind:"query",version:page.version,query:next,token:crypto.randomUUID()});},
  });
  const readOnlyReason=receipt.kind==="parquet"?"Parquet files are read-only in Table Data."
    : !keyColumns.length?"A supported primary key could not be verified. Row changes are disabled."
    : !receipt.writable?"The DuckDB file was opened read-only."
    : page.columnOptions?.length>columns.length?"Editing requires all table columns. This column selection is read-only."
    :"Editing requires supported stored columns.";
  return <section className="mt-workspace st-workspace duck-data-workspace" role="tabpanel" ref={root}
    hidden={!visible} aria-labelledby={documentTabId("duck-data-tab-"+page.dataId)} id={"duck-data-"+page.dataId}>
    <div className="sc-target"><Icon name="database"/><strong>{catalogText(fileName).text}</strong>
      {schema && <><span>/</span><code>{catalogText(schema).text}</code></>}<small>{page.canWrite?"Read and write":"Read only"}</small>
    </div>
    <header className="mt-heading"><div><small>{receipt.kind==="database"?"DuckDB · Table":"Parquet · File"}</small><h1>{catalogText(name).text}</h1></div>
      {!!keyColumns.length && <span><Icon name="key"/>Primary key · {keyColumns.map(i=>columns[i].name).join(", ")}</span>}</header>
    <div className="mt-tools">
      <button className="sc-button" disabled={!available || pending || unknown || !!inline && !uncertain} onClick={()=>uncertain || awaitingReceipt?void run({kind:"open",tableId:page.tableId,token:crypto.randomUUID()}):turn("refresh")}><Icon name="refresh"/>{uncertain || awaitingReceipt?"Check table state":"Refresh rows"}</button>
      <button className="sc-button" disabled={!isOpen || pending || !!inline || !rows.length} onClick={()=>setModal("inspect")}><Icon name="search"/>Inspect value</button>
      {page.columnOptions?.length>columns.length && <button className="sc-button" disabled={!isOpen || pending || !!inline || !!batch.changes.length}
        onClick={()=>{setProblem("");setModal("columns");}}><Icon name="columns"/>
        {page.columnOptions.length > columns.length ? "Columns ("+columns.length+" of "+page.columnOptions.length+")" : "Columns"}</button>}
      <button className="sc-button" disabled={!isOpen || pending || !!inline} onClick={()=>gridQuery.open("filter")}>Filter rows{query.filters.length?" ("+query.filters.length+")":""}</button>
      <button className="sc-button" disabled={!isOpen || pending || !!inline || !columns.some(column=>column.comparable)} onClick={()=>gridQuery.open("sort")}>Sort rows{query.order.length?" ("+query.order.length+")":""}</button>
      {revealInExplorer && <button className="sc-button" onClick={revealInExplorer}><Icon name="search"/>Reveal in Explorer</button>}
      {page.canWrite && <>
        <button className="sc-button" disabled={!canEdit(point) || !!inline} onClick={()=>edit(point)}><Icon name="edit"/>Edit cell</button>
        <button className="sc-button" disabled={!canWrite || !!inline} onClick={()=>{setProblem("");setModal("insert");}}><Icon name="plus"/>Insert row</button>
        <button className="sc-button" disabled={!canWrite || !rows.length || !!inline}
          onClick={()=>stage((selectedRows.length?selectedRows:[point.row]).map(row=>({kind:"delete",rowId:page.rowIds[row]})),selection.clear)}>
          Stage delete{selectedRows.length?" ("+selectedRows.length+")":""}</button>
      </>}
    </div>
    {(problem || pending || !available || page.limited || batchReceipt?.message || !page.canWrite) && <div className="mt-notice" role="status">
      {!available?"The selected source is unavailable.":problem || (pending?"Working on table data…":batchReceipt?.message ||
        <>{page.limited && "The page reached a capture limit. "}{!page.canWrite && readOnlyReason}</>)}</div>}
    {page.rowsUnread && !pending && <div className="mt-notice" role="status">
      {batchReceipt?.state==="committed"?"The save succeeded.":"The changes were discarded."} The rows could not be read again within 5 seconds.{" "}
      <button className="sc-button" disabled={!available} onClick={()=>turn("refresh")}>Refresh rows</button></div>}
    {gridQuery.chips}
    {shown && inline && editingColumn && <TableCellEditor
      field={catalogText(editingColumn.name).text} nativeType={editingColumn.nativeType} kind={gridValueKind(editingColumn.nativeType)}
      rowLabel={keyColumns.map(key=>columns[key].name+" = "+(rows[inline.point.row]?display(inline.point.row,key):"")).join(" · ")}
      value={inline.text} onChange={text=>setInline({...inline,text,isNull:false})} isNull={inline.isNull}
      onNullChange={editingColumn.nullable?isNull=>setInline({...inline,isNull}):undefined}
      canSave={canSave} busy={pending} error={problem}
      onSave={saveCell} onCancel={()=>{if(!busy.current)focus(inline.point);}}/>}
    {isOpen ? <TableRowGrid columns={columns.map(c=>({name:catalogText(c.name).text,declaration:c.nativeType,key:keyColumns.includes(c.number)}))}
      rowKeys={keys} label={(r,c)=>{
        const change=stagedRows[r],field=change?.fields.find(f=>f.column===c);
        return catalogText(columns[c].name).label+", row "+(r+1)+", "+columns[c].nativeType+" · "+display(r,c)+
          (change?.action==="delete" ? ", staged for deletion" : field ? ", staged "+textLabel(field.value) : "");
      }}
      rowName={r=>keyColumns.length ? keyColumns.map(i=>columns[i].name+" = "+display(r,i)).join(" · ") : "Row "+(r+1)}
      display={(r,c,full)=>{const change=stagedRows[r], field=change?.fields.find(f=>f.column===c);
        return field?<><del>{display(r,c,full)}</del><ins>{textLabel(field.value,full)}</ins></>:change?.action==="delete"?<del>{display(r,c,full)}</del>:display(r,c,full);}}
      position={point} select={setPosition} canEdit={page.canWrite?canEdit:undefined} editing={inline?.point}
      inspect={p=>{if(!inline){setPosition(p);setModal("inspect");}}} edit={edit} page={turn}
      interactions={{order:columnsOrder, query:gridQuery, revision:page.version, active:shown && !pending && !inline,
        copy:({row,column})=>{
          const edit=stagedRows[row]?.fields.find(field=>field.column===column);
          return edit ? edit.value ?? "SQL NULL" : postgresInput(rows[row][column]) ?? "SQL NULL";
        },
        cellActions:({row,column})=>gridQuery.filterCell(column,rows[row][column]),
        rowActions:row=>canWrite && !inline && stagedRows[row]?.action!=="delete" ? [{
          label:"Stage row deletion",run:()=>stage([{kind:"delete",rowId:page.rowIds[row]}],selection.clear),
        }] : []}}
      selection={page.canWrite ? {keys:selection.selected,rowKey:r=>keys[r],toggle:(key,range)=>selection.toggle(key,keys,range),togglePage:()=>selection.togglePage(keys)} : undefined}/>
      : <div className="mt-row-body mt-unavailable">Rows withdrawn.</div>}
    <TableDataPager page={page.rowStart == null && !page.fromEnd ? null : page.page} rowCount={rows.length} pageSize={query.limit} disabled={!isOpen || pending || !!inline || awaitingReceipt}
      pageSizeDisabled={!!batch.changes.length} canPrevious={page.hasPrevious} canNext={page.hasNext}
      rowStart={page.rowStart} total={page.rowCount} count={countRows} counting={!!counting}
      cancelCount={counting ? ()=>cancelRead(counting) : undefined} first={()=>turn("first")}
      seek={offset=>turn({seek:offset})} seekLimit={4_294_967_295}
      last={page.keyedPaging ? ()=>turn("last") : undefined} fromEnd={page.fromEnd} estimate={page.estimate}
      goToKey={page.keyedPaging && keyColumns.length ? {label:keyColumns.map(i=>catalogText(columns[i].name).text).join(", "),go:goToKey} : undefined}
      slow={slow} previous={()=>turn("previous")} next={()=>turn("next")} onPageSize={resizePage}>
      {query.order.length?"Custom sort":!page.keyedPaging?<BestEffortPaging/>:!keyColumns.length?<span title="Rows without a primary key are paged in DuckDB's row identifier order.">Row order</span>:null}
    </TableDataPager>
    {!!batch.changes.length && <div className="mt-tools" aria-label="Change actions">
      <button className="sc-button primary" disabled={!available || pending || !!inline || awaitingReceipt} onClick={review}>
        {unknown?"View unknown outcome":conflict?"Compare row":"Review changes"}</button>
      {!unknown && <button className="text-action" disabled={pending || !available || !!inline}
        onClick={()=>void run({kind:"discard",version:page.version,changeId:null},()=>setSubmitted(""))}>
        Discard {batch.changes.length===1?"change":"changes"}</button>}
    </div>}
    {shown && isOpen && modal==="columns" && <TableColumnChooser options={page.columnOptions}
      current={columns.map(c=>c.name)} required={keyColumns.map(i=>columns[i].name)} limit={page.columnLimit}
      busy={pending} problem={problem} close={()=>{if(!pending)setModal(null);}}
      apply={chosen=>void run({kind:"columns",version:page.version,columns:chosen,
        query:projectedTableQuery(query,columns.map(c=>c.name),chosen),token:crypto.randomUUID()},
        ()=>{setModal(null);setPosition({row:0,column:0});})}/>}
    {gridQuery.dialog}
    {shown && isOpen && modal==="inspect" && rows[point.row] && <TableDialog compact title="Inspect value"
      subtitle={catalogText(columns[point.column].name).text+" · "+columns[point.column].nativeType}
      close={()=>setModal(null)} footer={<button onClick={()=>setModal(null)}>Done</button>}>
      <pre className="td-code">{display(point.row,point.column,true)}</pre>
    </TableDialog>}
    {shown && modal==="insert" && <SqliteInsertDialog snapshot={portableSnapshot} engine="DuckDB" schema={schema} busy={pending} problem={problem}
      close={()=>{if(!pending)setModal(null);}} save={reviewInsert}/>}
    {shown && modal==="batch" && <SqliteBatchDialog snapshot={portableSnapshot} engine="DuckDB" schema={schema} fileName={fileName} busy={pending}
      close={()=>{if(!pending)setModal(null);}} apply={()=>{if(page.batchReview && !awaitingReceipt){setSubmitted(page.batchReview.id);void run({kind:"apply",reviewId:page.batchReview.id},result=>{
        if(!["conflict","commit_unknown"].includes(result.batchReceipt?.state ?? ""))setModal(null);
      });}}} verify={()=>{if(batchReceipt)void run({kind:"verify",reviewId:batchReceipt.reviewId});}}
      discard={changeId=>void run({kind:"discard",version:page.version,changeId},()=>setModal(null))}/>}
  </section>;
}
