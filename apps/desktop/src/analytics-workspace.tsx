import { useLocalNavigation } from "./workbench-navigation";
import {shortcutAria,useWorkbenchShortcuts} from "./workbench-shortcuts";
import {useCallback,useContext,useEffect,useLayoutEffect,useRef,useState,type CSSProperties} from "react";
import { WorkspaceKey } from "./native";
import {analytics,analyticsError,type AnalyticsConfig,type AnalyticsDataset,type AnalyticsDefinition,type AnalyticsReview,
  type AnalyticsSelection,type AnalyticsSnapshot,type DuckdbSourceKind} from "./analytics-native";
import {AnalyticsDialog,CopyReview,DatasetDetails,SaveDefinition} from "./analytics-dialogs";
import {defaultConfig,JoinForm,sameConfig} from "./analytics-join";
import {JoinResult} from "./analytics-results";
import {running,useAnalyticsWorkspace} from "./use-analytics-workspace";
import {DocumentTabs,WorkspacePresentation} from "./workspace-documents";
import {Icon} from "./icons";
import {byteSize,exactCount} from "./export-formats";
import "./analytics.css";

/** Rows copied so far, against the rows the source's metadata reported. */
function copyProgress(job:{copiedRows?:string;expectedRows?:string}) {
  const copied=job.copiedRows ?? "0";
  if(!job.expectedRows)return `${exactCount(copied)} rows copied into the workspace file.`;
  const expected=BigInt(job.expectedRows),done=BigInt(copied);
  const percent=expected>0n?Number((done*100n)/expected):100;
  return `${exactCount(copied)} of about ${exactCount(job.expectedRows)} rows copied (${Math.min(percent,100)}%).`;
}

type Props={workspaceId:string|null;documentOpen:boolean;reopen:()=>void;opened:(id:string)=>void;closed:()=>void;exit:()=>void};
const kinds=["parquet","database"] as const;
const names={parquet:"Parquet file",database:"DuckDB database"};
const aliases={parquet:"samples",database:"regions"};
const isCompact=()=>window.matchMedia("(max-width:760px)").matches;
type Dialog={kind:"copy";selection:AnalyticsSelection}|{kind:"detail";dataset:AnalyticsDataset}|{kind:"save"}|{kind:"close"};

