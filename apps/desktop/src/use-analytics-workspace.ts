import {useCallback,useContext,useEffect,useRef,useState} from "react";
import { WorkspaceKey } from "./native";
import {analytics,analyticsError,type AnalyticsSnapshot} from "./analytics-native";

export const running = (s:AnalyticsSnapshot|null) => s?.job?.state==="running" || s?.job?.state==="cancelling";

export function useAnalyticsWorkspace(id:string|null,onClosed:()=>void) {
  const workspace = useContext(WorkspaceKey);
  const [snapshot,setSnapshot]=useState<AnalyticsSnapshot|null>(null);
  const [unconfirmed,setUnconfirmed]=useState("");
  const currentId=useRef(id),closed=useRef(onClosed),live=useRef(true),reading=useRef<Promise<AnalyticsSnapshot|null>|null>(null);
  currentId.current=id;closed.current=onClosed;
  useEffect(()=>{live.current=true;return ()=>{live.current=false;};},[]);
  const matches=useCallback((owner:string)=>live.current && currentId.current===owner,[]);
  const accept=useCallback((next:AnalyticsSnapshot)=>{
    if(!matches(next.workspaceId))return;
    setSnapshot(old=>old?.workspaceId===next.workspaceId && old.revision>next.revision?old:next);
    setUnconfirmed("");
  },[matches]);
  const refresh=useCallback((fresh=false)=>{
    if(!id)return Promise.resolve(null);
    if(!fresh && reading.current)return reading.current;
    const read:Promise<AnalyticsSnapshot|null>=analytics.status(id).then(next=>{
      if(next.workspaceId!==id)throw Error("The returned analytics workspace does not match this session.");
      if(reading.current===read)accept(next);
      return next;
    }).catch(async error=>{
      if(!matches(id) || reading.current!==read)return null;
      setUnconfirmed(analyticsError(error));
      if(error && typeof error==="object" && error.kind==="stale") {
        try {const native=await analytics.context(workspace);if(matches(id) && native.state==="disconnected")closed.current();} catch { /* Retry status manually. */ }
      }
      return null;
    });
    reading.current=read;
    void read.finally(()=>{if(reading.current===read)reading.current=null;});
    return read;
  },[id,accept,matches]);
  useEffect(()=>{
    reading.current=null;setSnapshot(null);setUnconfirmed("");
    if(!id)return;
    void refresh();
    function visible(){if(document.visibilityState==="visible")void refresh();}
    window.addEventListener("focus",visible);document.addEventListener("visibilitychange",visible);
    return ()=>{window.removeEventListener("focus",visible);document.removeEventListener("visibilitychange",visible);};
  },[id,refresh]);
  const active=!!id && snapshot?.workspaceId===id && running(snapshot);
  useEffect(()=>{
    if(!active || unconfirmed)return;
    const timer=window.setInterval(()=>void refresh(),300);
    return ()=>window.clearInterval(timer);
  },[active,refresh,unconfirmed]);
  return {snapshot:snapshot?.workspaceId===id?snapshot:null,accept,refresh,unconfirmed,matches};
}
