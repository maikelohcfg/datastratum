import {isTauri} from "@tauri-apps/api/core";
import {useEffect,useRef,useState} from "react";
import type {UsageCatalog,UsageEvent,UsageSentList,UsageStatisticsView} from "../../../packages/contracts/src/index";
import {Icon} from "./icons";
import {invoke} from "./native";
import {nativeMessage} from "./sql-native";
import {TableDialog} from "./table-forms";
import "./table-workspace.css";
import "./usage-statistics.css";

// Rust decides, stores and sends; the page only shows the state, sets the switch and lists
// what Rust reports as sent. It never builds an event.
const sentItems=["A random ID for this installation, which you can reset","App version and operating system","Country, worked out by PostHog from your connection","Database engine and major version","Which features are opened","Operation size and time, in ranges","Error classes"];
const neverItems=["SQL or query text","Server, database, table or column names","Hosts, user names, file paths","Row data or error messages","Your name, email, or any ID taken from this computer"];

/** Every event, property and allowed value, as Rust lists them. Nothing here opens a page. */
function CatalogView(){
  const [catalog,setCatalog]=useState<UsageCatalog|null>(null),[issue,setIssue]=useState("");
  useEffect(()=>{let live=true;
    void invoke<UsageCatalog>("usage_statistics_catalog").then(value=>{if(live)setCatalog(value);},
      e=>{if(live)setIssue(nativeMessage(e,"DataStratum could not read the list of what is sent."));});
    return ()=>{live=false;};},[]);
  if(issue)return <p role="status">{issue}</p>;
  if(!catalog)return <p role="status">Reading the list of what is sent…</p>;
  const events=[...new Set(catalog.rows.map(row=>row.event))];
  return <section className="usage-catalog" aria-labelledby="usage-catalog-title">
    <h3 id="usage-catalog-title">Exactly what is sent</h3>
    <p>Every event DataStratum can send, each of its properties, and every value a property can take. Each event also carries the random installation ID, and a flag that asks PostHog to make no person profile. PostHog receives your IP address with each request, uses it only to work out the country and does not store it. Events are kept for 1 year.</p>
    <div className="usage-catalog-list" role="group" tabIndex={0} aria-label="Events and allowed values">{events.map(event=>
      <section key={event} aria-label={event}><h4><code>{event}</code></h4><dl>{catalog.rows.filter(row=>row.event===event).map(row=><div key={row.property}>
        <dt><code>{row.property}</code></dt>
        <dd>{row.description ?? row.values.map(value=><code key={value}>{value}</code>)}</dd></div>)}</dl></section>)}
    </div>
    <p className="usage-address">The same list is in the DataStratum repository at <span className="usage-address-text">{catalog.address}</span></p>
  </section>;
}

/** Shows the catalog in place of a dialog's body, and puts focus back on the link that opened it. */
function useCatalog(){
  const [shown,setShown]=useState(false),link=useRef<HTMLButtonElement>(null),back=useRef<HTMLButtonElement>(null),returning=useRef(false);
  useEffect(()=>{if(shown)back.current?.focus();else if(returning.current){returning.current=false;link.current?.focus();}},[shown]);
  return {shown,link,back,open:()=>setShown(true),close:()=>{returning.current=true;setShown(false);},reset:()=>setShown(false)};
}

function ShareSwitch({checked,disabled,onChange}:{checked:boolean;disabled?:boolean;onChange:(value:boolean)=>void}){
  return <label className="usage-switch"><input type="checkbox" role="switch" checked={checked} disabled={disabled}
    onChange={e=>onChange(e.currentTarget.checked)}/><span>Share usage statistics</span></label>;
}

/** Shown once per launch, in one window, until the person chooses Continue. */
export function UsageStatisticsPrompt(){
  const [open,setOpen]=useState(false),[share,setShare]=useState(true),[busy,setBusy]=useState(false),[issue,setIssue]=useState("");
  const catalog=useCatalog();
  useEffect(()=>{let live=true;
    if(isTauri())void invoke<UsageStatisticsView>("usage_statistics_state").then(view=>{if(live && view.available && view.ask)setOpen(true);},()=>null);
    return ()=>{live=false;};},[]);
  if(!open)return null;
  const decide=async()=>{setBusy(true);
    try{await invoke<UsageStatisticsView>("usage_statistics_decide",{share});setOpen(false);}
    catch(e){setIssue(nativeMessage(e,"DataStratum could not save this choice."));}
    finally{setBusy(false);}};
  // Closing without Continue leaves it undecided: nothing is sent, and it asks again next launch.
  return <TableDialog compact guide="privacy" className="usage-dialog" title="Usage statistics" close={()=>setOpen(false)} footer={catalog.shown
    ? <button ref={catalog.back} type="button" className="port-button" onClick={catalog.close}>Back</button> : <>
    <button ref={catalog.link} type="button" className="text-action" onClick={catalog.open}>See exactly what is sent</button>
    <button type="button" className="port-button td-primary" data-dialog-autofocus disabled={busy} onClick={()=>void decide()}>Continue</button></>}>
    {catalog.shown ? <CatalogView/> : <>
    <p>DataStratum shares usage statistics so we can see which engines and features matter. They carry a random ID, not your name or your data. You can turn this off now, or later under Privacy.</p>
    <div className="usage-lists">
      <section aria-labelledby="usage-sent"><h3 id="usage-sent">Sent</h3><ul>{sentItems.map(item=><li key={item}>{item}</li>)}</ul></section>
      <section aria-labelledby="usage-never"><h3 id="usage-never">Never sent</h3><ul>{neverItems.map(item=><li key={item}>{item}</li>)}</ul></section>
    </div>
    <ShareSwitch checked={share} disabled={busy} onChange={setShare}/>
    <p className="usage-note">Nothing is sent until you choose Continue.</p>
    {issue && <p role="status">{issue}</p>}</>}
  </TableDialog>;
}

