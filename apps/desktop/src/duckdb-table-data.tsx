import { useDocumentTabId } from "./workspace-documents";
import {useLayoutEffect, useRef, useState} from "react";
import type {DuckdbDataCommand, DuckdbDataPage, DuckdbSourceReceipt, SqliteTableDirection, TableEditRequest} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {sourceProblem} from "./duckdb-source-native";
import {useGridSelection,type GridEditDirection} from "./grid-edit-controls";
import {BestEffortPaging,useGridQuery} from "./grid-query-form";
import {nextGridCell,useGridColumnOrder} from "./grid-column-order";
import {Icon} from "./icons";
import {localFilterValue} from "./local-grid-query";
import {invoke} from "./native";
import {sqlValueText} from "./sql-result-grid";
import {TableDialog} from "./table-forms";
import {projectedTableQuery,TableColumnChooser} from "./table-column-chooser";
import {SqliteBatchDialog,SqliteInlineEditor,SqliteInsertDialog} from "./sqlite-grid-edit";
import {postgresInput,textLabel} from "./table-values";
import {TableRowGrid, type Position} from "./table-row-grid";
import "./table-workspace.css";
import "./mysql-table.css";
import "./sqlite-table.css";

export function duckdbDataCommand(sessionId: string, dataId: string, command: DuckdbDataCommand, workspace?: string | null) {
  return invoke<DuckdbDataPage | null>("duckdb_source_data", {sessionId, dataId, command}, {workspace});
}

export function checkedDuckdbData(page: DuckdbDataPage|null, sessionId:string, dataId:string, tableId:string|null) {
  if(!page || page.sessionId!==sessionId || page.dataId!==dataId || page.tableId!==tableId ||
    !Number.isSafeInteger(page.version) || page.version<1 || !Number.isSafeInteger(page.page) || page.page<1 ||
    !Array.isArray(page.rows) || !Array.isArray(page.columns) || !page.columns.length ||
    page.rows.length>200 || page.rows.some(row=>!Array.isArray(row) || row.length!==page.columns.length) ||
    !Array.isArray(page.rowIds) || page.rowIds.length!==page.rows.length || page.rowIds.some(id=>!id) ||
    new Set(page.rowIds).size!==page.rowIds.length || page.columns.some((column,i)=>column.number!==i) ||
    !Array.isArray(page.keyColumns) || page.keyColumns.some(i=>!Number.isInteger(i) || i<0 || i>=page.columns.length) ||
    new Set(page.keyColumns).size!==page.keyColumns.length || !Array.isArray(page.batch?.changes) ||
    page.batchReview && (page.batchReview.tabId!==dataId || page.batchReview.version!==page.batch.version)){
    throw new Error("Could not confirm the native Table Data page.");
  }
  return page;
}

