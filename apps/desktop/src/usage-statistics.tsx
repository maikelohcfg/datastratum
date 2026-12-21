import {isTauri} from "@tauri-apps/api/core";
import {useEffect,useState} from "react";
import type {UsageEvent,UsageSentList,UsageStatisticsView} from "../../../packages/contracts/src/index";
import {Icon} from "./icons";
import {invoke} from "./native";
import {nativeMessage} from "./sql-native";
import {TableDialog} from "./table-forms";
import "./table-workspace.css";
import "./usage-statistics.css";

// Rust decides, stores and sends; the page only shows the state, sets the switch and lists
// what Rust reports as sent. It never builds an event.
const sentItems=["App version and operating system","Database engine and major version","Which features are opened","Operation size and time, in ranges","Error codes"];
const neverItems=["SQL or query text","Server, database, table or column names","Hosts, user names, file paths","Row data or error messages","Any ID for you or this computer"];

function openDocs(setIssue:(text:string)=>void){
  void invoke("usage_statistics_open_docs").catch(e=>setIssue(nativeMessage(e,"DataStratum could not open the page.")));
}

function ShareSwitch({checked,disabled,onChange}:{checked:boolean;disabled?:boolean;onChange:(value:boolean)=>void}){
  return <label className="usage-switch"><input type="checkbox" role="switch" checked={checked} disabled={disabled}
    onChange={e=>onChange(e.currentTarget.checked)}/><span>Share anonymous usage statistics</span></label>;
}

/** Shown once per launch, in one window, until the person chooses Continue. */
export function UsageStatisticsPrompt(){
  const [open,setOpen]=useState(false),[share,setShare]=useState(true),[busy,setBusy]=useState(false),[issue,setIssue]=useState("");
  useEffect(()=>{let live=true;
    if(isTauri())void invoke<UsageStatisticsView>("usage_statistics_state").then(view=>{if(live && view.available && view.ask)setOpen(true);},()=>null);
    return ()=>{live=false;};},[]);
  if(!open)return null;
  const decide=async()=>{setBusy(true);
    try{await invoke<UsageStatisticsView>("usage_statistics_decide",{share});setOpen(false);}
    catch(e){setIssue(nativeMessage(e,"DataStratum could not save this choice."));}
    finally{setBusy(false);}};
  // Closing without Continue leaves it undecided: nothing is sent, and it asks again next launch.
  return <TableDialog compact className="usage-dialog" title="Usage statistics" close={()=>setOpen(false)} footer={<>
    <button type="button" className="text-action" onClick={()=>openDocs(setIssue)}>See exactly what is sent</button>
    <button type="button" className="port-button td-primary" data-dialog-autofocus disabled={busy} onClick={()=>void decide()}>Continue</button></>}>
    <p>DataStratum shares anonymous usage statistics so we can see which engines and features matter. You can turn this off now, or later under Privacy.</p>
    <div className="usage-lists">
      <section aria-labelledby="usage-sent"><h3 id="usage-sent">Sent</h3><ul>{sentItems.map(item=><li key={item}>{item}</li>)}</ul></section>
      <section aria-labelledby="usage-never"><h3 id="usage-never">Never sent</h3><ul>{neverItems.map(item=><li key={item}>{item}</li>)}</ul></section>
    </div>
    <ShareSwitch checked={share} disabled={busy} onChange={setShare}/>
    <p className="usage-note">Nothing is sent until you choose Continue.</p>
    {issue && <p role="status">{issue}</p>}
  </TableDialog>;
}

function values(event:UsageEvent){
  return Object.entries(event.properties as Record<string,unknown>).map(([name,value])=>name+": "+(value===null?"unknown":String(value)));
}

function status(view:UsageStatisticsView){
  if(view.decision==="on")return "On. Sent to PostHog in the United States, with no IP address or location kept.";
  if(view.decision==="off")return "Off. DataStratum makes no connection to PostHog. Anything not yet sent was discarded.";
  return "Not decided. Nothing is sent until you turn this on or choose Continue in the first-launch question.";
}

/** The Privacy rail button and dialog. */
export function PrivacyButton(){
  const [open,setOpen]=useState(false),[view,setView]=useState<UsageStatisticsView|null>(null),[sent,setSent]=useState<UsageSentList|null>(null);
  const [busy,setBusy]=useState(false),[issue,setIssue]=useState("");
  const read=async()=>{
    try{const state=await invoke<UsageStatisticsView>("usage_statistics_state");setView(state);
      setSent(state.available?await invoke<UsageSentList>("usage_statistics_sent"):null);}
    catch(e){setView({available:false,decision:"off",ask:false});setIssue(nativeMessage(e,"DataStratum could not read the usage statistics setting."));}
  };
  const show=()=>{setOpen(true);setIssue("");setView(null);setSent(null);if(isTauri())void read();else setView({available:false,decision:"off",ask:false});};
  const decide=async(share:boolean)=>{setBusy(true);setIssue("");
    try{await invoke<UsageStatisticsView>("usage_statistics_decide",{share});}
    catch(e){setIssue(nativeMessage(e,"DataStratum could not save this choice."));}
    finally{await read();setBusy(false);}};
  return <><button type="button" className="rail-button" title="Privacy" aria-haspopup="dialog" onClick={show}>
    <Icon name="shield"/><span>Privacy</span></button>
    {open && <TableDialog compact className="usage-dialog" title="Privacy" close={()=>setOpen(false)} footer={<>
      <button type="button" className="text-action" onClick={()=>openDocs(setIssue)}>Read what DataStratum collects</button>
      <button type="button" className="port-button td-primary" onClick={()=>setOpen(false)}>Done</button></>}>
      {!view ? <p role="status">Reading the usage statistics setting…</p> : !view.available ? <p>This build does not share usage statistics.</p> : <>
        <ShareSwitch checked={view.decision==="on"} disabled={busy} onChange={share=>void decide(share)}/>
        <p className="usage-status">{status(view)}</p>
        <section className="usage-sent" aria-labelledby="usage-sent-launch"><h3 id="usage-sent-launch">Sent in this launch</h3>
          {sent && sent.sent.length ? <ul>{sent.sent.map((event,index)=><li key={index}><code>{event.event}</code>
            <span>{values(event).join(", ")}</span></li>)}</ul> : <p>Nothing has been sent in this launch.</p>}
          {sent && sent.waiting>0 && <p>{sent.waiting} {sent.waiting===1?"event is":"events are"} waiting to be sent.</p>}
        </section></>}
      {issue && <p role="status">{issue}</p>}
    </TableDialog>}</>;
}
