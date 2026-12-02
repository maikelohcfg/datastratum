import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import type { McpQueryOpen } from "../../../packages/contracts/src/index";
import { acknowledged } from "./editor-handoff";
import { fingerprint, queryApi } from "./mcp-query-native";
import type { Target } from "./native";
import { editorApi } from "./sql-native";

type Ticket={id:string;open:McpQueryOpen;confirming:boolean;deadline:number;restore:()=>void};
type Options={target:Target|null;active:string|null;place:string|null;install:(open:McpQueryOpen)=>boolean;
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
  const latest=useRef(options),current=useRef<Ticket|null>(null);
  const [request,setRequest]=useState<Ticket|null>(null);
  latest.current=options;
  const finish=useCallback((ticket:Ticket,outcome:"opened"|"retired"|"unconfirmed")=>{
    if(current.current!==ticket)return;
    current.current=null;setRequest(null);
    const id=ticket.open.editor.editorId;
    if(outcome==="retired"){
      const wasActive=latest.current.active===id;
      latest.current.retire(id);
      if(wasActive)ticket.restore();
    }else if(outcome==="unconfirmed")latest.current.unconfirmed(id);
  },[]);
  useEffect(()=>{
    let alive=true,taking=false;
    const unsub=listen<string>("mcp-query-editor-request",async({payload:id})=>{
      if(!alive || taking || current.current || typeof id!=="string" || document.querySelector("dialog[open]"))return;
      taking=true;
      const origin=latest.current,deadline=performance.now()+21000;
      try{
        const open=await queryApi.take(id),state=latest.current;
        if(!alive || state.place!==origin.place || !matches(origin.target,open) || !matches(state.target,open) || document.querySelector("dialog[open]"))return;
        const ticket={id,open,confirming:false,deadline,restore:state.restore};
        if(state.install(open)){current.current=ticket;setRequest(ticket);}
      }catch{ /* Native owns unclaimed editors and retires them when the request ends. */ }
      finally{taking=false;}
    },{target:"main"}).catch(()=>null);
    return ()=>{alive=false;current.current=null;void unsub.then(remove=>remove?.()).catch(()=>{});};
  },[]);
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
      await acknowledged(queryApi.opened(id,digest,editorId));
      finish(ticket,"opened");
    }catch{
      if(!ticket.confirming){finish(ticket,"retired");return;}
      // Native allows twenty seconds for this handoff. A provisional editor may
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
  return {request,confirm};
}
