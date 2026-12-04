import { invoke } from "./native";
import { isForegroundWorkspace, workbenchWindowLabel, WorkspaceKey } from "./native";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useContext, useEffect, useRef, useState } from "react";
import type { McpQueryOpen } from "../../../packages/contracts/src/index";
import { acknowledged } from "./editor-handoff";
import { fingerprint, queryApi } from "./mcp-query-native";
import type { Target } from "./native";
import { editorApi } from "./sql-native";

type Ticket={id:string;open:McpQueryOpen;confirming:boolean;deadline:number;restore:()=>void;
  acknowledge:typeof queryApi.opened; release?:()=>void};
type DraftReceipt={requestId:string;open:McpQueryOpen};
type Options={target:Target|null;active:string|null;place:string|null;install:(open:McpQueryOpen,name?:string)=>boolean;
  retire:(editorId:string)=>void;unconfirmed:(editorId:string)=>void;restore:()=>void};
function matches(target:Target|null,open:McpQueryOpen) {
  return !!target && !target.environmentLaunched && target.sessionId===open.sessionId &&
    target.connectionId===open.connectionId && target.connectionRevision===open.connectionRevision;
}
export async function editorAdoption(sessionId:string,editorId:string) {
  const key={sessionId,editorId};
  if(await acknowledged(editorApi.attached(key,true)))return "opened";
  // An allocated, unadopted editor can still be waiting on the native recheck.
  return await acknowledged(editorApi.attached(key)) ? "pending" : "retired";
}
export function useMcpQueryHandoff(options:Options) {
  const latest=useRef(options),current=useRef<Ticket|null>(null),taking=useRef(false),alive=useRef(true);
  const [request,setRequest]=useState<Ticket|null>(null);
  const workspace=useContext(WorkspaceKey);
  latest.current=options;
  const finish=useCallback((ticket:Ticket,outcome:"opened"|"retired"|"unconfirmed")=>{
    if(current.current!==ticket)return;
    current.current=null;setRequest(null);
    const id=ticket.open.editor.editorId;
    if(outcome==="retired"){
      ticket.release?.();
      const wasActive=latest.current.active===id;
      latest.current.retire(id);
      if(wasActive)ticket.restore();
    }else if(outcome==="unconfirmed")latest.current.unconfirmed(id);
  },[]);
  const receive = useCallback(async (read:()=>Promise<DraftReceipt>, portableName?:string) => {
    if(!alive.current || taking.current || current.current || document.querySelector("dialog[open]"))return false;
    taking.current=true;
    const origin=latest.current,deadline=performance.now()+21000;
    let release:(()=>void)|undefined;
    try{
      const {requestId:id,open}=await read(),state=latest.current;
      if(portableName!==undefined)release=()=>{void invoke("portable_release",{requestId:id}).catch(()=>{});};
      if(!alive.current || state.place!==origin.place || !matches(origin.target,open) || !matches(state.target,open) || document.querySelector("dialog[open]"))return false;
      const acknowledge:typeof queryApi.opened=portableName===undefined ? queryApi.opened :
        (requestId,sqlFingerprint,editorId)=>invoke<void>("portable_opened",{requestId,sqlFingerprint,editorId});
      // A workspace lease lasts 30 seconds from native allocation. The external
      // MCP event is already on its 20-second clock when it reaches this hook.
      const leaseDeadline=portableName===undefined ? deadline : performance.now()+31000;
      const ticket={id,open,confirming:false,deadline:leaseDeadline,restore:state.restore,release,acknowledge};
      if(!state.install(open,portableName))return false;
      current.current=ticket;setRequest(ticket);release=undefined;
      return true;
    }finally{taking.current=false;release?.();}
  },[]);
  useEffect(()=>{
    alive.current=true;
    const unsub=listen<string>("mcp-query-editor-request",({payload:id})=>{
      // Taking a request consumes it: only the connection on screen may take one.
      if(typeof id==="string" && isForegroundWorkspace(workspace))void receive(async()=>({requestId:id,open:await queryApi.take(id)})).catch(()=>{});
    },{target:workbenchWindowLabel()}).catch(()=>null);
    return ()=>{alive.current=false;current.current?.release?.();current.current=null;void unsub.then(remove=>remove?.()).catch(()=>{});};
  },[receive,workspace]);
  useEffect(()=>{
    if(!request || request.confirming)return;
    if(options.active!==request.open.editor.editorId || !matches(options.target,request.open)){finish(request,"retired");return;}
    const timer=setTimeout(()=>{if(!request.confirming)finish(request,"retired");},15000);
    return ()=>clearTimeout(timer);
  },[request,options.active,options.target,finish]);
  const confirm=useCallback(async(id:string,readVisible:()=>string|null)=>{
    const ticket=current.current;
    if(!ticket || ticket.confirming || ticket.id!==id)return;
    const {open}=ticket,editorId=open.editor.editorId;
    const eligible=()=>latest.current.active===editorId && matches(latest.current.target,open) && readVisible()===open.sql;
    if(!eligible()){finish(ticket,"retired");return;}
    try{
      const digest=await fingerprint(readVisible()!);
      if(current.current!==ticket || ticket.confirming)return;
      if(digest!==open.sqlFingerprint || !eligible()){finish(ticket,"retired");return;}
      ticket.confirming=true;
      await acknowledged(ticket.acknowledge(id,digest,editorId));
      finish(ticket,"opened");
    }catch{
      if(!ticket.confirming){finish(ticket,"retired");return;}
      // Each source has its own native deadline. A provisional editor may
      // still become adopted after its WebView reply times out. During that wait
      // the editor remains read-only. Never enable it based on presence alone.
      do {
        try {
          const state=await editorAdoption(open.sessionId,editorId);
          if(state!=="pending"){finish(ticket,state);return;}
        }catch{ /* Unavailable status cannot establish adoption. */ }
        if(current.current!==ticket)return;
        if(performance.now()>=ticket.deadline)break;
        await new Promise(resolve=>setTimeout(resolve,Math.min(750,ticket.deadline-performance.now())));
      }while(current.current===ticket);
      finish(ticket,"unconfirmed");
    }
  },[finish]);
  return {request,confirm,receive};
}
