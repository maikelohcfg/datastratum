import {useEffect,useRef,useState} from "react";
import type {InstalledPlugin,PluginExportReview} from "../../../packages/contracts/src/index";
import {plugins,type PluginSource,usePluginRuns} from "./export-plugin-native";
import {PluginIdentity,PluginRunStatus,safeLabel} from "./export-plugins";
import {TableDialog} from "./table-forms";
import {nativeMessage} from "./sql-native";

export default function PluginPageExport({source,close,manage}:{source:PluginSource;close:()=>void;manage:()=>void}){
  const [available,setAvailable]=useState<InstalledPlugin[]>([]),[selected,select]=useState(""),[review,setReview]=useState<PluginExportReview|null>(null);
  const [issue,setIssue]=useState(""),[busy,setBusy]=useState(false),[runId,setRunId]=useState(""),[ready,setReady]=useState(false),[attempt,retry]=useState(0);
  const working=useRef(false),live=useRef(true),runs=usePluginRuns();
  const installed=available.find(i=>i.plugin.id===selected) ?? available[0];
  useEffect(()=>{live.current=true;let valid=true;setReady(false);setIssue("");
    plugins.list().then(list=>{if(valid){setAvailable(list.filter(i=>i.enabled));setReady(true);}},e=>{if(valid)setIssue(nativeMessage(e,"Could not read installed formatters."));});
    return ()=>{valid=false;live.current=false;};
  },[attempt]);
  const act=async(fn:()=>Promise<void>)=>{if(working.current)return;working.current=true;setBusy(true);setIssue("");
    try{await fn();}catch(e){if(live.current){setReview(null);setIssue(nativeMessage(e,"The plugin action was not confirmed. Check the local output and plugin receipts."));}}
    finally{working.current=false;if(live.current)setBusy(false);}};
  const run=runs.find(r=>r.id===runId),quit=()=>{if(!working.current)close();};
  return <TableDialog guide="formatters" title={run?"Plugin export receipt":"Export this result page"} subtitle={"Statement "+(source.statement+1)+" · Page "+(source.index+1)}
    close={quit} className="plugin-export-dialog" footer={<>
      <button className="port-button" autoFocus disabled={busy} onClick={quit}>{run?"Close receipt":"Close"}</button>
      {!run && !review && installed && <button className="port-button td-primary" disabled={busy || !ready} onClick={()=>void act(async()=>{
        const v=await plugins.destination(installed.plugin,source);if(live.current && v)setReview(v);
      })}>Choose output file…</button>}
      {review && !run && <button className="port-button td-primary" disabled={busy} onClick={()=>void act(async()=>{
        const r=await plugins.start(review);if(live.current){setRunId(r.id);setReview(null);}
      })}>Export reviewed page</button>}</>}>
    {issue && <p role="status">{issue} {!ready && <button className="port-button" onClick={()=>retry(n=>n+1)}>Retry</button>}</p>}
    {run ? <PluginRunStatus run={run}/> : <>{ready && !available.length ? <p>No enabled native formatter on this device. <button className="port-button" onClick={()=>{close();manage();}}>Manage export formatters</button></p> :
      !review && <label>Formatter<select aria-label="Formatter" value={installed?.plugin.id ?? ""} disabled={busy || !ready} onChange={e=>select(e.target.value)}>
        {available.map(i=><option value={i.plugin.id} key={i.plugin.id}>{safeLabel(i.plugin.name)} · {safeLabel(i.plugin.version)}</option>)}</select></label>}
      <dl><dt>Stored result</dt><dd>{source.rows} {source.rows===1?"row":"rows"} · {source.columns.length} {source.columns.length===1?"column":"columns"} · first row {source.firstRow}</dd></dl>
      {review && <><h3>{safeLabel(review.plugin.name)}</h3><dl><dt>Output file</dt><dd>{safeLabel(review.destination)}</dd><dt>Formatter input</dt>
        <dd>{review.inputBytes} bytes from this cached page</dd></dl><p>The reviewed native formatter will receive the column definitions and typed values.</p>
        <details><summary>Included columns</summary><dl>{review.columns.map((c,i)=><div key={i}><dt>{safeLabel(c.name)}</dt><dd>{safeLabel(c.nativeType)}</dd></div>)}</dl></details>
        <details><summary>Formatter identity and fingerprint</summary><PluginIdentity info={review.plugin}/></details>
        <button className="port-button" disabled={busy} onClick={()=>setReview(null)}>Change export choice</button></>}</>}
  </TableDialog>;
}