export default function AnalyticsWorkbench({workspaceId,documentOpen,reopen,opened,closed,exit}:Props) {
  const shared = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  const [definitions,setDefinitions]=useState<AnalyticsDefinition[]>([]),[listError,setListError]=useState("");
  const [dialog,setDialog]=useState<Dialog|null>(null),[side,setSide]=useState(()=>!isCompact());
  const [pending,setPending]=useState(false),[message,setMessage]=useState(""),[modalError,setModalError]=useState("");
  const [edited,setEdited]=useState<{config:AnalyticsConfig;invalidatedJob:string|null}|null>(null);
  const gate=useRef(false),live=useRef(true),heading=useRef<HTMLHeadingElement>(null),listRequest=useRef(0);
  const openAttempt=useRef<{id:string;definitionId:string|null}|null>(null);
  const saveAttempt=useRef<{id:string;name:string;jobId:string}|null>(null);
  const {snapshot,refresh,accept,unconfirmed,matches}=useAnalyticsWorkspace(workspaceId,closed);
  const job=snapshot?.job,active=running(snapshot);
  const busy=pending||active||!!unconfirmed;
  const left=snapshot?.datasets.find(d=>d.kind==="parquet"),right=snapshot?.datasets.find(d=>d.kind==="database");
  const config=edited?.config ??snapshot?.output?.config ??snapshot?.definition?.config ?? (left && right?defaultConfig(left,right):null);
  const output=job?.state==="completed" && job.operation==="join" && snapshot?.output && config && sameConfig(snapshot.output.config,config)
    && edited?.invalidatedJob!==job.id && !unconfirmed?snapshot.output:null;
  const showSide=()=>setSide(s=>!s);
  const keys=useWorkbenchShortcuts({side:showSide});
  useEffect(()=>{live.current=true;return ()=>{live.current=false;};},[]);
  const loadDefinitions=useCallback(async()=>{
    const ticket=++listRequest.current;
    try {const all=await analytics.list();if(live.current && ticket===listRequest.current){setDefinitions(all);setListError("");}}
    catch(e){if(live.current && ticket===listRequest.current)setListError(analyticsError(e));}
  },[]);
  useEffect(()=>{void loadDefinitions();},[loadDefinitions]);
  useLayoutEffect(()=>{
    setDialog(null);setEdited(null);setMessage("");setModalError("");saveAttempt.current=null;
    heading.current?.focus();
  },[workspaceId]);
  useEffect(()=>{if(documentOpen && (!shared || shared.active))heading.current?.focus({preventScroll:true});},[documentOpen,shared?.active]);
  useEffect(()=>{
    const narrow=window.matchMedia("(max-width:760px)");const changed=()=>setSide(!narrow.matches);
    narrow.addEventListener("change",changed);return ()=>narrow.removeEventListener("change",changed);
  },[]);
  async function operate(work:()=>Promise<void>) {
    if(gate.current)return;
    gate.current=true;setPending(true);setMessage("");setModalError("");
    try {await work();} catch(e){if(live.current)setMessage(analyticsError(e));}
    finally {gate.current=false;if(live.current)setPending(false);}
  }
  function open(definitionId:string|null) {
    if(workspaceId)return;
    void operate(async()=>{
      const request=openAttempt.current?.definitionId===definitionId?openAttempt.current.id:crypto.randomUUID();
      openAttempt.current={id:request,definitionId};
      let s:AnalyticsSnapshot;
      try {s=await analytics.open(request,definitionId,workspace);}
      catch(error) {
        if (error && typeof error === "object" && "kind" in error) throw error;
        const current = await analytics.context(workspace);
        if (current.state !== "analytics") throw error;
        // Replay the same admission so the host verifies both the request and the definition.
        s = await analytics.open(request, definitionId, workspace);
        if (s.workspaceId !== current.workspaceId) throw Error("The open analytics workspace changed.");
      }
      if(!s.workspaceId || !live.current)return;
      openAttempt.current=null;opened(s.workspaceId);if(isCompact())setSide(false);
    });
  }
  function choose(kind:DuckdbSourceKind) {
    if(!workspaceId || busy || snapshot?.datasets.some(d=>d.kind===kind))return;
    const owner=workspaceId;
    void operate(async()=>{
      const selection=await analytics.select(owner,kind);
      if(!selection){if(matches(owner))setMessage("File selection cancelled.");return;}
      if(!matches(owner) || selection.kind!==kind || !selection.selectionId){
        if(selection.selectionId)await analytics.release(owner,selection.selectionId);return;
      }
      setDialog({kind:"copy",selection});if(isCompact())setSide(false);
    });
  }
  function dismissCopy(selection:AnalyticsSelection) {
    if(!workspaceId)return;
    void operate(async()=>{
      try {await analytics.release(workspaceId,selection.selectionId);}
      catch(e){if(matches(workspaceId)){setModalError(analyticsError(e));}return;}
      if(matches(workspaceId))setDialog(null);
    });
  }
  async function start(operation:"copy"|"join",dispatch:(request:string)=>Promise<AnalyticsSnapshot>) {
    if(!workspaceId || busy)return;
    const owner=workspaceId,id=crypto.randomUUID();
    await operate(async()=>{
      let next:AnalyticsSnapshot|null;
      try {next=await dispatch(id);}
      catch(e){
        next=await refresh(true);
        if(next?.job?.id!==id){if(matches(owner)){setMessage(analyticsError(e));if(operation==="copy")setModalError(analyticsError(e));}return;}
      }
      if(!matches(owner))return;
      if(next?.workspaceId!==owner || next.job?.id!==id || next.job.operation!==operation){
        setMessage("The native job could not be confirmed. Check workspace status before starting again.");
        await refresh();return;
      }
      accept(next);setDialog(null);
    });
  }
  function copy(review:AnalyticsReview,alias:string) {
    return start("copy",id=>analytics.copy(workspaceId!,id,review.reviewId,alias));
  }
  function cancel() {
    if(!workspaceId || !job || !active)return;
    const owner=workspaceId,id=job.id;
    void operate(async()=>{
      try {const next=await analytics.cancel(owner,id);if(next.workspaceId===owner && next.job?.id===id)accept(next);}
      catch(e){const next=await refresh(true);if(matches(owner) && (!next || (next.job?.id===id && next.job.state==="running")))throw e;}
    });
  }
  function close() {
    if(!workspaceId || active)return;
    const id=workspaceId;
    void operate(async()=>{
      try {await analytics.close(id);}
      catch(e){const native=await analytics.context(workspace);if(native.state!=="disconnected")throw e;}
      if(matches(id))closed();
    });
  }
  function save(name:string) {
    if(!workspaceId || !job || !output || !config || busy)return;
    const owner=workspaceId,jobId=job.id;
    void operate(async()=>{
      const old=saveAttempt.current;
      const id=old?.name===name && old.jobId===jobId?old.id:crypto.randomUUID();
      saveAttempt.current={id,name,jobId};
      try {
        const saved=await analytics.save(owner,id,name,jobId);
        if(!matches(owner))return;
        setDefinitions(items=>[saved,...items.filter(d=>d.id!==saved.id)]);saveAttempt.current=null;
        setDialog(null);setMessage("Definition saved to Local workspace.");void loadDefinitions();void refresh();
      } catch(e){if(matches(owner))setModalError(analyticsError(e));}
    });
  }
  const restored=snapshot?.definition;
  const showDetail=(dataset:AnalyticsDataset)=>{setDialog({kind:"detail",dataset});if(isCompact())setSide(false);};
  const closeDialog=()=>{if(!pending){setDialog(null);setModalError("");}};
  const title="Join DuckDB & Parquet";
  const completedCopy=job?.operation==="copy" && job.state==="completed"?snapshot?.datasets.find(d=>d.kind===job.kind):null;
  const jobNote=job?.message || (completedCopy?`Copied ${completedCopy.rows} rows into ${completedCopy.alias}. The source file was released.`:
    job?.state==="cancelled"?"Operation cancelled.":job?.state==="failed"?"The operation failed.":null);
  const localNav = useLocalNavigation(!shared, side, setSide, { unavailable: "Configure the join in this workspace or open a separate SQL connection." });
  return <>{!documentOpen && !shared && <div className="window-workspace-empty"><h2>Local analytics</h2><button className="text-action" onClick={reopen}>Open local analytics</button></div>}
    <div ref={localNav.root} className="workbench analytics-shell" data-guide="analytics" hidden={!documentOpen} data-shared-explorer={!!shared && !side} style={{"--side-width":side?"214px":"0px"} as CSSProperties}>
    {localNav.rail}
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/>
      <span className="workspace-name"><Icon name="workspace"/> Local workspace</span><div className="header-actions">
        <button className="icon-button" aria-label="Toggle Explorer" aria-keyshortcuts={shortcutAria(keys.side)} aria-controls="analytics-nav" aria-expanded={shared?.explorerOpen ?? side} onClick={shared ? shared.toggleExplorer : showSide}><Icon name="side"/></button></div></header>
    <aside className="side-panel" id="analytics-nav" hidden={!side} aria-label="Workspace navigation">{localNav.panel || <>
      <div className="side-heading"><h1>Explorer</h1></div><h2 className="side-section">Analytics</h2>
      <div className="an-project"><span className="server-icon"><Icon name="workspace"/></span><div><b>Local analytics</b><small>DuckDB · {snapshot?.storage?"Workspace file":"In memory"}</small></div></div>
      {workspaceId ? snapshot?.datasets.length?snapshot.datasets.map(d=><button key={d.kind} className="tree-item an-nav-copy" onClick={()=>showDetail(d)} disabled={!!unconfirmed}>
        <Icon name="table"/><bdi>{d.alias}</bdi><small>{d.rows} rows</small></button>):<p className="an-side-note">No dataset copies</p>:
        <button className="tree-item" disabled={pending} onClick={()=>open(null)}><Icon name="plus"/>New workspace</button>}
      <h2 className="side-section an-rule">Saved definitions</h2>
      {!definitions.length && !listError && <p className="an-side-note">None saved</p>}
      {definitions.map(d=><button key={d.id} className="tree-item" disabled={pending || !!workspaceId} onClick={()=>open(d.id)}><Icon name="code"/><bdi>{d.name}</bdi></button>)}
      {listError && <p className="an-side-note" role="alert">{listError} <button className="text-action" onClick={()=>void loadDefinitions()}>Retry definitions</button></p>}
    </>}</aside>
    <main className="workspace-main" aria-label="DuckDB local analytics">{localNav.notice}{documentOpen && <DocumentTabs label="Documents"><div className="table-doc-tab">
      <button id="analytics-tab" className="editor-tab an-tab" role="tab" aria-selected tabIndex={0}><Icon name="activity"/>Local analytics</button>
      {(shared || workspaceId) && <button className="table-close-tab" data-keep-workspace aria-label="Close local analytics" disabled={pending} onClick={exit}><Icon name="close"/></button>}
      </div></DocumentTabs>}
      <div className="an-body">
        <header className="an-header"><div><p className="an-crumb">Local workspace</p><h1 ref={heading} tabIndex={-1}>{title}</h1><p>Join local copies and chart grouped totals.</p></div>
          <div className="an-actions">{workspaceId?<><button className="an-button" disabled={busy||!output} onClick={()=>{setModalError("");setDialog({kind:"save"});}}>Save definition</button>
            <button className="an-button quiet" disabled={pending || active} onClick={()=>setDialog({kind:"close"})}>Close workspace</button></>:
            <button className="an-button quiet" disabled={pending} onClick={exit}>Back to Explorer</button>}</div>
        </header>
        {message && <p className="an-notice" role="status">{message}</p>}
        {unconfirmed && <div className="an-notice warning" role="alert">{unconfirmed}<button className="an-button" onClick={()=>void refresh()}>Check workspace status</button></div>}
        {!workspaceId ? <><div className="an-section"><h2>Workspaces</h2></div>
          <button className="an-button primary" disabled={pending} onClick={()=>open(null)}>New analytics workspace</button>
          {definitions.length>0 && <><div className="an-section"><h2>Saved definitions</h2></div><div className="an-definitions">
            {definitions.map(d=><button className="an-button" key={d.id} disabled={pending} aria-label={"Open "+d.name} onClick={()=>open(d.id)}>{d.name}</button>)}</div></>}
        </>:!snapshot ? !unconfirmed && <p className="an-blank" role="status">Reading workspace…</p>:<>
          {restored && !snapshot.datasets.length && <p className="an-notice" role="status">{restored.name} · Choose and copy both inputs to run this definition.</p>}
          <div className="an-section"><h2>Dataset copies</h2><small>Session only</small></div>
          <div className="an-sources">{kinds.map(kind=>{
            const d=snapshot.datasets.find(d=>d.kind===kind);
            return <div className={"an-copy"+(d?"":" empty")} key={kind}><span className="server-icon"><Icon name={kind==="database"?"database":"table"}/></span>
              {d?<><div><button className="an-name" aria-label={"View dataset details for "+d.alias} aria-haspopup="dialog" disabled={!!unconfirmed} onClick={()=>showDetail(d)}><bdi>{d.alias}</bdi> <span>Details</span></button>
                <small><bdi>{d.name}{d.table?" · main."+d.table:""}</bdi></small></div><span className="an-count">{exactCount(d.rows)} rows</span></>:
                <button className="text-action" disabled={busy} onClick={()=>choose(kind)}>Choose {names[kind]}</button>}
            </div>;
          })}</div>
          {active && job && <section className="an-notice" aria-label="Current operation"><div role="status"><strong>{job.state==="cancelling"?"Cancellation requested":job.operation==="copy"?"Copying dataset":"Running join"}</strong>
            <p>{job.state==="cancelling"?"Waiting for the native operation to finish.":job.operation==="copy"?copyProgress(job):"Reading both workspace copies."}</p></div>
            <button className="an-button" onClick={cancel} disabled={pending || job.state==="cancelling" || !!unconfirmed}>Cancel</button></section>}
          {!active && jobNote && <p className={"an-notice"+(job?.state==="failed"?" warning":"")} role="status">{jobNote}</p>}
          {left && right && config ? <JoinForm key={output?"settings-"+job?.id:"configure"} left={left} right={right} config={config} busy={busy} output={output}
            change={c=>setEdited({config:c,invalidatedJob:job?.id??null})} run={()=>void start("join",id=>analytics.join(workspaceId,id,config))}/>:
            <p className="an-blank">Copy both inputs to configure the join.</p>}
          {output && <JoinResult key={"result-"+job?.id} result={output}/>}
        </>}
      </div>
    </main>
    <footer className="status-bar" aria-label="Session status"><span className="status-field"><Icon name="session"/>{workspaceId?"Temporary workspace":"Local workspace"}</span>
      {workspaceId && <span>{snapshot?.datasets.length??0} dataset copies</span>}
      {snapshot?.storage && <span title="Disk used by the workspace file, its log and spill files, against its budget">{byteSize(snapshot.storage.usedBytes)} of {byteSize(snapshot.storage.budgetBytes)} disk</span>}<span className="session-status">DuckDB {snapshot?.duckdbVersion}</span></footer>
    {dialog?.kind==="copy" && workspaceId && <CopyReview workspaceId={workspaceId} selection={dialog.selection}
      initialAlias={restored?.inputs.find(i=>i.kind===dialog.selection.kind)?.alias??aliases[dialog.selection.kind]}
      fixedAlias={!!restored} datasets={snapshot?.datasets??[]} busy={pending} disabled={!!unconfirmed} copy={copy} close={()=>dismissCopy(dialog.selection)} error={modalError||unconfirmed}/>}
    {dialog?.kind==="detail" && !unconfirmed && <DatasetDetails dataset={dialog.dataset} close={closeDialog}/>}
    {dialog?.kind==="save" && config && <SaveDefinition defaultName={restored?.name??"Totals by "+config.group} save={save} close={closeDialog} busy={pending} disabled={!!unconfirmed} error={modalError||unconfirmed}/>}
    {dialog?.kind==="close" && <AnalyticsDialog title="Close analytics workspace?" close={closeDialog}>
      <p>Closing discards the temporary dataset copies and results. Your source files and saved definitions stay on disk.</p>
      {message && <p role="alert">{message}</p>}
      <div className="an-actions"><button autoFocus className="an-button" disabled={pending} onClick={closeDialog}>Keep open</button>
        <button className="an-button primary" disabled={pending} onClick={close}>Close workspace</button></div></AnalyticsDialog>}
  </div></>;
}
