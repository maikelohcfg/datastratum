import {useContext,useEffect,useRef,useState} from "react";
import type {ExportDestination,ExportFormat,ExportJob,QueryExportOptions,QueryExportRequest,QueryExportScope,QueryRunSource} from "../../../packages/contracts/src/index";
import {exportNative} from "./export-native";
import {formatGuides} from "./export-formats";
import {Icon} from "./icons";
import {invoke,WorkspaceKey} from "./native";
import {nativeMessage} from "./sql-native";
import {TableDialog} from "./table-forms";
import {activePhase} from "./use-export-jobs";
import "./export-workspace.css";
import "./query-export.css";

type Request = QueryExportRequest | (()=>QueryExportRequest|null|Promise<QueryExportRequest|null>);
type Callbacks = {onAccepted?:(job:ExportJob)=>void; onSettled?:(job:ExportJob)=>void};
const rowCount = (rows:string) => `${rows} ${rows==="1" ? "row" : "rows"}`;

export function QueryExportButton({request,disabled,label,runLabel,onAccepted,onSettled}:Callbacks & {
  request:Request; disabled?:boolean; label?:string; runLabel?:string;
}) {
  const [source,setSource]=useState<QueryExportRequest|null>(null);
  const [job,setJob]=useState<ExportJob|null>(null);
  const [issue,setIssue]=useState("");
  const [opening,setOpening]=useState(false);
  const mounted=useRef(true);
  useEffect(()=>{mounted.current=true;return ()=>{mounted.current=false;};},[]);
  async function open() {
    setOpening(true);setIssue("");
    try {
      const resolved=typeof request==="function" ? await request() : request;
      if(mounted.current && resolved)setSource(structuredClone(resolved));
    } catch(error) {
      if(mounted.current)setIssue(nativeMessage(error,"The query export scope could not be confirmed."));
    } finally {if(mounted.current)setOpening(false);}
  }
  const name=label ?? (typeof request!=="function" && request.kind==="retained" ? "Export loaded rows…" : "Run and export…");
  return <>
    <button className="sql-button query-export-trigger" disabled={disabled || opening || !!job && activePhase(job.phase)} onClick={()=>void open()}>
      <Icon name="export"/>{name}
    </button>
    {issue && <span role="status">{issue}</span>}
    {source && <QueryExportDialog request={source} runLabel={runLabel} close={()=>setSource(null)} accepted={latest=>{setJob(latest);setSource(null);onAccepted?.(latest);}}/>}
    {job && <QueryExportProgress initial={job} onSettled={latest=>{setJob(latest);onSettled?.(latest);}}/>}
  </>;
}

/** Keep a result's export review and progress alive when executing replaces that result. */
export function useResultExport(visible:boolean,onAccepted:(job:ExportJob,source:QueryRunSource)=>void,onSettled:(job:ExportJob)=>void) {
  const [request,review]=useState<Extract<QueryExportRequest,{kind:"run"}>|null>(null);
  const [job,setJob]=useState<ExportJob|null>(null);
  useEffect(()=>{if(!visible)review(null);},[visible]);
  return {review,active:!!job&&activePhase(job.phase),view:<>
    {visible && request && <QueryExportDialog request={request} again close={()=>review(null)} accepted={value=>{
      onAccepted(value,request.source);setJob(value);review(null);
    }}/>}
    {job && <QueryExportProgress initial={job} onSettled={value=>{setJob(value);onSettled(value);}}/>}
  </>};
}