function values(event:UsageEvent){
  return Object.entries(event.properties as Record<string,unknown>).map(([name,value])=>name+": "+(value===null?"unknown":String(value)));
}

function status(view:UsageStatisticsView){
  if(view.decision==="on")return "On. Sent to PostHog in the United States under the random ID below. PostHog keeps your country, not your IP address.";
  if(view.decision==="off")return "Off. DataStratum makes no further connection to PostHog. The ID was deleted from this computer and events still waiting were discarded.";
  return "Not decided. Nothing is sent until you turn this on or choose Continue in the first-launch question.";
}

/** The Privacy rail button and dialog. */
export function PrivacyButton(){
  const [open,setOpen]=useState(false),[view,setView]=useState<UsageStatisticsView|null>(null),[sent,setSent]=useState<UsageSentList|null>(null);
  const [busy,setBusy]=useState(false),[issue,setIssue]=useState("");
  const catalog=useCatalog();
  const read=async()=>{
    try{const state=await invoke<UsageStatisticsView>("usage_statistics_state");setView(state);
      setSent(state.available?await invoke<UsageSentList>("usage_statistics_sent"):null);}
    catch(e){setView({available:false,decision:"off",ask:false,installationId:null});setIssue(nativeMessage(e,"DataStratum could not read the usage statistics setting."));}
  };
  const show=()=>{setOpen(true);catalog.reset();setIssue("");setView(null);setSent(null);if(isTauri())void read();else setView({available:false,decision:"off",ask:false,installationId:null});};
  const change=async(command:string,args:Record<string,unknown>|undefined,failed:string)=>{setBusy(true);setIssue("");
    try{await invoke<UsageStatisticsView>(command,args);}
    catch(e){setIssue(nativeMessage(e,failed));}
    finally{await read();setBusy(false);}};
  const decide=(share:boolean)=>change("usage_statistics_decide",{share},"DataStratum could not save this choice.");
  const reset=()=>change("usage_statistics_reset",undefined,"DataStratum could not reset the ID.");
  return <><button type="button" className="rail-button" title="Privacy" aria-haspopup="dialog" onClick={show}>
    <Icon name="shield"/><span>Privacy</span></button>
    {open && <TableDialog compact guide="privacy" className="usage-dialog" title="Privacy" close={()=>setOpen(false)} footer={<>
      {catalog.shown ? <button ref={catalog.back} type="button" className="port-button" onClick={catalog.close}>Back</button>
        : view?.available ? <button ref={catalog.link} type="button" className="text-action" onClick={catalog.open}>Read what DataStratum collects</button> : <span/>}
      <button type="button" className="port-button td-primary" onClick={()=>setOpen(false)}>Done</button></>}>
      {catalog.shown ? <CatalogView/> : !view ? <p role="status">Reading the usage statistics setting…</p> : !view.available ? <p>This build does not share usage statistics.</p> : <>
        <ShareSwitch checked={view.decision==="on"} disabled={busy} onChange={share=>void decide(share)}/>
        <p className="usage-status">{status(view)}</p>
        {view.installationId && <div className="usage-id"><span id="usage-id-label">Installation ID</span>
          <code aria-labelledby="usage-id-label">{view.installationId}</code>
          <button type="button" className="port-button" disabled={busy} onClick={()=>void reset()}>Reset ID</button></div>}
        <section className="usage-sent" aria-labelledby="usage-sent-launch"><h3 id="usage-sent-launch">Sent in this launch</h3>
          {sent && sent.sent.length ? <ul>{sent.sent.map((event,index)=><li key={index}><code>{event.event}</code>
            <span>{values(event).join(", ")}</span></li>)}</ul> : <p>Nothing has been sent in this launch.</p>}
          {sent && sent.waiting>0 && <p>{sent.waiting} {sent.waiting===1?"event is":"events are"} waiting to be sent.</p>}
        </section></>}
      {issue && <p role="status">{issue}</p>}
    </TableDialog>}</>;
}
