import { invoke, useOnScreen } from "./native";
import {useCallback,useEffect,useRef,useState} from "react";
import type {PortableJob,PortableWorkspaceView,ScheduleReview,ScheduleRun,ScheduleView} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {ExactDisclosureBody} from "./exact-disclosure-body";
import {nativeMessage} from "./sql-native";
import {TableDialog} from "./table-forms";
import "./portable-workspace.css";
import "./schedule-workspace.css";

const label=(s:string)=>catalogText(s).text;
const phases:Record<string,string>={historical:"Local history",inactive:"Inactive",active:"Active on this device",suspended:"Review required",disabled:"Disabled",
  running:"Running",cancelling:"Cancelling",completed:"Completed",failed:"Failed",cancelled:"Cancelled",missed:"Skipped while closed or asleep",
  overlap:"Skipped overlapping run",uncertain:"Outcome unconfirmed",skipped:"Skipped",pending:"Waiting"};
const stepNames:Record<string,string>={snapshot:"Capture schema snapshot",backup:"Back up database",verify:"Verify archive contents"};
const descriptions:Record<string,string>={snapshot:"Read the selected PostgreSQL schema.",backup:"Create a new PostgreSQL custom archive in the local output folder.",verify:"Read the archive table of contents with pg_restore --list."};
function when(value:string|null,zone:string){
  if(!value)return "—";
  try{return new Intl.DateTimeFormat(undefined,{timeZone:zone,dateStyle:"medium",timeStyle:"long"}).format(new Date(value));}
  catch{return label(value);}
}
function frequency(review:ScheduleReview){
  const daily=/^(\d+) (\d+) \* \* \*$/.exec(review.cron);
  return daily ? "Every day at "+daily[2].padStart(2,"0")+":"+daily[1].padStart(2,"0") : label(review.cron);
}
function Steps({review,run}:{review:ScheduleReview;run?:ScheduleRun}){
  const steps=run?.steps.length ? run.steps : ["snapshot","backup","verify"].map((id,i)=>({id,phase:"",detail:descriptions[id],exitCode:null,sqlstate:null,order:i}));
  return <section className="port-card"><header><h2>Job steps</h2><p>Run in dependency order · stop on failure</p></header>
    <ol className="sched-steps">{steps.map((s,i)=><li key={s.id}><span aria-hidden="true" className={"sched-dot "+(s.phase==="completed"?"done":s.phase==="running"?"working":"")}/>
      <div><b>{stepNames[s.id] ?? label(s.id)}</b><p>{label(s.detail || descriptions[s.id] || "")}</p>
      {s.sqlstate && <p>SQLSTATE <code>{label(s.sqlstate)}</code></p>}{s.exitCode!==null && <p>Exit code {s.exitCode}</p>}</div>
      <small>{phases[s.phase] ?? (s.phase ? label(s.phase) : ["First step","After snapshot","After backup"][i])}</small></li>)}</ol>
    <div><details><summary>Portable job definition</summary><ExactDisclosureBody body={review.definition} multiline/></details></div></section>;
}
function Job({workspace,jobId,active}:{workspace:PortableWorkspaceView;jobId:string;active:boolean}){
  const [data,setData]=useState<ScheduleView|null>(null),[error,setError]=useState(""),[busy,setBusy]=useState(false);
  const [screen,setScreen]=useState<"overview"|"review">("overview"),[runId,setRunId]=useState(""),[consent,allow]=useState("");
  const [decision,setDecision]=useState<"disable"|"cancel"|null>(null);
  const [history,setHistory]=useState<{id:string,review?:ScheduleReview,error?:string}|null>(null),[attempt,retry]=useState(0);
  const generation=useRef(0),pending=useRef(false),reading=useRef(false),live=useRef(true);
  const workspaceId=workspace.id;
  useEffect(()=>{
    if(!active || !runId)return;
    let current=true;setHistory(null);
    void invoke<ScheduleReview>("schedule_run_review",{workspaceId,jobId,runId}).then(value=>{
      if(value.workspaceId!==workspaceId || value.jobId!==jobId)throw Error("The original definition belongs to a different job.");
      if(current)setHistory({id:runId,review:value});
    }).catch(e=>{if(current)setHistory({id:runId,error:nativeMessage(e,"Could not read the original job definition.")});});
    return ()=>{current=false;};
  },[active,workspaceId,jobId,runId,attempt]);
  const obtain=useCallback(async(command:string,args:Record<string,unknown>={})=>{
    const v=await invoke<ScheduleView|null>(command,{workspaceId,jobId,...args});
    if(v && (v.review.workspaceId!==workspaceId || v.review.jobId!==jobId || !Array.isArray(v.runs)))throw Error("The receipt belongs to a different schedule.");
    return v;
  },[workspaceId,jobId]);
  const refresh=useCallback(async()=>{
    if(reading.current || pending.current)return;
    reading.current=true;const seq=++generation.current;
    try{const v=await obtain("schedule_view");if(live.current && seq===generation.current){setData(v);setError("");}}
    catch(e){if(live.current && seq===generation.current){setData(null);setError(nativeMessage(e,"Could not read this schedule."));}}
    finally{reading.current=false;}
  },[obtain]);
  const onScreen=useOnScreen();
  useEffect(()=>{live.current=true;if(!onScreen)return;if(active)void refresh();
    const check=()=>{if(active && document.visibilityState==="visible")void refresh();};
    const timer=setInterval(check,1500);window.addEventListener("focus",check);
    return ()=>{live.current=false;generation.current++;clearInterval(timer);window.removeEventListener("focus",check);};
  },[active,onScreen,refresh]);
  const apply=async(cmd:string,args:Record<string,unknown>,success?:()=>void)=>{
    if(pending.current)return;pending.current=true;generation.current++;setBusy(true);setError("");allow("");
    try{const next=await obtain(cmd,args);if(live.current && next){setData(next);success?.();}}
    catch(e){try{const v=await obtain("schedule_view");if(live.current)setData(v);}catch{if(live.current)setData(null);}
      if(live.current)setError(nativeMessage(e,"The action was not confirmed. Check the current local receipt."));}
    finally{pending.current=false;if(live.current)setBusy(false);}
  };
  if(!data)return <div className="port-surface"><h1>Jobs and schedules</h1><p role="status">{error || "Reading the local schedule…"}</p>{error && <button className="port-button" onClick={()=>void refresh()}>Refresh schedule</button>}</div>;
  const {review:r}=data,available=!workspace.problem && !workspace.trustProblem && workspace.trusted && r.trusted && !!r.authorityId && !!r.profile &&
    r.workspaceFingerprint===workspace.fingerprint && workspace.files.some(f=>f.path===r.path && f.kind==="job" && f.contents===r.definition);
  const reviewed=data.reviewId ?? "",run=data.runs.find(item=>item.id===runId),historical=data.phase==="historical",enabled=data.phase==="active" || historical && !!data.activationId;
  const original=history?.id===runId ? history.review : undefined;
  const historyIssue=history?.id===runId ? history.error : undefined;
  const runZone=original?.timezone ?? "UTC";
  const localOutput=!!data.outputFolder;
  const ongoing=run && ["running","cancelling"].includes(run.phase);
  const showDefinition=()=>{setScreen("overview");setRunId("");allow("");setDecision(null);};
  return <div className="port-surface"><div className="port-crumb">Workspace / {label(workspace.name)} / Jobs and schedules</div>
    <header className="port-title"><h1>{run ? "Run receipt" : screen==="review" ? "Review schedule activation" : label(r.name)}</h1>
    <span>{phases[run?.phase ?? data.phase] ?? label(run?.phase ?? data.phase)}</span></header>
    <p className="port-lead">{run ? original ? label(original.name) : "Scheduled occurrence" : "Capture schema metadata, create a local backup and verify that its archive contents can be read."}</p>
    {error && <p className="port-note" role="status">{error}</p>}{!run && data.reason && <p className="port-note" role="status">{label(data.reason)}</p>}
    <div className="port-layout">{run && !original ? <section className="port-card"><header><h2>Original job definition</h2></header><div>
      <p role="status">{historyIssue || "Reading the definition used for this run…"}</p>
      {historyIssue && <button className="port-button" onClick={()=>retry(n=>n+1)}>Retry original definition</button>}</div></section> : <Steps review={original ?? r} run={run}/>}
    {run ? <section className="port-card"><header><h2>Run on this device</h2><p>{label(runZone)}</p></header>
      <div><p>{run.reason && label(run.reason)}</p><dl><dt>Scheduled occurrence</dt><dd>{when(run.occurrence,runZone)}</dd><dt>Run</dt><dd>{label(run.id)}</dd>
      <dt>Started</dt><dd>{when(run.startedAt,runZone)}</dd><dt>Finished</dt><dd>{when(run.endedAt,runZone)}</dd>{run.archive && <><dt>Archive</dt><dd>{label(run.archive)}</dd></>}</dl></div>
      <footer><button className="port-button" onClick={showDefinition}>Back to schedule</button>{ongoing && <button className="port-button" disabled={busy || run.phase==="cancelling"} onClick={()=>setDecision("cancel")}>Cancel run…</button>}
      {run.phase==="uncertain" && <button className="port-button" disabled={busy} onClick={()=>void apply("schedule_verify",{runId:run.id})}>Check output</button>}</footer></section> :
    screen==="review" && !enabled ? <section className="port-card"><header><h2>Activate on this device</h2><p>{frequency(r)} · {label(r.timezone)}</p></header>
      <div><dl><dt>Workspace reference</dt><dd>{label(r.reference)}</dd><dt>Saved profile</dt><dd>{r.profile ? label(r.profile.name)+" · revision "+r.profile.revision : "Unresolved"}</dd>
      <dt>Database</dt><dd>{r.profile ? label(r.profile.database) : "Unresolved"}</dd><dt>Backup output folder</dt><dd>{data.outputFolder ? label(data.outputFolder) : "Choose a folder on this device."}</dd></dl>
      <button className="port-button" disabled={!available || busy} onClick={()=>void apply("schedule_choose_output",{fingerprint:r.workspaceFingerprint})}>{localOutput?"Change local folder…":"Choose local folder…"}</button>
      <details><summary>Reviewed job fingerprint</summary><code>{label(r.jobFingerprint)}</code></details></div>
      <div><label className="port-check"><input type="checkbox" disabled={!reviewed || !localOutput || !available || busy} checked={!!reviewed && consent===reviewed}
      onChange={e=>allow(e.target.checked?reviewed:"")}/>Allow this job to run on this schedule while DataStratum is open.</label></div>
      <footer><button className="port-button" onClick={showDefinition} disabled={busy}>Back to definition</button>
      <button className="port-button port-primary" disabled={!available || busy || !reviewed || consent!==reviewed || !localOutput}
      onClick={()=>void apply("schedule_enable",{reviewId:reviewed,fingerprint:r.workspaceFingerprint,consent:true},showDefinition)}>Enable schedule</button></footer></section> :
    <section className="port-card"><header><h2>Schedule on this device</h2><p>{label(r.path)}</p></header><div><dl><dt>Schedule</dt><dd>{frequency(r)}</dd>
      <dt>Time zone</dt><dd>{label(r.timezone)}</dd><dt>Missed or overlapping occurrence</dt><dd>Skip</dd><dt>Availability</dt><dd>Desktop open or minimized</dd>
      {data.nextAt && <><dt>Next occurrence</dt><dd>{when(data.nextAt,r.timezone)}</dd></>}</dl>
      {!historical && !available && <p>Review the workspace trust and local profile mapping before enabling this schedule.</p>}</div>
      <footer>{enabled ? <button className="port-button" disabled={busy || !data.activationId} onClick={()=>setDecision("disable")}>Disable schedule…</button> : !historical &&
        <button className="port-button port-primary" disabled={!available || busy} onClick={()=>{allow("");setScreen("review");}}>Review activation…</button>}</footer></section>}</div>
    {!run && screen==="overview" && <section className="port-card sched-history"><header><h2>Run history</h2><p>Local receipts · {label(r.timezone)}</p></header>
      <div>{data.runs.length ? <table><thead><tr><th>Scheduled</th><th>Outcome</th><th>Run receipt</th></tr></thead><tbody>{data.runs.map(item=><tr key={item.id}>
      <td>{when(item.occurrence,r.timezone)}</td><td>{phases[item.phase] ?? label(item.phase)}</td><td><button className="port-button" onClick={()=>setRunId(item.id)}>View receipt</button></td></tr>)}</tbody></table> : <p>No occurrences recorded on this device.</p>}</div></section>}
    {((decision==="disable" && enabled) || (decision==="cancel" && ongoing)) && <TableDialog compact title={decision==="disable"?"Disable this schedule?":"Cancel this run?"}
      close={()=>setDecision(null)} footer={<><button autoFocus className="port-button" onClick={()=>setDecision(null)}>Go back</button>
      <button className="port-button port-primary" onClick={()=>{setDecision(null);if(decision==="disable" && data.activationId)void apply("schedule_disable",{activationId:data.activationId},showDefinition);
        else if(run)void apply("schedule_cancel",{runId:run.id});}}>{decision==="disable"?"Disable schedule":"Cancel run"}</button></>}>
      <p>{decision==="disable"?"End future scheduled starts on this device. Existing receipts stay available.":"Ask the worker to stop and wait for its final status."}</p></TableDialog>}
    </div>;
}
export default function ScheduleWorkspace({workspace,active}:{workspace:PortableWorkspaceView;active:boolean}){
  const jobs=workspace.jobs ?? [],[choice,setChoice]=useState("");
  const [local,setLocal]=useState<PortableJob[]>([]),[after,setAfter]=useState<string|null>(null),[issue,setIssue]=useState(""),[loading,setLoading]=useState(false);
  const serial=useRef(0),pending=useRef(false);
  const read=useCallback(async(cursor:string|null)=>{
    const id=++serial.current;pending.current=true;setLoading(true);
    try{
      const page=await invoke<PortableJob[]>("schedule_history_jobs",{workspaceId:workspace.id,after:cursor});
      if(!Array.isArray(page) || page.length>32 || page.some(j=>!j.id || !j.name) || cursor && page.some(j=>j.id===cursor))throw Error("Invalid history page.");
      if(id===serial.current){
        setLocal(old=>cursor ? [...old,...page.filter(j=>!old.some(item=>item.id===j.id))] : page);
        setAfter(page.length===32 ? page[page.length-1].id : null);setIssue("");
      }
    }catch(e){if(id===serial.current)setIssue(nativeMessage(e,"Local schedule history could not be read."));}
    finally{if(id===serial.current){setLoading(false);pending.current=false;}}
  },[workspace.id]);
  useEffect(()=>{if(active)void read(null);return ()=>{serial.current++;pending.current=false;};},[active,workspace.fingerprint,workspace.problem,read]);
  const previous=local.filter(j=>!jobs.some(v=>v.id===j.id)),all=[...jobs,...previous];
  const selected=all.find(j=>j.id===choice) ?? all[0];
  return <div className="port-scroll">{(all.length>1 || previous.length>0) && <label className="sched-selector">Workspace job<select aria-label="Workspace job" value={selected.id} onChange={e=>setChoice(e.target.value)}>
    {jobs.length>0 && <optgroup label="Current definitions">{jobs.map(j=><option key={j.id} value={j.id}>{label(j.name)}</option>)}</optgroup>}
    {previous.length>0 && <optgroup label="Earlier jobs on this device">{previous.map(j=><option key={j.id} value={j.id}>{label(j.name)} · {label(j.id)}</option>)}</optgroup>}</select></label>}
    {issue && <p className="port-note" role="status">{issue} <button className="port-button" disabled={loading} onClick={()=>void read(after)}>Retry schedule history</button></p>}
    {after && !issue && <button className="port-button" disabled={loading} onClick={()=>{if(!pending.current)void read(after);}}>Load more local schedules</button>}
    {selected ? <Job key={JSON.stringify([workspace.id,selected.id,workspace.fingerprint])} workspace={workspace} jobId={selected.id} active={active}/> :
    <div className="port-surface"><h1>Jobs and schedules</h1><p>{loading ? "Reading local schedule history…" : "This workspace has no job definitions."}</p></div>}</div>;
}