export function QueryExportDialog({request,runLabel,again=false,close,accepted}: {
  request:QueryExportRequest; runLabel?:string; again?:boolean; close:()=>void; accepted:(job:ExportJob)=>void;
}) {
  const workspace=useContext(WorkspaceKey);
  const [options,setOptions]=useState<QueryExportOptions|null>(null);
  const [scope,setScope]=useState<QueryExportScope>("entire");
  const [format,setFormat]=useState<ExportFormat>("spreadsheet_csv");
  const [file,setFile]=useState<ExportDestination|null>(null);
  const [issue,setIssue]=useState("");
  const [operation,setOperation]=useState<"choose"|"submit"|null>(null);
  const [uncertain,setUncertain]=useState(false);
  const [attempt,retry]=useState(0);
  const held=useRef<ExportDestination|null>(null);
  const requestId=useRef<string|null>(null);
  const mounted=useRef(false);
  const gate=useRef(false);
  const run=request.kind==="run";
  const release=(token:string)=>void invoke("query_export_release_destination",{token},{workspace}).catch(()=>{});
  useEffect(()=>{
    mounted.current=true;
    return ()=>{mounted.current=false;if(held.current)release(held.current.token);};
  },[workspace]);
  useEffect(()=>{
    let alive=true;
    void invoke<QueryExportOptions>("query_export_options",{request},{workspace}).then(receipt=>{
      if(!alive)return;
      setOptions(receipt);setIssue("");
      const initial=receipt.formats.find(item=>item.format==="spreadsheet_csv" && !item.reason) ?? receipt.formats.find(item=>!item.reason);
      if(initial)setFormat(initial.format);
    }).catch(error=>{if(alive)setIssue(nativeMessage(error,"The owning result could not be confirmed."));});
    return ()=>{alive=false;};
  },[attempt,request,workspace]);
  const supported=!!options?.formats.some(item=>item.format===format && !item.reason);
  const scopeError=scope==="entire" ? options?.entireUnavailable : options?.pageUnavailable;
  function resetDestination() {
    if(held.current)release(held.current.token);
    held.current=null;requestId.current=null;setFile(null);setIssue("");
  }
  async function choose() {
    if(!supported || scopeError || gate.current || uncertain)return;
    gate.current=true;setOperation("choose");setIssue("");
    try {
      const chosen=await invoke<ExportDestination|null>("query_export_pick_destination",{request,scope,format},{workspace});
      if(chosen) {
        if(!mounted.current) {release(chosen.token);return;}
        if(held.current)release(held.current.token);
        held.current=chosen;requestId.current=null;setFile(chosen);
      }
    } catch(error) {if(mounted.current)setIssue(nativeMessage(error,"The export destination could not be confirmed."));}
    finally {gate.current=false;if(mounted.current)setOperation(null);}
  }
  function adopt(job:ExportJob) {
    if(job.id!==requestId.current || job.sourceTabId!==request.source.editorId || job.format!==format) {
      throw new Error("The export receipt did not match this request.");
    }
    held.current=null;
    accepted(job);
  }
  async function check() {
    const id=requestId.current;
    if(!id || gate.current)return;
    gate.current=true;setOperation("submit");
    try {
      const existing=await exportNative.job(id);
      if(!mounted.current)return;
      if(existing)adopt(existing);
      else {setUncertain(false);setIssue("No export job was recorded for this request. You can start it again.");}
    } catch(error) {if(mounted.current)setIssue(nativeMessage(error,"The export status could not be confirmed."));}
    finally {gate.current=false;if(mounted.current)setOperation(null);}
  }
  async function submit() {
    if(!held.current || gate.current || !supported || scopeError || uncertain)return;
    const jobId=requestId.current ?? crypto.randomUUID();
    requestId.current=jobId;
    const destinationToken=held.current.token;
    gate.current=true;setOperation("submit");setIssue("");
    try {
      const job=await invoke<ExportJob>("query_export_start",{request,scope,format,jobId,destinationToken},{workspace});
      if(mounted.current)adopt(job);
    } catch(error) {
      try {
        const existing=await exportNative.job(jobId);
        if(!mounted.current)return;
        if(existing)adopt(existing);
        else setIssue(nativeMessage(error,"The export was not started."));
      } catch {if(mounted.current){setUncertain(true);setIssue("The export start was not confirmed. Check its status before starting again.");}}
    } finally {gate.current=false;if(mounted.current)setOperation(null);}
  }
  const closeDialog=()=>{if(!operation)close();};
  const title=run ? again ? "Run again and export" : "Run and export" : "Export loaded rows";
  return <TableDialog guide="exports" title={title} subtitle={[options?.database,options?.role].filter(Boolean).join(" · ")}
    className="export-dialog query-export-dialog" close={closeDialog} footer={<>
      <button onClick={closeDialog} disabled={!!operation}>Back</button>
      {uncertain ? <button onClick={()=>void check()} disabled={!!operation}>Check export status</button> :
        <button className="primary" onClick={()=>void submit()} disabled={!file || !supported || !!operation || !!scopeError}>
          {operation==="submit" ? "Starting…" : run ? runLabel ?? title : "Start export"}
        </button>}
    </>}>
    {run && <>
      <p>{again
        ? "This runs the reviewed SQL again and exports its first result set. Data may have changed since the original run. Any writes in the SQL will execute again."
        : "This runs the reviewed SQL on this editor’s session and exports its first result set. Any writes in the SQL will execute."}</p>
      {options?.reviewSql && <pre aria-label="SQL to execute">{options.reviewSql}</pre>}
    </>}
    {!run && <fieldset disabled={!!operation || uncertain || !options}>
      <legend>Rows kept from the original run</legend>
      <label><input type="radio" name="query-export-scope" checked={scope==="entire"} disabled={!!options?.entireUnavailable} onChange={()=>{resetDestination();setScope("entire");}}/>
        Entire result{options?.rows ? ` · ${rowCount(options.rows)}` : ""}</label>
      {options?.entireUnavailable && <p>{options.entireUnavailable}</p>}
      <label><input type="radio" name="query-export-scope" checked={scope==="page"} disabled={!!options?.pageUnavailable} onChange={()=>{resetDestination();setScope("page");}}/>
        Current page{options?.pageRows ? ` · ${rowCount(options.pageRows)}` : ""}</label>
      {options?.pageUnavailable && <p>{options.pageUnavailable}</p>}
    </fieldset>}
    <label>File format <select aria-label="File format" value={format} disabled={!options || !!operation || uncertain} onChange={event=>{resetDestination();setFormat(event.currentTarget.value as ExportFormat);}}>
      {["spreadsheet_csv","csv","json","parquet"].map(key=>key as ExportFormat).map(key=>{
        const option=options?.formats.find(format=>format.format===key);
        return <option value={key} key={key} disabled={!option || !!option.reason}>{formatGuides[key].name}</option>;
      })}
    </select></label>
    {options?.formats.filter(item=>item.reason).map(item=><p key={item.format}>{formatGuides[item.format].name} · {item.reason}</p>)}
    <div className="query-export-destination"><button disabled={!supported || !!operation || uncertain || !!scopeError} onClick={()=>void choose()}>
      {operation==="choose" ? "Choosing…" : "Choose destination…"}
    </button>{file && <span>{file.displayPath}</span>}</div>
    {!options && !issue && <p role="status">Checking the query export…</p>}
    {issue && <p role="alert">{issue}{!options && <button className="text-action" onClick={()=>{setIssue("");retry(n=>n+1);}}>Retry</button>}</p>}
  </TableDialog>;
}

