import {useState,useSyncExternalStore} from "react";
import "./appearance.css";
import {Icon} from "./icons";
import {TableDialog} from "./table-forms";

type Choice="system"|"light"|"dark";
const key="datastratum.appearance.v1";
const system=matchMedia("(prefers-color-scheme: dark)");
const event="datastratum:appearance";
function stored():Choice{
  try{const value=localStorage.getItem(key);return value==="light" || value==="dark" ? value:"system";}
  catch{return "system";}
}
let choice=stored();
function apply(){
  document.documentElement.dataset.appearance=choice==="system"?(system.matches?"dark":"light"):choice;
  window.dispatchEvent(new Event(event));
}
export function initializeAppearance(){
  apply();system.addEventListener("change",apply);
  window.addEventListener("storage",e=>{if(e.key===key || e.key===null){choice=stored();apply();}});
}
function subscribe(fn:()=>void){window.addEventListener(event,fn);return ()=>window.removeEventListener(event,fn);}
export function AppearanceButton(){
  const mode=useSyncExternalStore(subscribe,()=>choice);
  const [open,setOpen]=useState(false),[issue,setIssue]=useState("");
  function pick(value:Choice){
    choice=value;apply();
    try{localStorage.setItem(key,value);setIssue("");}catch{setIssue("Applied for this window. Local preference storage is unavailable.");}
  }
  return <><button type="button" className="rail-button" aria-label="Appearance" title="Appearance" aria-haspopup="dialog" onClick={()=>setOpen(true)}>
    <Icon name="appearance"/><span>Theme</span></button>
    {open && <TableDialog compact title="Appearance" close={()=>setOpen(false)} footer={<button type="button" className="td-primary" onClick={()=>setOpen(false)}>Done</button>}>
      <fieldset className="appearance-options"><legend>Cobalt theme</legend>{(["system","light","dark"] as const).map(value=><label key={value}>
        <input type="radio" name="workbench-appearance" checked={mode===value} onChange={()=>pick(value)}/>{value==="system"?"Use system appearance":value==="dark"?"Dark":"Light"}</label>)}</fieldset>
      {issue && <p role="status">{issue}</p>}</TableDialog>}</>;
}
