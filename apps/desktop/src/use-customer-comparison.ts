import {useEffect, useLayoutEffect, useRef, useState} from "react";
import type {CustomerCompareEntry,CustomerCompareStatus,TableDataInfo} from "../../../packages/contracts/src/index";
import {closeComparison, compareAction, compareEntry, rememberReaders, type CompareRun} from "./customer-comparison-native";
import type {Target} from "./native";

function describe(error:unknown) {
  const e=error && typeof error==="object" && "message" in error ? error.message : error;
  return typeof e==="string" && e.trim() ? e.slice(0,1000) : "The desktop could not read this comparison.";
}
export function useCustomerComparison(target:Target, table:TableDataInfo, active:boolean, available:boolean) {
  const [entry,setEntry]=useState<CustomerCompareEntry|null>(null);
  const [choice,setChoice]=useState("");
  const [utc,setUtc]=useState(false);
  const [status,setStatus]=useState<CustomerCompareStatus|null>(null);
  const [busy,setBusy]=useState("");
  const [error,setError]=useState("");
  const run=useRef<CompareRun|null>(null);
  const generation=useRef(0);
  const pending=useRef(false);
  const mounted=useRef(false);
  const interactive=useRef(false);
  const owner={sessionId:target.sessionId,tabId:table.tabId};
  function discard() {
    const previous=run.current;
    run.current=null;
    if(previous) void closeComparison(previous).catch(()=>{});
  }
  function reset() {
    generation.current++; pending.current=false; discard();
    setStatus(null); setEntry(null); setChoice(""); setUtc(false); setError(""); setBusy("");
  }
  async function load() {
    if(!interactive.current || pending.current) return;
    const token=++generation.current;
    pending.current=true; setBusy("Reading saved connections"); setError("");
    try {
      const next=await compareEntry(owner,target,table);
      if(token===generation.current) {
        const previous=entry?.targets.find(t=>t.profileId===choice);
        const current=next.targets.find(t=>t.profileId===choice);
        if(!previous || !current || previous.revision!==current.revision || previous.database!==current.database ||
           previous.host!==current.host || previous.port!==current.port || previous.role!==current.role) {
          setChoice("");setUtc(false);
        }
        setEntry(next);
      }
    } catch(e) {
      if(token===generation.current) {setEntry(null);setError(describe(e));}
    } finally {
      if(token===generation.current) {pending.current=false;setBusy("");}
    }
  }
  async function observe(action:"start"|"status"|"cancel", expected:CompareRun) {
    if(!interactive.current || pending.current || run.current!==expected) return;
    const token=++generation.current;
    pending.current=true;
    setBusy(action==="start"?"Opening read snapshots":action==="cancel"?"Cancelling comparison":"Reading comparison status");
    setError("");
    try {
      const next=await compareAction(expected,action);
      if(token===generation.current) {rememberReaders(expected,next);setStatus(next);}
    } catch(e) {
      if(token===generation.current) {setStatus(null);setError(describe(e));}
    } finally {
      if(token===generation.current) {pending.current=false;setBusy("");}
      // A start may finish after its tab closed and the host handled close first.
      if(action==="start" && run.current!==expected) void closeComparison(expected).catch(()=>{});
    }
  }
  useLayoutEffect(()=>{
    mounted.current=true;
    return ()=>{mounted.current=false;interactive.current=false;generation.current++;discard();};
  },[]);
  useLayoutEffect(()=>{
    interactive.current=mounted.current && active && available;
    generation.current++; pending.current=false; setBusy("");
    // Raw examples belong only to the current, authorized view of the two readers.
    setStatus(null); setError("");
    if(!available) {reset();return;}
    if(!active) return;
    if(run.current) void observe("status",run.current);
    else void load();
    // The source is an immutable table document keyed by native session/owner.
  },[active,available,target.sessionId,table.tabId]);
  useEffect(()=>{
    if(!active || !available || status?.phase!=="running" || busy || error) return;
    const timer=window.setTimeout(()=>{if(run.current)void observe("status",run.current);},450);
    return ()=>window.clearTimeout(timer);
  },[active,available,status,busy,error]);
  function start() {
    const destination=entry?.targets.find(t=>t.profileId===choice);
    if(!interactive.current || pending.current || run.current || !destination || !entry || !utc) return;
    const next={owner,runId:crypto.randomUUID(),source:entry.source,target:destination};
    run.current=next; void observe("start",next);
  }
  return {entry,choice,utc,status,error,busy,run:run.current,pending:!!busy,
    select:(id:string)=>{setChoice(id);setUtc(false);},setUtc,start,
    reload:()=>{if(run.current)void observe("status",run.current);else void load();},
    cancel:()=>{if(run.current)void observe("cancel",run.current);},
    restart:()=>{reset();void load();}};
}
