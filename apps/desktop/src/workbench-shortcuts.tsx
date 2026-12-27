import { HelpButton } from "./context-help";
import {useEffect,useMemo,useRef,useState,useSyncExternalStore} from "react";
import type {KeyboardEvent as ReactKey} from "react";
import {AppearanceButton} from "./appearance";
import {PrivacyButton} from "./usage-statistics";
import {Icon} from "./icons";
import {TableDialog} from "./table-forms";
import {useOnScreen} from "./native";

const commands={palette:"Find a command",side:"Toggle side panel",results:"Toggle results or background jobs"} as const;
type Command=keyof typeof commands;
type Bindings=Record<Command,string>;
const ids=Object.keys(commands) as Command[];
const defaults:Bindings={palette:"Mod+K",side:"Mod+B",results:"Mod+J"};
const storageKey="datastratum.workbench.shortcuts.v1",changed="datastratum:shortcuts";
const primary=/Mac|iPhone|iPad/i.test(navigator.platform)?"⌘":"Ctrl";
const reserved=new Set(["Mod+A","Mod+C","Mod+F","Mod+H","Mod+M","Mod+N","Mod+O","Mod+P","Mod+Q","Mod+R","Mod+S","Mod+T","Mod+V","Mod+W","Mod+X","Mod+Y","Mod+Z","Mod+Shift+N","Mod+Shift+Q","Mod+Shift+R","Mod+Shift+S","Mod+Shift+T","Mod+Shift+W","Mod+Shift+Z"]);
function assignable(key:string){
  return !reserved.has(key) && (/^Mod\+(Shift\+)?[A-Z0-9]$/.test(key) || /^F[23789]$/.test(key));
}
function decode(raw:string|null):Bindings{
  try{
    const stored=JSON.parse(raw ?? "null");
    if(!stored || ids.some(id=>typeof stored[id]!=="string" || (stored[id] && !assignable(stored[id]))))return defaults;
    const used=ids.map(id=>stored[id]).filter(Boolean);
    if(new Set(used).size!==used.length)return defaults;
    return {palette:stored.palette,side:stored.side,results:stored.results};
  }catch{return defaults;}
}
function raw(){try{return localStorage.getItem(storageKey);}catch{return null;}}
function subscribe(fn:()=>void){
  const fromWindow=(e:StorageEvent)=>{if(e.key===storageKey || e.key===null)fn();};
  window.addEventListener("storage",fromWindow);window.addEventListener(changed,fn);
  return ()=>{window.removeEventListener("storage",fromWindow);window.removeEventListener(changed,fn);};
}
export function useShortcutBindings(){const stored=useSyncExternalStore(subscribe,raw);return useMemo(()=>decode(stored),[stored]);}
export function shortcutText(key:string){return key.replace("Mod",primary).replaceAll("+"," ");}
export function shortcutAria(key:string){
  if(!key)return undefined;
  return key.startsWith("Mod+") ? key.replace("Mod","Control")+" "+key.replace("Mod","Meta") : key;
}
function pressed(event:KeyboardEvent){
  if(event.altKey || (event.ctrlKey && event.metaKey) || event.isComposing || event.repeat)return "";
  const k=event.key.toUpperCase();
  if(event.ctrlKey || event.metaKey)return "Mod+"+(event.shiftKey?"Shift+":"")+k;
  return event.shiftKey ? "" : k;
}
export function useWorkbenchShortcuts(actions:Partial<Record<Command,()=>void>>){
  const bindings=useShortcutBindings(),current=useRef(actions);current.current=actions;
  // Only the connection pane on screen handles window shortcuts; hidden panes stay mounted.
  const onScreen=useOnScreen();
  useEffect(()=>{
    if(!onScreen)return;
    const keydown=(e:KeyboardEvent)=>{
      if(e.defaultPrevented)return;
      const key=pressed(e);if(!key)return;
      const cmd=ids.find(id=>bindings[id]===key);
      const action=cmd && current.current[cmd];if(!cmd || !action)return;
      // A help dialog can sit above the palette. Never toggle the search underneath it.
      if(document.querySelector("dialog.context-help[open]"))return;
      const modal=document.querySelector("dialog[open]");
      if(modal && (cmd!=="palette" || !modal.classList.contains("command-palette")))return;
      e.preventDefault();action();
    };
    window.addEventListener("keydown",keydown);return ()=>window.removeEventListener("keydown",keydown);
  },[bindings,onScreen]);
  return bindings;
}
export function CommandButton({ shortcut, expanded, open }: {
  shortcut: string; expanded: boolean; open: () => void;
}) {
  return <span className="command-button">
    <button type="button" id="open-commands" aria-haspopup="dialog" aria-expanded={expanded}
      aria-label={commands.palette} aria-keyshortcuts={shortcutAria(shortcut)} onClick={open}>
      <Icon name="search"/><span>{commands.palette}</span>
    </button>
    {shortcut && <kbd>{shortcutText(shortcut)}</kbd>}
  </span>;
}