export function DuckdbTableData({initial, receipt, name, schema, visible, available, check, update, revealInExplorer}:{
  initial:DuckdbDataPage; receipt:DuckdbSourceReceipt; name:string; schema?:string; visible:boolean; available:boolean; check:()=>void;
  update:(page:DuckdbDataPage)=>void; revealInExplorer?:()=>void;
}) {
  const documentTabId = useDocumentTabId();
  const [page,setPage]=useState(initial),[position,setPosition]=useState<Position>({row:0,column:0});
  const [pending,setPending]=useState(false),[problem,setProblem]=useState(""),[uncertain,setUncertain]=useState(false);
  const [modal,setModal]=useState<"inspect"|"insert"|"batch"|"columns"|null>(null);
  const [inline,setInline]=useState<Position|null>(null);
  const selection=useGridSelection();
  const alive=useRef(true), busy=useRef(false), root=useRef<HTMLElement>(null);
  useLayoutEffect(()=>{alive.current=true;return ()=>{alive.current=false;};},[]);
  useLayoutEffect(()=>{if(!visible || !available){setModal(null);setInline(null);}},[visible,available]);
  const {query, columns, rows, keyColumns, batch, batchReceipt}=page;
  const columnsOrder=useGridColumnOrder(JSON.stringify(["duckdb",receipt.kind,receipt.path,receipt.databaseName,schema ?? "",name]),
    columns.map(column=>column.name),!visible || !!inline);
  const point={row:Math.min(position.row,Math.max(0,rows.length-1)),column:Math.min(position.column,columns.length-1)};
  const keys=rows.map((row,index)=>keyColumns.length ? JSON.stringify(keyColumns.map(i=>row[i])) : page.page+"-"+index);
  const unknown=batchReceipt?.state==="commit_unknown",conflict=batchReceipt?.state==="conflict";
  const isOpen = available && !uncertain && !unknown;
  const canWrite=isOpen && page.canWrite && !pending && !conflict;
  const selectedRows=keys.flatMap((key,i)=>selection.selected.has(key)?[i]:[]);
  const editingColumns=columns.map(c=>({name:c.name,declaredType:c.nativeType,editable:c.updatable,nullable:c.nullable,
    hasDefault:c.hasDefault,insertable:c.insertable}));
  const portableSnapshot={dataId:page.dataId, objectName:name, columns:editingColumns, batch,
    batchReceipt,batchReview:page.batchReview,batchVerification:page.batchVerification};

  async function run(command: DuckdbDataCommand, keyboard=false, after?:(result:DuckdbDataPage)=>void) {
    if(busy.current || !available)return;
    busy.current=true;setPending(true);setProblem("");
    try {
      const response=checkedDuckdbData(await duckdbDataCommand(page.sessionId,page.dataId,command),
        page.sessionId,page.dataId,page.tableId);
      if(!alive.current)return;
      if(response.version<page.version)throw new Error("An earlier native page was returned.");
      setPage(response);update(response);setUncertain(false);
      if(command.kind==="query" || command.kind==="columns" || command.kind==="open" || command.kind==="page" && !keyColumns.length)selection.clear();
      if(["query","open","page"].includes(command.kind))setPosition(point=>({...point,row:0}));
      if(keyboard)requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>('[role="gridcell"][tabindex="0"],.mt-field[aria-pressed=true]')??[])]
        .find(element=>element.getClientRects().length)?.focus());
      after?.(response);
    } catch(cause) {
      if(!alive.current)return;
      const reason=sourceProblem(cause,receipt.kind);
      setProblem(cause instanceof Error?cause.message:[reason.message,reason.nativeType].filter(Boolean).join(" · "));
      if(cause instanceof Error || ["stale","missing","replaced","protected","unavailable"].includes(reason.kind)){
        setUncertain(true);
        if(["missing","replaced","protected"].includes(reason.kind))check();
      }
    } finally {
      if(alive.current)setPending(false);
      busy.current=false;
    }
  }

  function turn(direction:SqliteTableDirection, keyboard=false) {
    if(inline || direction==="next"&&!page.hasNext || direction==="previous"&&!page.hasPrevious)return;
    void run({kind:"page",version:page.version,direction},keyboard);
  }
  const display=(row:number,column:number,full=false)=>sqlValueText(rows[row][column],full,false);
  function captured(row:number) {
    return batch.changes.find(change=>change.original && JSON.stringify(keyColumns.map(i=>change.original![i]))===keys[row]);
  }
  function canEdit(p:Position) {
    const staged=captured(p.row);
    return canWrite && !!rows[p.row] && !!columns[p.column]?.updatable && staged?.action!=="delete" &&
      (!staged?.original || JSON.stringify(staged.original)===JSON.stringify(rows[p.row]));
  }
  function edit(p:Position) {
    if(canEdit(p)){setPosition(p);setInline(p);setProblem("");}
  }
  function stage(changes:TableEditRequest[],after?:()=>void) {
    if(canWrite)void run({kind:"stage",version:page.version,changes},false,after);
  }
  function focus(p:Position) {
    setInline(null);setPosition(p);
    requestAnimationFrame(()=>[...(root.current?.querySelectorAll<HTMLElement>(`[data-cell="${p.row}-${p.column}"],[data-field="${p.column}"]`)??[])]
      .find(el=>el.getClientRects().length)?.focus());
  }
  function move(p:Position,direction:GridEditDirection) {
    focus(nextGridCell(columnsOrder.order,rows.length,p,direction));
  }
  function renderInline(row:number,column:number) {
    if(inline?.row!==row || inline.column!==column || !rows[row])return;
    return <SqliteInlineEditor engine="DuckDB" column={editingColumns[column]} original={rows[row][column]}
      staged={captured(row)?.fields.find(field=>field.column===column)?.value} busy={pending}
      cancel={()=>focus(inline)} unchanged={direction=>move(inline,direction)}
      stage={(value,direction)=>stage([{kind:"update",rowId:page.rowIds[row],fields:[{column,value}]}],()=>move(inline,direction))}/>;
  }
  function review() {
    if(unknown || conflict){setModal("batch");return;}
    if(canWrite)void run({kind:"review",version:page.version},false,()=>setModal("batch"));
  }
  const gridQuery=useGridQuery({maxFilters:8, columns:columns.map(c=>({...c, name:catalogText(c.name).text,
    contains:c.nativeType==="VARCHAR",between:c.comparable && !["BLOB","BOOLEAN"].includes(c.nativeType)})),
    keyColumns, query, active:visible && isOpen, disabled:pending || !!inline,
    parseValue:(column,text)=>localFilterValue(column,text),
    submit:next=>{void run({kind:"query",version:page.version,query:next});},
  });
  const readOnlyReason=receipt.kind==="parquet"?"Parquet files are read-only in Table Data."
    : !keyColumns.length?"A supported primary key could not be verified. Row changes are disabled."
    : !receipt.writable?"The DuckDB file was opened read-only."
    : page.columnOptions?.length>columns.length?"Editing requires all table columns. This column selection is read-only."
    :"Editing requires supported stored columns.";
  return <section className="mt-workspace st-workspace duck-data-workspace" role="tabpanel" ref={root}
    hidden={!visible} aria-labelledby={documentTabId("duck-data-tab-"+page.dataId)} id={"duck-data-"+page.dataId}>
    <div className="sc-target"><Icon name="database"/><strong>{catalogText(receipt.name).text}</strong>
      {schema && <><span>/</span><code>{catalogText(schema).text}</code></>}<small>{page.canWrite?"Read and write":"Read only"}</small>
    </div>
    <header className="mt-heading"><div><small>{receipt.kind==="database"?"DuckDB · Table":"Parquet · File"}</small><h1>{catalogText(name).text}</h1></div>
      {!!keyColumns.length && <span><Icon name="key"/>Primary key · {keyColumns.map(i=>columns[i].name).join(", ")}</span>}</header>
    <div className="mt-tools">
      <button className="sc-button" disabled={!available || pending || unknown || !!inline} onClick={()=>uncertain?void run({kind:"open",tableId:page.tableId}):turn("refresh")}><Icon name="refresh"/>{uncertain?"Check table state":"Refresh rows"}</button>
      <button className="sc-button" disabled={!isOpen || pending || !rows.length} onClick={()=>setModal("inspect")}><Icon name="search"/>Inspect value</button>
      {!!page.columnOptions?.length && <button className="sc-button" disabled={!isOpen || pending || !!inline || !!batch.changes.length}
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
    {gridQuery.chips}
    {isOpen ? <TableRowGrid columns={columns.map(c=>({name:catalogText(c.name).text,declaration:c.nativeType,key:keyColumns.includes(c.number)}))}
      rowKeys={keys} label={(r,c)=>catalogText(columns[c].name).label+", row "+(r+1)+", "+columns[c].nativeType+" · "+display(r,c)}
      rowName={r=>keyColumns.length ? keyColumns.map(i=>columns[i].name+" = "+display(r,i)).join(" · ") : "Row "+(r+1)}
      display={(r,c,full)=>{const change=captured(r), field=change?.fields.find(f=>f.column===c);
        return field?<><del>{display(r,c,full)}</del><ins>{textLabel(field.value,full)}</ins></>:change?.action==="delete"?<del>{display(r,c,full)}</del>:display(r,c,full);}}
      position={point} select={setPosition} canEdit={page.canWrite?canEdit:undefined} inlineEditor={page.canWrite?renderInline:undefined}
      inspect={p=>{setPosition(p);setModal("inspect");}} edit={edit} page={direction=>turn(direction,true)}
      interactions={{order:columnsOrder, query:gridQuery, revision:page.version, active:visible && !pending && !inline,
        copy:({row,column})=>{
          const edit=captured(row)?.fields.find(field=>field.column===column);
          return edit ? edit.value ?? "SQL NULL" : postgresInput(rows[row][column]) ?? "SQL NULL";
        },
        cellActions:({row,column})=>gridQuery.filterCell(column,rows[row][column]),
        rowActions:row=>canWrite && !inline && captured(row)?.action!=="delete" ? [{
          label:"Stage row deletion",run:()=>stage([{kind:"delete",rowId:page.rowIds[row]}],selection.clear),
        }] : []}}
      selection={page.canWrite ? {keys:selection.selected,rowKey:r=>keys[r],toggle:(key,range)=>selection.toggle(key,keys,range),togglePage:()=>selection.togglePage(keys)} : undefined}/>
      : <div className="mt-row-body mt-unavailable">Rows withdrawn.</div>}
    <div className="mt-pager" role="group" aria-label="Row pages">
      <span>{query.order.length?"Custom sort":keyColumns.length?"Order by "+keyColumns.map(i=>columns[i].name).join(", "):null}
        {!keyColumns.length && <>{query.order.length ? " · " : ""}<BestEffortPaging/></>}</span>
      {isOpen && <span>Page {page.page} · {rows.length} {rows.length===1?"row":"rows"}</span>}
      <button className="icon-button prev" aria-label="Previous row page" disabled={!isOpen || pending || !!inline || !page.hasPrevious} onClick={()=>turn("previous")}><Icon name="chevron"/></button>
      <button className="icon-button" aria-label="Next row page" disabled={!isOpen || pending || !!inline || !page.hasNext} onClick={()=>turn("next")}><Icon name="chevron"/></button>
    </div>
    {(page.canWrite || !!batch.changes.length) && <section className="mt-stage" aria-label="Staged changes">
      <header><Icon name="stack"/><h2>{unknown?"Unconfirmed transaction":"Staged changes"}</h2><span>{batch.changes.length}</span>
        <button className="sc-button primary" disabled={!available || pending || !batch.changes.length || !!inline} onClick={review}>
          {unknown?"View unknown outcome":conflict?"Compare row":"Review changes"}</button></header>
      {!batch.changes.length && <p>No staged changes.</p>}
      {!!batch.changes.length && !unknown && <p><button className="text-action" disabled={pending || !available}
        onClick={()=>void run({kind:"discard",version:page.version,changeId:null})}>Discard all</button></p>}
      {batch.changes.map(change=><div className="mt-draft" key={change.id}><strong>{change.action[0].toUpperCase()+change.action.slice(1)} row</strong>
        <span>{change.original?keyColumns.map(i=>columns[i].name+" = "+sqlValueText(change.original![i],true,false)).join(" · "):"New row"}</span>
        {!unknown && <button className="text-action" disabled={pending || !available}
          onClick={()=>void run({kind:"discard",version:page.version,changeId:change.id})}>Discard</button>}</div>)}
    </section>}
    {visible && isOpen && modal==="columns" && <TableColumnChooser options={page.columnOptions}
      current={columns.map(c=>c.name)} required={keyColumns.map(i=>columns[i].name)} limit={page.columnLimit}
      busy={pending} problem={problem} close={()=>{if(!pending)setModal(null);}}
      apply={chosen=>void run({kind:"columns",version:page.version,columns:chosen,
        query:projectedTableQuery(query,columns.map(c=>c.name),chosen)},false,
        ()=>{setModal(null);setPosition({row:0,column:0});})}/>}
    {gridQuery.dialog}
    {visible && isOpen && modal==="inspect" && rows[point.row] && <TableDialog compact title="Inspect value"
      subtitle={catalogText(columns[point.column].name).text+" · "+columns[point.column].nativeType}
      close={()=>setModal(null)} footer={<button onClick={()=>setModal(null)}>Done</button>}>
      <pre className="td-code">{display(point.row,point.column,true)}</pre>
    </TableDialog>}
    {visible && modal==="insert" && <SqliteInsertDialog snapshot={portableSnapshot} engine="DuckDB" schema={schema} busy={pending} problem={problem}
      close={()=>{if(!pending)setModal(null);}} save={change=>stage([change],()=>setModal(null))}/>}
    {visible && modal==="batch" && <SqliteBatchDialog snapshot={portableSnapshot} engine="DuckDB" schema={schema} fileName={receipt.name} busy={pending}
      close={()=>{if(!pending)setModal(null);}} apply={()=>{if(page.batchReview)void run({kind:"apply",reviewId:page.batchReview.id},false,result=>{
        if(!["conflict","commit_unknown"].includes(result.batchReceipt?.state ?? ""))setModal(null);
      });}} verify={()=>{if(batchReceipt)void run({kind:"verify",reviewId:batchReceipt.reviewId});}}
      discard={changeId=>void run({kind:"discard",version:page.version,changeId},false,()=>setModal(null))}/>}
  </section>;
}
