import {useCallback,useEffect,useRef,useState} from "react";
import {useOnScreen} from "./native";
import type {InstalledPlugin,PluginInfo,PluginReview,PluginRun} from "../../../packages/contracts/src/index";
import {catalogText} from "./catalog-identifier";
import {plugins,runningPlugin,usePluginRuns} from "./export-plugin-native";
import {nativeMessage} from "./sql-native";
import {TableDialog} from "./table-forms";
import "./portable-workspace.css";
import "./schedule-workspace.css";

export const safeLabel=(value:string)=>catalogText(value).text;
export function PluginIdentity({info:p}:{info:PluginInfo}){
  return <dl><dt>Plugin ID</dt><dd>{safeLabel(p.id)}</dd><dt>Publisher named by the package</dt><dd>{safeLabel(p.publisher)}</dd>
    <dt>Package version</dt><dd>{safeLabel(p.version)} · protocol {p.protocol}</dd><dt>Filename extension</dt><dd>{safeLabel(p.extension)}</dd>
    <dt>Package fingerprint · SHA-256</dt><dd><code>{p.fingerprint}</code></dd>
    <dt>Signing key</dt><dd>{p.signer ? <><code>{p.signer}</code> · The package is signed with this Ed25519 key. The key comes from the package itself, so it proves the package was not changed after signing, not who the publisher is.</> : "Unsigned package"}</dd></dl>;
}
export function PluginRunStatus({run:r}:{run:PluginRun}){
  const [issue,setIssue]=useState(""),[pending,setPending]=useState(false),busy=useRef(false);
  const onScreen=useOnScreen();
  useEffect(()=>{
    if(!runningPlugin(r) || !onScreen)return;
    let live=true,reading=false;
    const read=async()=>{if(reading || document.visibilityState!=="visible")return;reading=true;
      try{await plugins.status(r.id);if(live)setIssue("");}catch{if(live)setIssue("Run status unavailable. Check the output before starting another export.");}finally{reading=false;}};
    void read();const timer=setInterval(read,800);return ()=>{live=false;clearInterval(timer);};
  },[r.id,r.phase,onScreen]);
  const states:Record<string,string>={published:"File published",running:"Formatter running",queued:"Queued",cancelling:"Cancelling",cancelled:"Cancelled",failed:"Formatter failed"};
  return <div className="plugin-run"><strong>{states[r.phase] ?? safeLabel(r.phase)}</strong>
    <p>{safeLabel(r.pluginId)} · {r.rows} rows · {r.bytes} bytes published</p>
    {r.message && <p>{safeLabel(r.message)}</p>}{issue && <p role="status">{issue}</p>}
    {["queued","running"].includes(r.phase) && <button className="port-button" disabled={pending} onClick={async()=>{if(busy.current)return;busy.current=true;setPending(true);
      try{await plugins.cancel(r.id);}catch{setIssue("Cancellation was not confirmed. Check this receipt.");}finally{busy.current=false;setPending(false);}}}>Cancel export</button>}</div>;
}
export default function ExportPlugins({active}:{active:boolean}){
  const [items,setItems]=useState<InstalledPlugin[]>([]),[candidate,setCandidate]=useState<PluginReview|null>(null),[selected,select]=useState("");
  const [remove,setRemove]=useState<PluginInfo|null>(null),[consent,allow]=useState(""),[issue,setIssue]=useState(""),[busy,setBusy]=useState(false);
  const working=useRef(false),gen=useRef(0),live=useRef(true),runs=usePluginRuns();
  const refresh=useCallback(async()=>{if(working.current)return;const seq=++gen.current;try{const next=await plugins.list();if(live.current && gen.current===seq){setItems(next);setIssue("");}}
    catch(e){if(live.current && gen.current===seq){setItems([]);setIssue(nativeMessage(e,"Could not load installed export plugins."));}}},[]);
  useEffect(()=>{live.current=true;if(active)void refresh();const check=()=>{if(active)void refresh();};window.addEventListener("focus",check);
    return ()=>{live.current=false;gen.current++;window.removeEventListener("focus",check);};},[active,refresh]);
  const act=async(fn:()=>Promise<void>)=>{
    if(working.current)return;working.current=true;gen.current++;setBusy(true);setIssue("");
    try{await fn();if(live.current)setItems(await plugins.list());}
    catch(e){if(live.current){try{setItems(await plugins.list());}catch{setItems([]);}setIssue(nativeMessage(e,"The plugin action was not confirmed. Check the installed list."));}}
    finally{working.current=false;if(live.current)setBusy(false);}
  };
  const current=items.find(i=>i.plugin.id===selected) ?? items[0],info=candidate?.plugin ?? current?.plugin;
  return <div className="port-scroll"><div className="port-surface"><div className="port-crumb">Workspace / Extensions</div>
    <header className="port-title"><h1>Export formatters</h1></header><p className="port-lead">Install a local formatter, then choose it from a PostgreSQL SQL result page.</p>
    {issue && <p className="port-note" role="status">{issue} <button className="port-button" onClick={()=>void refresh()}>Refresh installed plugins</button></p>}
    <div className="port-layout"><section className="port-card"><header><h2>Installed formatters</h2><p>This device</p></header>
      <div className="port-files">{items.map(i=><button key={i.plugin.id} aria-pressed={!candidate && current?.plugin.id===i.plugin.id} disabled={busy} onClick={()=>{setCandidate(null);select(i.plugin.id);}}>
        <strong>{safeLabel(i.plugin.name)}</strong><small>{i.enabled?"Enabled":"Disabled"}</small></button>)}</div>
      {!items.length && <div><p>No local export plugins installed.</p></div>}
      <footer><button className="port-button" disabled={busy} onClick={()=>void act(async()=>{allow("");const c=await plugins.choose();if(c && live.current)setCandidate(c);})}>Choose plugin package…</button></footer></section>
    {info && <section className="port-card"><header><h2>{candidate?"Review native formatter":safeLabel(info.name)}</h2><p>{candidate?safeLabel(info.name):"Installed package"}</p></header>
      <div><PluginIdentity info={info}/></div>{candidate ? <><div><h3>Native executable</h3>
      <p>The formatter runs in a separate process with your operating-system permissions. DataStratum sends the result page you select and publishes the returned bytes in your chosen file.</p>
      <label className="port-check"><input type="checkbox" disabled={busy} checked={consent===candidate.reviewId} onChange={e=>allow(e.target.checked?candidate.reviewId:"")}/>I trust this native formatter on this device.</label></div>
      <footer><button className="port-button" disabled={busy} onClick={()=>{setCandidate(null);allow("");}}>Discard review</button><button className="port-button port-primary" disabled={busy || consent!==candidate.reviewId}
        onClick={()=>void act(async()=>{allow("");await plugins.install(candidate);if(live.current){select(candidate.plugin.id);setCandidate(null);}})}>Install formatter</button></footer></> :
      current && <footer><button className="port-button" disabled={busy} onClick={()=>void act(async()=>{await plugins.enable(info,!current.enabled);})}>{current.enabled?"Disable formatter":"Enable formatter"}</button>
        <button className="port-button" disabled={busy} onClick={()=>setRemove(info)}>Remove formatter…</button></footer>}</section>}</div>
    {!!runs.length && <section className="port-card sched-history"><header><h2>Plugin exports</h2><p>This desktop session</p></header>
      {runs.map(r=><PluginRunStatus key={r.id} run={r}/>)}</section>}
    {remove && <TableDialog compact title="Remove this formatter?" close={()=>setRemove(null)} footer={<><button className="port-button" autoFocus onClick={()=>setRemove(null)}>Keep formatter</button>
      <button className="port-button" onClick={()=>{const p=remove;setRemove(null);void act(async()=>{await plugins.remove(p);});}}>Remove formatter</button></>}>
      <p>Remove {safeLabel(remove.name)} version {safeLabel(remove.version)} and its local installation trust.</p><code>{remove.fingerprint}</code></TableDialog>}
  </div></div>;
}