export function ShortcutPreferences(){
  const bindings=useShortcutBindings(),[draft,setDraft]=useState<Bindings|null>(null);
  const [record,setRecord]=useState<Command|null>(null),[notice,setNotice]=useState("");
  const dismiss=()=>{setDraft(null);setRecord(null);setNotice("");};
  function capture(e:ReactKey<HTMLButtonElement>,id:Command){
    if(record!==id || !draft)return;
    if(e.key==="Tab"){setRecord(null);return;}
    e.preventDefault();e.stopPropagation();
    if(e.key==="Escape"){setRecord(null);setNotice("");return;}
    if(["Control","Meta","Alt","Shift"].includes(e.key))return;
    const key=pressed(e.nativeEvent);
    if(!assignable(key)){setNotice("Use "+primary+" with a letter or digit, optionally with Shift, or F2, F3, F7, F8 or F9. Common editing and window shortcuts are reserved.");return;}
    const conflict=ids.find(other=>other!==id && draft[other]===key);
    if(conflict){setNotice(shortcutText(key)+" already opens "+commands[conflict]+". Choose another shortcut.");return;}
    setDraft({...draft,[id]:key});setRecord(null);setNotice("");
  }
  const save=()=>{
    if(!draft)return;
    try{localStorage.setItem(storageKey,JSON.stringify(draft));window.dispatchEvent(new Event(changed));dismiss();}
    catch{setNotice("Could not save shortcuts to this device.");}
  };
  return <><HelpButton rail/><button type="button" className="rail-button shortcut-settings" aria-label="Keyboard shortcuts" title="Keyboard shortcuts"
    onClick={()=>{setDraft({...bindings});setNotice("");}}><Icon name="sliders"/><span>Shortcuts</span></button>
    <AppearanceButton/><PrivacyButton/>{draft && <TableDialog compact title="Keyboard shortcuts" close={dismiss} footer={<>
      <button type="button" className="port-button" onClick={dismiss}>Cancel</button><button type="button" className="port-button td-primary" disabled={!!record} onClick={save}>Save shortcuts</button></>}>
      <p data-guide="navigation">F1 opens help for the current view. Customize other workbench commands on this device.</p>
      <div className="shortcut-rows">{ids.map(id=><div key={id}><span>{commands[id]}</span>
        <button type="button" aria-label={"Set shortcut for "+commands[id]} className="port-button" aria-pressed={record===id}
          onBlur={()=>setRecord(v=>v===id?null:v)} onClick={()=>{setRecord(id);setNotice("Press a shortcut. Escape cancels recording.");}}
          onKeyDown={e=>capture(e,id)}>{record===id ? "Press shortcut…" : draft[id]?shortcutText(draft[id]):"Unassigned"}</button>
        <button type="button" className="text-action" aria-label={"Clear shortcut for "+commands[id]} disabled={!draft[id]}
          onClick={()=>{setDraft({...draft,[id]:""});setNotice("");}}>Clear</button></div>)}</div>
      <button type="button" className="text-action" onClick={()=>{setRecord(null);setDraft({...defaults});setNotice("Default shortcuts restored. Save to apply them.");}}>Restore defaults</button>
      {notice && <p role="status">{notice}</p>}</TableDialog>}</>;
}