export function QueryExportProgress({initial,onSettled}:{initial:ExportJob;onSettled?:(job:ExportJob)=>void}) {
  const [job,setJob]=useState(initial);
  const [issue,setIssue]=useState("");
  const [dismissed,setDismissed]=useState(false);
  const settled=useRef(onSettled);settled.current=onSettled;
  useEffect(()=>{setJob(initial);setDismissed(false);},[initial.id]);
  useEffect(()=>{
    let alive=true;
    if(!activePhase(initial.phase)){settled.current?.(initial);return;}
    let timer=0;
    async function refresh() {
      try {
        const current=await exportNative.job(initial.id);
        if(!alive)return;
        if(current?.id===initial.id) {
          setJob(current);setIssue("");
          if(!activePhase(current.phase)){settled.current?.(current);return;}
        }
      } catch {if(alive)setIssue("Export status unavailable.");}
      if(alive)timer=window.setTimeout(()=>void refresh(),500);
    }
    void refresh();
    return ()=>{alive=false;clearTimeout(timer);};
  },[initial.id]);
  if(dismissed)return null;
  const active=activePhase(job.phase);
  return <span className="query-export-progress" role="status">
    <span>{job.phase==="published" ? `Exported ${rowCount(job.rows)}.` : active ? `Export · ${rowCount(job.rows)} written${job.message ? `. ${job.message}` : ""}` : job.message||"Export ended."}</span>
    {issue && ` ${issue}`}
    {active && job.phase!=="publishing" && job.phase!=="cancelling" ?
      <button className="text-action" onClick={()=>void exportNative.cancel(job.id).then(setJob).catch(error=>setIssue(nativeMessage(error,"Cancellation unavailable.")))}>Cancel export</button> :
      !active && <button className="text-action" onClick={()=>setDismissed(true)}>Dismiss</button>}
  </span>;
}
