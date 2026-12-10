import {useEffect,useRef,useState} from "react";
import type {PortableDraft,PortableWorkspaceView} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {ExactDisclosureBody} from "./exact-disclosure-body";
import {useOnScreen,type Target} from "./native";
import {compatible,onMapping,portableApi,type WorkspaceReference} from "./portable-workspace-native";
import type {PortableController} from "./use-portable-workspace";
import "./portable-workspace.css";

const show=(value:string)=>catalogText(value).text;
const driver=(value:string)=>value==="postgresql" ? "PostgreSQL" : show(value);
const environment=(value:string)=>show(value.charAt(0).toUpperCase()+value.slice(1));
type Props={store:PortableController;target:Target|null;active:boolean;accept:(target:Target)=>void;
  disconnect:(target:Target)=>Promise<boolean>;receive:(read:()=>Promise<PortableDraft>,name:string)=>Promise<boolean>;openSchedules?:()=>void};
function FileList({view,path,select}:{view:PortableWorkspaceView;path:string;select:(path:string)=>void}){
  const file=view.files.find(f=>f.path===path);
  return <section className="port-card"><header><h2>Portable files</h2><p>{show(view.folder)} · version {view.version}</p></header>
    <div className="port-files">{view.files.map(f=><button key={f.path} aria-pressed={path===f.path} onClick={()=>select(f.path)}>
      <strong>{show(f.path)}</strong><small>{{manifest:"Manifest",reference:"Reference",sql:"SQL",job:"Job",model:"Model",snapshot:"Snapshot",migration:"Migration",chart:"Chart",document:"Document"}[f.kind]}</small></button>)}</div>
    {file && <div><h3>{show(file.path)}</h3><ExactDisclosureBody body={file.contents} multiline/></div>}</section>;
}
function Connection({r,connected,resolve,locked}:{r:WorkspaceReference;connected:boolean;resolve:()=>void;locked:boolean}){
  return <div><h3>Connection on this device</h3><p><code>{show(r.id)}</code> · {driver(r.driver)} · {environment(r.environment)}</p>
    <dl><dt>Saved profile</dt><dd>{r.mapping ? show(r.mapping.name)+" · revision "+r.mapping.revision : "Unresolved"}</dd>
      {r.mapping && <><dt>Database</dt><dd>{show(r.mapping.database)}</dd><dt>Session</dt><dd>{connected?"Connected":"Disconnected"}</dd></>}</dl>
    <button className="port-button" disabled={locked} onClick={resolve}>{r.mapping && !r.stale ? "Review local mapping" : "Resolve connection…"}</button></div>;
}
export default function PortableWorkspace({store,target,active,accept,disconnect,receive,openSchedules}:Props){
  const {view:v,act}=store;
  const [step,setStep]=useState<"overview"|"trust"|"map">("overview"),[path,select]=useState("");
  const [extra,setExtra]=useState<{profiles:PortableWorkspaceView["profiles"];after:string|null}|null>(null);
  const [binding,setBinding]=useState(""),[choice,choose]=useState(""),[consent,allow]=useState(false);
  const title=useRef<HTMLHeadingElement>(null),entered=useRef(false);
  const id=v?.id,review=v?.fingerprint;
  const onScreen=useOnScreen();
  useEffect(()=>{
    if(!active || !id || !onScreen)return;
    void store.refresh();
    const check=()=>{if(document.visibilityState==="visible")void store.refresh();};
    const timer=setInterval(check,3000);window.addEventListener("focus",check);
    return ()=>{clearInterval(timer);window.removeEventListener("focus",check);};
  },[id,active,onScreen,store.refresh]);
  useEffect(()=>{setStep("overview");allow(false);choose("");setBinding("");},[id,review]);
  useEffect(()=>{if(entered.current)title.current?.focus();},[step]);
  const go=(s:typeof step)=>{entered.current=true;setStep(s);allow(false);choose("");};
  const realPath=v?.files.some(f=>f.path===path) ? path : v?.queries[0]?.path ?? v?.files[0]?.path ?? "";
  const query=v?.queries.find(q=>q.path===realPath);
  const ref=v?.references.find(r=>r.id===(step==="map" ? binding : query?.reference) || step!=="map" && r.path===realPath) ?? v?.references[0];
  const current=onMapping(target,ref),locked=store.busy || !store.available || !!v?.trustProblem;
  const mapped=ref?.mapping && !ref.stale;
  const tag=v?.trusted ? "Trusted on this device" : v?.changed ? "Changed · inspection only" : "Inspection only";
  const profiles=v ? [...new Map([...v.profiles,...(extra?.profiles ?? [])].map(p=>[p.id,p])).values()] : [];
  const after=extra ? extra.after : v?.profilesAfter;
  const more=()=>{if(!after)return;void act(async()=>{
    const page=await portableApi.profiles(after);
    setExtra(previous=>({profiles:[...(previous?.profiles ?? []),...page.profiles],after:page.after}));
  });};
  const selected=profiles.find(p=>JSON.stringify([p.id,p.revision])===choice);
  const resolve=()=>{if(ref){setBinding(ref.id);setExtra(null);go("map");if(ref.mapping && !ref.stale)choose(JSON.stringify([ref.mapping.id,ref.mapping.revision]));}};
  const fileList=v && <FileList view={v} path={realPath} select={select}/>;
  const next=async(fn:()=>Promise<PortableWorkspaceView>)=>{if(await act(fn))go("overview");};
  const name=!v || v.problem ? v?.problem ? "Workspace cannot be opened" : "Open a workspace" :
    step==="trust" ? "Review workspace trust" : step==="map" ? "Resolve local connection" : show(v.name);
  return <div className="port-scroll"><div className="port-surface">
    <div className="port-crumb">Workspace{v && !v.problem && <> / {show(v.name)}</>}</div>
    <header className="port-title"><h1 ref={title} tabIndex={-1}>{name}</h1>{v && !v.problem && <span>{step==="trust" ? "Local decision" : step==="map" ? "Private mapping" : tag}</span>}
      {openSchedules && v && !v.problem && store.available && step==="overview" && <button className="port-button" onClick={openSchedules}>Jobs and schedules</button>}</header>
    {v?.trustProblem && <p className="port-note" role="status">{show(v.trustProblem)}</p>}
    {store.notice && <p className="port-note" role="status">{store.notice} {!store.available && <button className="port-button" onClick={()=>void store.refresh()}>Refresh workspace</button>}</p>}
    {!v || v.problem ? <section className="port-card"><header><h2>{v?.problem ? "Workspace folder unavailable" : "Workspace folder"}</h2></header>
      <div><p>{v?.problem ? show(v.problem) : "Choose a local folder containing a versioned DataStratum workspace."}</p></div>
      <footer><button className="port-button port-primary" disabled={store.busy} onClick={store.choose}>Choose folder…</button></footer></section> :
    step==="trust" ? <><p className="port-lead">Review the exact contents before allowing this folder to supply work to DataStratum.</p>
      <div className="port-layout">{fileList}<section className="port-card"><header><h2>Trust reviewed contents</h2><p>{show(v.folder)} · {v.files.length} files</p></header>
      <div><h3>What becomes available</h3><p>A saved query can open as an unsent draft on its mapped local connection. You choose when to run it. {v.jobs?.length ? "Each imported job requires separate activation on this device." : ""}</p>
      <p>A changed file returns this workspace to inspection. Credentials and connection mappings stay on this device.</p>
      <details><summary>Reviewed contents fingerprint</summary><code>{v.fingerprint}</code></details></div>
      <div><label className="port-check"><input type="checkbox" checked={consent} disabled={locked} onChange={e=>allow(e.target.checked)}/>Trust these reviewed workspace files on this device.</label></div>
      <footer><button className="port-button" disabled={store.busy} onClick={()=>go("overview")}>Keep inspecting</button>
      <button className="port-button port-primary" disabled={locked || !consent} onClick={()=>{allow(false);void next(()=>portableApi.trust(v));}}>Trust reviewed files</button></footer></section></div></> :
    step==="map" && ref ? <><p className="port-lead">Choose which saved profile supplies this workspace connection reference on this device.</p>
    <div className="port-layout"><section className="port-card"><header><h2>Connection reference</h2><p>{show(ref.path)}</p></header>
      <div><dl><dt>Reference</dt><dd>{show(ref.id)}</dd><dt>Engine</dt><dd>{driver(ref.driver)}</dd><dt>Environment</dt><dd>{environment(ref.environment)}</dd></dl>
      <ExactDisclosureBody body={v.files.find(f=>f.path===ref.path)?.contents ?? ""} multiline/></div></section>
    <section className="port-card"><header><h2>Saved profile on this device</h2></header><div><label>Local profile<select aria-label="Local profile" value={selected?choice:""} disabled={locked} onChange={e=>choose(e.target.value)}>
      <option value="">Choose a profile</option>{profiles.map(p=><option key={p.id} value={JSON.stringify([p.id,p.revision])} disabled={!compatible(p,ref)}>
      {show(p.name)} · {driver(p.driver)} · {environment(p.environment)}</option>)}</select></label>
      {after && <button className="port-button" disabled={locked} onClick={more}>Load more profiles</button>}
      {v.profileProblem && <p role="status">{show(v.profileProblem)} <button className="port-button" onClick={()=>void store.refresh()}>Refresh profiles</button></p>}
      {selected && <dl><dt>Database</dt><dd>{show(selected.database)}</dd><dt>Saved profile</dt><dd>{show(selected.name)} · revision {selected.revision}</dd>
      <dt>Credentials</dt><dd>From the existing saved profile</dd></dl>}
      <p>Saving this mapping changes only this device. The shared file keeps its portable reference.</p></div>
      <footer><button className="port-button" disabled={store.busy} onClick={()=>go("overview")}>Back to workspace</button>
      <button className="port-button port-primary" disabled={locked || !selected || !compatible(selected,ref)} onClick={()=>{if(selected)void next(()=>portableApi.map(v,ref.id,selected));}}>Save local mapping</button></footer></section></div></> :
    <><p className="port-lead">Inspect the folder’s shared definitions and resolve its connection references on this device.</p>
      {v.changed && !v.trusted && <p className="port-note" role="status">Workspace contents changed. Review the updated files before opening another SQL draft.</p>}
      {ref?.stale && <p className="port-note" role="status">Local profile changed. Review its mapping before opening another SQL draft.</p>}
      <div className="port-layout">{fileList}<section className="port-card"><header><h2>Workspace access</h2><p>This folder on this device</p></header>
      <div><h3>Workspace trust</h3><p>{v.trusted ? "You reviewed these workspace files. Open a saved query as a draft on its connected local profile." : "You can inspect the shared files. Review their contents before enabling workspace actions."}</p>
      <button className={"port-button"+(v.trusted?"":" port-primary")} disabled={locked} onClick={()=>{if(v.trusted)void act(()=>portableApi.forget(v));else go("trust");}}>{v.trusted?"Forget workspace trust":"Review workspace trust…"}</button></div>
      {ref && <Connection r={ref} connected={current} locked={locked} resolve={resolve}/>}
      <footer>{mapped && !current && target ? <><p>{show(target.connectionName)} is connected. Disconnect it before connecting the mapped profile.</p>
        <button className="port-button" disabled={locked || !v.trusted} onClick={()=>void act(async()=>{await disconnect(target);})}>Disconnect current session…</button></> :
        mapped && !current && ref ? <button className="port-button port-primary" disabled={locked || !v.trusted} onClick={()=>void act(async()=>{accept(await portableApi.connect(v,ref));})}>Connect saved profile</button> :
        <button className="port-button port-primary" disabled={locked || !v.trusted || !current || !query} onClick={()=>{if(query && target)void act(async()=>{
          if(!await receive(()=>portableApi.draft(v,query.path,target),show(query.path.split("/").at(-1)!)))throw Error("The editor could not open on the reviewed target. Return to this workspace to try again.");
        });}}>Open as SQL draft</button>}</footer></section></div></>}
    </div></div>;
}
