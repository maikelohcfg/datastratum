import { EmptyOutput } from "./sql-output-layout";
import { SqlExecutionTarget } from "./sql-execution-target";
import { RunElapsed, TimeLimitControl, chosenTimeLimit, editorTimeLimit } from "./editor-time-limit";
import { useWindowWork } from "./window-work";
import {createPortal} from "react-dom";
import {copyExplorerName,ExplorerActionMenu} from "./explorer-action-menu";
import {explorerObjectKey,qualifiedExplorerName,type ExplorerObject} from "./explorer-identity";
import {useContext,useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import type {ExportJob,QueryRunSource,SqlServerExecution,SqlServerCatalogColumn,SqlServerCatalogObject,SqlServerOpened,SqlServerTransaction} from "../../../packages/contracts/src/index";
import {Icon} from "./icons";
import {blankDraft,createEditor,isSameDraft,readDraft,replaceWithFormat,useSqlEditorActivation,type CatalogCompletion} from "./sql-editor";
import {catalogText} from "./catalog-identifier";
import {TableDialog} from "./table-forms";
import {nativeError,problem,server,transactionName} from "./sqlserver-native";
import {ServerResults} from "./sqlserver-results";
import {QueryExportButton,useResultExport} from "./query-export";
import {ObjectRows} from "./explorer";
import {WorkspacePresentation, useDocumentTabId } from "./workspace-documents";

const text=(value:string)=>catalogText(value).text;
const cancelledBeforeSubmission = "Execution cancelled before submission.";
type Action="format"|"catalog"|"columns"|"execute"|"export"|"close";
type SubmittedSql=Pick<QueryRunSource,"sql"|"start"|"end">;
export function ServerDocument({opened,name,initialSql = "",visible,side,closeRequested,keep,remove,newQuery,openGrid,openingGrid,explorerHost,explorerVisible,currentObject,reveal,showInDiagram,transfer,migrate,notice,transport,connection}:{
  opened:SqlServerOpened;name:string;initialSql?:string;visible:boolean;side:boolean;closeRequested:boolean;keep:()=>void;remove:()=>void;newQuery:()=>void;
  openGrid:(item:SqlServerCatalogObject)=>void;openingGrid:boolean;
  explorerHost:HTMLDivElement|null;explorerVisible:boolean;currentObject:ExplorerObject|null;
  reveal:{object:ExplorerObject;serial:number}|null;showInDiagram:(item:SqlServerCatalogObject)=>void;
  transfer:(item:SqlServerCatalogObject)=>void;migrate:()=>void;notice:(text:string)=>void;
  transport:string;
  connection?: {connectionId?:string;connectionName:string;environment:string;host:string;port:number};
}){
  const documentTabId = useDocumentTabId();
  const {sessionId,identity}=opened,host=useRef<HTMLDivElement>(null),editor=useRef<ReturnType<typeof createEditor>|null>(null);
  const [draft,setDraft]=useState(blankDraft),[tx,setTx]=useState<SqlServerTransaction|null>({depth:0,state:0}),[retired,setRetired]=useState(false);
  const [batch,setBatch]=useState<SqlServerExecution|null>(null),[issue,setIssue]=useState(""),[note,setNote]=useState("");
  const [action,working]=useState<Action|null>(null),lock=useRef<Action|null>(null);
  const request=useRef<{id:string;dispatched:boolean}|null>(null);
  const [canceling,setCanceling]=useState(false),[waitingForCatalog,setWaitingForCatalog]=useState(false);
  // The editor's statement time limit, per saved connection. Production defaults to 2 minutes,
  // applied natively from the saved connection's classification.
  const limitKey=connection?.connectionId ?? "sqlserver:launcher", production=connection?.environment==="Production";
  const completionRead=useRef<Promise<unknown>|null>(null);
  const onScreen=useContext(WorkspacePresentation)?.active ?? true;
  const eligibleToRun=visible && onScreen && !retired && !closeRequested;
  const canDispatch=useRef(eligibleToRun);canDispatch.current=eligibleToRun;
  const sequence=useRef(0),exportInput=useRef<QueryRunSource|null>(null),exportRun=useRef<{id:string;source:QueryRunSource}|null>(null);
  const [submitted,setSubmitted]=useState<SubmittedSql|null>(null);
  const resultExport=useResultExport(visible,exportAccepted,job=>void exportSettled(job));
  const [pageSize,setPageSize]=useState(50);
  const [objects,setObjects]=useState<SqlServerCatalogObject[]|null>(null),[after,setAfter]=useState<number|null>(null);
  const [searchDraft,setSearchDraft]=useState(""),[search,setSearch]=useState("");
  const [revealed,setRevealed]=useState<SqlServerCatalogObject|null>(null);
  const completedReveal=useRef<number|null>(null);
  const revealHere = explorerVisible && reveal?.object.sessionId===sessionId ? reveal : null;
  const matches = (item:SqlServerCatalogObject, target:ExplorerObject) => item.schema===target.schema && item.name===target.name;
  const identityFor = (item:SqlServerCatalogObject):ExplorerObject => ({engine:"sqlserver",sessionId,database:identity.database,schema:item.schema,name:item.name,kind:"relation"});
  useEffect(()=>{
    if(!revealHere || !side || completedReveal.current===revealHere.serial)return;
    if(objects?.some(item=>matches(item,revealHere.object)) || revealed && matches(revealed,revealHere.object)) {
      completedReveal.current=revealHere.serial; return;
    }
    if(retired) { notice("This SQL Server session is unavailable in Explorer."); return; }
    let wanted=true;
    const {name, schema}=revealHere.object;
    void server.objects(sessionId,0,name,schema,true).then(page=>{
      if(!wanted)return;
      completedReveal.current=revealHere.serial;
      const found=page.items.find(item=>matches(item,revealHere.object));
      if(found)setRevealed(found);else notice("This table is unavailable in Explorer.");
    },reason=>{if(wanted)notice(problem(reason,"This table could not be revealed in Explorer."));});
    return ()=>{wanted=false;};
  },[revealHere?.serial,side,retired,objects,revealed]);
  const [object,setObject]=useState<SqlServerCatalogObject|null>(null),[columns,setColumns]=useState<SqlServerCatalogColumn[]|null>(null);
  const [showTx,setShowTx]=useState(false),live=useRef(true);
  const formatJob=useRef<AbortController|null>(null),undo=useRef<ReturnType<typeof replaceWithFormat>|null>(null);
  const catalog=useMemo<CatalogCompletion>(()=>({dialect:"sqlserver",schema:null,lookup:async(scope,prefix)=>{
    if(lock.current || completionRead.current) return [];
    const read = (async()=>{
      const page=await server.objects(sessionId,0,scope.kind==="columns" ? scope.table : prefix,scope.schema,scope.kind==="columns");
      if (scope.kind==="tables") return page.items.map(item=>({name:item.name,nativeType:item.schema+" · "+item.kind,namespace:item.schema}));
      if (lock.current || page.items.length!==1 || page.after!==null) return [];
      return (await server.columns(sessionId,page.items[0].id)).filter(column=>column.name.toLowerCase().startsWith(prefix.toLowerCase()))
        .map(column=>({name:column.name,nativeType:column.typeSchema+"."+column.nativeType}));
    })();
    completionRead.current=read;
    try { return await read; }
    finally { completionRead.current=null; }
  }}),[sessionId]);
  const completion=useRef<CatalogCompletion|null>(null);
  completion.current=eligibleToRun && !action ? catalog : null;
  useEffect(()=>{if(!visible)formatJob.current?.abort();return ()=>formatJob.current?.abort();},[visible]);
  useLayoutEffect(()=>{live.current=true;return ()=>{live.current=false;};},[]);
  useLayoutEffect(()=>{
    if(!host.current)return;
    // A cancelled submission describes the run, independent of later draft edits.
    const editorNote=(value:string)=>setNote(old=>old===cancelledBeforeSubmission ? old : value);
    const made=createEditor(host.current,name,sessionId,initialSql,()=>null,editorNote,()=>{if(editor.current)setDraft(readDraft(editor.current.view));},
      "sql",!!initialSql,undefined,undefined,()=>completion.current);
    editor.current=made;setDraft(readDraft(made.view));
    return ()=>{editor.current=null;made.dispose();};
  },[sessionId,name,initialSql]);
  useSqlEditorActivation(visible, editor);
  const begin=(next:Action)=>{if(lock.current)return false;lock.current=next;working(next);setIssue("");return true;};
  const end=()=>{lock.current=null;if(live.current)working(null);};
  function finishRun(ticket:NonNullable<typeof request.current>){
    if(request.current!==ticket)return;
    request.current=null;end();
    if(live.current){setCanceling(false);setWaitingForCatalog(false);}
  }
  useLayoutEffect(()=>{
    const ticket=request.current;
    if(!eligibleToRun && ticket && !ticket.dispatched){
      finishRun(ticket);setNote(cancelledBeforeSubmission);
    }
  },[eligibleToRun]);
  function failure(e:unknown,executing:boolean){
    const err=nativeError(e);
    if(err?.transaction)setTx(err.transaction);
    if(err?.connectionRetired || executing && !err){setRetired(true);setTx(null);}
    setIssue([problem(e,executing?"Execution receipt unavailable.":"Native operation unavailable."),
      executing && err && err.completedBatches>0 ? err.completedBatches+" earlier batches completed.":"",
      executing && (err?.mayHaveEffects || !err) ? "Earlier effects are possible. Verify from a fresh query before retrying.":""].filter(Boolean).join(" "));
  }
  async function browse(offset:number,item?:SqlServerCatalogObject,filter=search){
    if(retired || !begin(item?"columns":"catalog"))return;
    if(item){setObject(item);setColumns(null);}
    try{
      if(item){const result=await server.columns(sessionId,item.id);if(live.current)setColumns(result);}
      else{const page=await server.objects(sessionId,offset,filter);if(live.current){setObjects(prev=>offset?[...(prev??[]),...page.items]:page.items);setAfter(page.after);
        if(!offset){setSearch(filter);setObject(null);setColumns(null);setRevealed(null);}}}
    }catch(e){if(live.current)failure(e,false);}finally{end();}
  }
  async function execute(scope:"batch"|"selection"|"all",sql?:string){
    const captured=editor.current && readDraft(editor.current.view);
    if(!canDispatch.current || !captured)return;
    const source=sql ?? captured.source, start=sql || scope==="all"?0:scope==="selection"?captured.from:captured.caret;
    const finish=sql || scope==="all"?0:scope==="selection"?captured.to:captured.caret;
    if(!source.trim() || scope==="selection" && start===finish)return;
    if(source.length>524288 || new TextEncoder().encode(source).length>524288){setIssue("The SQL draft exceeds 512 KiB.");return;}
    if(!begin("execute"))return;
    const ticket={id:crypto.randomUUID(),dispatched:false};
    request.current=ticket;
    setShowTx(false);setNote("");setCanceling(false);
    try{
      const pending=completionRead.current;
      if(pending){
        setWaitingForCatalog(true);
        await pending.catch(()=>{});
      }
      if(!live.current || request.current!==ticket)return;
      if(!canDispatch.current){setNote(cancelledBeforeSubmission);return;}
      ticket.dispatched=true;
      setWaitingForCatalog(false);setBatch(null);setSubmitted(null);
      const receipt=await server.execute(sessionId,ticket.id,++sequence.current,source,scope,start,finish,chosenTimeLimit(limitKey,production));
      if(live.current){setBatch(receipt);setTx(receipt.transaction);setSubmitted(receipt.completedBatches===1?{sql:source,start,end:finish}:null);}
    }catch(e){
      if(live.current){
        if(nativeError(e)?.kind==="busy"){setBatch(batch);setSubmitted(submitted);}
        failure(e,true);
      }
    }finally{finishRun(ticket);}
  }
  function captureExport(source:SubmittedSql){
    const input:QueryRunSource={engine:"sqlserver",sessionId,editorId:sessionId,previousRunId:batch?.runId??null,
      ...source,bindings:[],sequence:++sequence.current};
    exportInput.current=input;
    return {kind:"run" as const,source:input};
  }
  function exportRequest(){
    const captured=editor.current && readDraft(editor.current.view);
    if(!visible || retired || lock.current || !captured?.source.trim())return null;
    const {source,from,to}=captured;
    if(source.length>524288 || new TextEncoder().encode(source).length>524288){setIssue("The SQL draft exceeds 512 KiB.");return null;}
    return captureExport({sql:source,start:from,end:to});
  }
  function exportAccepted(job:ExportJob,source:QueryRunSource){
    if(!begin("export"))return;
    exportRun.current={id:job.id,source};setShowTx(false);setNote("");
  }
  async function exportSettled(job:ExportJob){
    const run=exportRun.current;
    if(!run || run.id!==job.id || run.source.sequence===null)return;
    try{
      const receipt=await server.execution(sessionId,run.source.sequence);
      if(live.current && receipt){setBatch(receipt);setTx(receipt.transaction);setSubmitted(run.source);}
    }catch(e){if(live.current){setBatch(null);failure(e,true);}}
    finally{exportRun.current=null;end();}
  }
  async function format(){
    const view=editor.current?.view;if(!view || !visible || !begin("format"))return;
    const saved=readDraft(view),job=new AbortController();formatJob.current=job;
    try{
      const target=saved.from===saved.to?saved.source:saved.source.slice(saved.from,saved.to);
      if(target.length>524288 || new TextEncoder().encode(target).length>524288)throw "The SQL text exceeds 512 KiB.";
      const formatted=await server.format(target);
      if(job.signal.aborted || !live.current || editor.current?.view!==view || !isSameDraft(saved,readDraft(view)))return;
      if(formatted!==target)undo.current=replaceWithFormat(view,formatted);
      setNote(formatted===target?"SQL is already formatted.":saved.from===saved.to?"Formatted document.":"Formatted selection.");view.focus();
    }catch(e){if(live.current && !job.signal.aborted)setNote(problem(e,"Could not preserve the T-SQL tokens and batch boundaries."));}
    finally{formatJob.current=null;end();}
  }
  const canUndo=!!undo.current && undo.current.version===editor.current?.view.getModel()?.getAlternativeVersionId();
  function undoFormat(){if(!canUndo || !editor.current || !undo.current)return;
    const view=editor.current.view;view.trigger("format-toolbar","undo",null);view.setSelection(undo.current.before);view.focus();setNote("Formatting undone.");}
  async function cancel(){
    const ticket=request.current;if(!ticket || canceling)return;
    if(!ticket.dispatched){
      finishRun(ticket);setNote(cancelledBeforeSubmission);
      return;
    }
    setCanceling(true);
    try{await server.cancel(sessionId,ticket.id);}catch(e){if(live.current && request.current===ticket){setIssue(problem(e,"Cancellation was not confirmed."));setCanceling(false);}}
  }
  async function close(discard:boolean){
    if(!begin("close"))return;
    try{await server.close(sessionId,discard);remove();}
    catch(e){if(live.current){setIssue(problem(e,"Closing the native session was not confirmed."));keep();}}finally{end();}
  }
  const risk=!!draft.source || !tx || tx.depth>0;
  useWindowWork(risk || !!action);
  useEffect(()=>{if(visible && closeRequested && !risk && !lock.current)void close(false);},[visible,closeRequested,risk,action]);
  const shortcuts=useRef(execute);shortcuts.current=execute;
  useEffect(()=>{
    if(!visible)return;
    function key(e:KeyboardEvent){
      if(!e.defaultPrevented && !e.isComposing && !e.repeat && !e.altKey && (e.ctrlKey || e.metaKey) && e.key==="Enter" &&
        !document.querySelector("dialog[open]") && e.target instanceof Element && host.current?.contains(e.target)){
        const selected=editor.current && !editor.current.view.getSelection()?.isEmpty();
        e.preventDefault();e.stopPropagation();void shortcuts.current(e.shiftKey?"all":selected?"selection":"batch");
      }
    }
    window.addEventListener("keydown",key,true);return ()=>window.removeEventListener("keydown",key,true);
  },[visible]);
  const allowed=!!draft.source.trim() && !action && !retired,selected=draft.from!==draft.to;
  const status = waitingForCatalog ? "Waiting for the catalog lookup. Edits to the draft apply to future runs." : issue || note;
  const rows= revealed && !objects?.some(item=>item.id===revealed.id) ? [revealed,...objects??[]] : objects;
  const databaseAnchor=<button className="tree-line" type="button" onClick={()=>void browse(0)}>
    <Icon name="database"/><span><strong>{text(identity.database)}</strong><small>SQL Server · SPID {identity.spid}</small></span>
  </button>;
  const explorer=<aside className="side-panel" hidden={!side} aria-label={"Explorer · "+name}><div className="side-heading"><h1>Explorer</h1></div>
      <div className="tds-source explorer-line"><ExplorerActionMenu anchor={databaseAnchor} label={"Actions for " + text(identity.database)}
        items={retired ? [] : [{label:"Migrate schema and data…",icon:"activity",run:migrate}]}/></div>
      <div className="tds-nav"><form className="tds-object-search" onSubmit={event=>{event.preventDefault();void browse(0,undefined,searchDraft.trim());}}>
        <label className="object-filter"><Icon name="search"/><input type="search" aria-label="Search tables and views" placeholder="Search tables and views" maxLength={128}
          value={searchDraft} onChange={event=>setSearchDraft(event.target.value)} disabled={retired}/></label>
        <button className="text-action" type="submit" disabled={!!action || retired}>Search</button></form>
      <button className="text-action" disabled={!!action || retired} onClick={()=>void browse(0)}>{objects?"Refresh objects":"Browse objects"}</button>
      {objects?.length===0 && <p role="status">{search?"No matching tables or views.":"No visible tables or views."}</p>}
      {rows && <ul className="tds-object-list" aria-label="Tables and views"><ObjectRows key={search} scrollContainer=".side-panel"
        reveal={revealHere ? {key:explorerObjectKey(revealHere.object),serial:revealHere.serial} : null} rows={rows.map(item=>({
        id:item.id,name:item.name,label:text(item.schema)+"."+text(item.name),icon:item.kind==="view"?"view":"table",
        object:identityFor(item), disabled:!!action || retired || openingGrid,current:currentObject ? matches(item,currentObject) : item.id===object?.id,
        run:()=>openGrid(item),menu:retired || action || openingGrid ? [] : [
          {label:"Open Table Data",icon:"table",run:()=>openGrid(item)},
          {label:"Inspect columns",icon:"columns",run:()=>void browse(0,item)},
          ...(item.kind!=="view" ? [{label:"Show in diagram",icon:"schema" as const,run:()=>showInDiagram(item)}] : []),
          {label:"Copy qualified name",icon:"file",run:()=>copyExplorerName(qualifiedExplorerName(identityFor(item)),notice)},
          ...(item.kind!=="view" ? [{label:"Transfer data…",icon:"activity" as const,run:()=>transfer(item)}] : []),
        ],
      }))}/></ul>}
      {after!==null && <button className="text-action" disabled={!!action || retired} onClick={()=>void browse(after)}>More objects</button>}
      {object && <section className="tds-columns"><h2>{text(object.schema)}.{text(object.name)}</h2>
        <button className="text-action" disabled={!!action || retired || openingGrid || !columns?.length} onClick={()=>openGrid(object)}>Open Table Data</button>
        {columns ? columns.length ? <dl>{columns.map(c=><div key={c.ordinal}>
        <dt>{text(c.name)}</dt><dd>{text(c.typeSchema)}.{text(c.nativeType)} · {c.nullable?"NULL":"NOT NULL"}</dd>
        <dd>Length {c.maxLength===-1?"max":c.maxLength} · Precision {c.precision} · Scale {c.scale}</dd></div>)}</dl> : <p>No visible columns.</p> : <p>{action==="columns"?"Reading columns…":"Column receipt unavailable."}</p>}</section>}</div></aside>;
  return <>{explorerHost && explorerVisible && createPortal(explorer,explorerHost)}<div className="tds-document" hidden={!visible}>
    <section role="tabpanel" aria-labelledby={documentTabId("tds-tab-"+sessionId)} className="sql-document tds-pane">
      <section className="target-bar sql-toolbar" aria-label="Execution target">
      <SqlExecutionTarget name={connection?.connectionName ?? "SQL Server"} database={identity.database}
        environment={connection?.environment} access={transport} available={!retired}
        detail={[connection && connection.host + ":" + connection.port,transport,text(identity.databaseUser)].filter(Boolean).join(" · ")}/>
      <div className="sql-actions"><button className="sql-button sql-format" disabled={!!action || !draft.source.trim()} onClick={()=>void format()}><Icon name="format"/>{action==="format"?"Formatting…":selected?"Format selection":"Format document"}</button>
      <button className="sql-button" onClick={()=>setShowTx(true)} aria-haspopup="dialog" disabled={!!action || retired}><Icon name="transaction"/>Transaction · {transactionName(tx)}</button>
      <TimeLimitControl connection={limitKey} production={production}/>
      <RunElapsed active={action==="execute"} run={request.current?.id} limit={editorTimeLimit(limitKey,production)}/>
      <button className="sql-button" disabled={action!=="execute" || canceling} onClick={()=>void cancel()}><Icon name="stop"/>{canceling?"Cancelling…":"Cancel"}</button>
      <QueryExportButton request={exportRequest} disabled={!allowed || !visible} label={selected ? "Run selection and export first result set…" : "Run batch and export first result set…"}
        runLabel={selected ? "Run selection and export first result set" : "Run batch and export first result set"}
        onAccepted={job=>{if(exportInput.current)exportAccepted(job,exportInput.current);}} onSettled={job=>void exportSettled(job)}/>
      <button className="sql-button sql-run-all" title="Run all batches in this editor" aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter" disabled={!allowed} onClick={()=>void execute("all")}><Icon name="runAll"/>Run all</button>
      <button className="sql-button sql-primary" aria-keyshortcuts="Control+Enter Meta+Enter" disabled={!allowed} onClick={()=>void execute(selected?"selection":"batch")}><Icon name="run"/>{selected?"Run selection":"Run batch"}</button></div></section>
      <div className="sql-editor-area"><div className="sql-editor-host" ref={host}/></div>
      <div className="sql-meta"><span>{selected?"Selected SQL":"Current GO-delimited batch"}</span>{canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}<span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
      <div role="status" aria-atomic="true" className={status ? "sql-warning" : undefined}>
        {status}{retired && <button className="text-action" onClick={newQuery}>Open fresh query</button>}
      </div>
      {resultExport.view}
      {batch ? <ServerResults key={batch.runId} batch={batch} sessionId={sessionId} name={name} visible={visible}
        canRead={!retired && !action} pageSize={pageSize} choosePageSize={setPageSize}
        reviewExport={submitted ? ()=>{if(!lock.current && visible && !retired)resultExport.review(captureExport(submitted));} : undefined}/> : <section className="tds-results" data-ready={!waitingForCatalog && !action && !issue}><header><h2>Results</h2></header>
        {!waitingForCatalog && (!action && !issue ? <EmptyOutput batch/> : <div className="sql-empty-output" role="status">{action==="execute"?"Running…":action==="export"?"Running batch for export…":issue?"No result receipt for this operation.":"Run SQL to see results."}</div>)}</section>}
    </section>
    <footer className="status-bar"><span>{retired?"Unavailable":"SQL Server"} · {text(identity.edition)}</span><span>Login {text(identity.login)}</span>
      <span>SPID {identity.spid}</span><span>Transaction · {transactionName(tx)}{tx && tx.depth>0?" · Depth "+tx.depth:""}</span></footer>
    {showTx && <TableDialog compact title="Editor transaction" close={()=>setShowTx(false)} footer={<button onClick={()=>setShowTx(false)}>Close</button>}>
      <p>{name} · SPID {identity.spid} · {transactionName(tx)}{tx && " · Depth "+tx.depth}</p><div className="tds-tx">
        <button disabled={!!action || tx?.state!==0} onClick={()=>void execute("all","BEGIN TRANSACTION;")}>Begin transaction</button>
        <button disabled={!!action || tx?.state!==1} onClick={()=>void execute("all","COMMIT TRANSACTION;")}>Commit transaction</button>
        <button disabled={!!action || !tx?.depth} onClick={()=>void execute("all","ROLLBACK TRANSACTION;")}>Rollback transaction</button></div></TableDialog>}
    {visible && closeRequested && (risk || action && action!=="close") && <TableDialog compact title={"Close "+name+"?"} close={keep}
      footer={<><button autoFocus onClick={keep}>Keep editor</button><button disabled={!!action} onClick={()=>void close(true)}>Close editor</button></>}>
      {note===cancelledBeforeSubmission && <p>The pending run was cancelled before submission.</p>}
      <p>{action && action!=="close"?"Wait for the current operation or cancel execution before closing.":!tx?"The session outcome is unconfirmed. Closing discards this draft and its results.":tx.depth?"Closing this session rolls back its open transaction and discards this draft and its results.":"Closing discards this draft and its results."}</p></TableDialog>}
  </div></>;
}
