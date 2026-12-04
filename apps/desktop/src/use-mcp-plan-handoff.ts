import { listen } from "@tauri-apps/api/event";
import { useCallback, useContext, useEffect, useRef, useState } from "react";
import { isForegroundWorkspace, workbenchWindowLabel, WorkspaceKey } from "./native";
import type { McpComparisonOpen, SnapshotReceipt } from "../../../packages/contracts/src/index";
import { comparisonGrantApi } from "./mcp-comparison-native";

type Pair = {reference:SnapshotReceipt; target:SnapshotReceipt};
type PlanTab = Pair & {key:string};
type Request = {id:string; key:string; fingerprint:string; created:boolean; confirming:boolean; restore:()=>void};
const planKey=(p:Pair)=>"mcp-plan-"+p.reference.id+"-"+p.target.id;

export function useMcpPlanHandoff(manual:Pair|null, manualKey:string, active:string|null, show:(key:string|null)=>void, restore:()=>void) {
  const [tabs,setTabs]=useState<PlanTab[]>([]),[request,setRequest]=useState<Request|null>(null);
  const latest=useRef({manual,active,show,restore,tabs}), current=useRef<Request|null>(null);
  const workspace=useContext(WorkspaceKey);
  latest.current={manual,active,show,restore,tabs};
  const finish=useCallback((ticket:Request,ok:boolean)=>{
    if(current.current!==ticket)return;
    current.current=null;setRequest(null);
    if(!ok) {
      if(ticket.created)setTabs(items=>items.filter(t=>t.key!==ticket.key));
      if(latest.current.active===ticket.key)ticket.restore();
    }
  },[]);
  useEffect(()=>{
    let alive=true, taking=false;
    const unsub=listen<string>("mcp-migration-request",async ({payload:id})=>{
      if(!alive || taking || current.current || typeof id!=="string" || !isForegroundWorkspace(workspace) || document.querySelector("dialog[open]"))return;
      taking=true;
      try {
        const open:McpComparisonOpen=await comparisonGrantApi.take(id);
        if(!alive || document.querySelector("dialog[open]"))return;
        const state=latest.current;
        const useManual=state.manual?.reference.id===open.reference.id && state.manual.target.id===open.target.id;
        const key=useManual ? manualKey : planKey(open);
        const created=!useManual && !state.tabs.some(t=>t.key===key);
        if(created)setTabs(items=>[...items,{key,reference:open.reference,target:open.target}]);
        const ticket={id,key,created,confirming:false,fingerprint:open.planFingerprint,restore:state.restore};
        current.current=ticket;setRequest(ticket);state.show(key);
      } catch { /* Revoked or retired requests leave the current document in place. */ }
      finally {taking=false;}
    },{target:workbenchWindowLabel()}).catch(()=>null);
    return ()=>{alive=false;current.current=null;void unsub.then(remove=>remove?.()).catch(()=>{});};
  },[manualKey,workspace]);
  useEffect(()=>{
    if(!request)return;
    const timer=setTimeout(()=>finish(request,false),20000);
    if(active!==request.key && !request.confirming)finish(request,false);
    return ()=>clearTimeout(timer);
  },[active,request,finish]);
  const confirm=useCallback((id:string,fingerprint:string|null)=>{
    const ticket=current.current;
    if(!ticket || ticket.id!==id || ticket.confirming || latest.current.active!==ticket.key)return;
    if(fingerprint!==ticket.fingerprint){finish(ticket,false);return;}
    ticket.confirming=true;
    comparisonGrantApi.opened(id).then(()=>finish(ticket,true),()=>finish(ticket,false));
  },[finish]);
  function close(key:string) {
    if(current.current?.key===key)finish(current.current,false);
    setTabs(items=>items.filter(t=>t.key!==key));
    if(active===key)show(null);
  }
  return {tabs,activeTab:tabs.find(t=>t.key===active),request,confirm,close};
}
