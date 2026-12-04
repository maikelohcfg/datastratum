import { invoke } from "./native";
import {useSyncExternalStore} from "react";
import type {InstalledPlugin,PluginExportReview,PluginInfo,PluginReview,PluginRun} from "../../../packages/contracts/src/index";

export type PluginSource={connectionId:string;connectionRevision:number;sessionId:string;editorId:string;runId:string;statement:number;index:number;pageSize:number;
  firstRow:string;rows:number;columns:{name:string;nativeType:string}[]};
function check(ok:unknown):asserts ok{if(!ok)throw Error("The native receipt does not match this plugin or result page.");}
function plugin(p:PluginInfo){
  check(p && p.id && p.name && p.version && p.extension && p.publisher && /^[a-f0-9]{64}$/.test(p.fingerprint) &&
    (p.signer===null || /^[a-f0-9]{64}$/.test(p.signer)) && Number.isInteger(p.protocol));
  return p;
}
const receipts=new Map<string,PluginRun>();
const subscribers=new Set<()=>void>();
let cached:PluginRun[]=[];
function remember(r:PluginRun,id?:string,expectedPlugin?:string){
  check(r && r.id && (!id || r.id===id) && (!expectedPlugin || r.pluginId===expectedPlugin) &&
    ["queued","running","cancelling","published","cancelled","failed"].includes(r.phase) && Number.isSafeInteger(r.rows) && Number.isSafeInteger(r.bytes));
  const previous=receipts.get(r.id);
  if(previous && (!runningPlugin(previous) || previous.phase==="cancelling" && ["queued","running"].includes(r.phase)))return previous;
  if(JSON.stringify(previous)===JSON.stringify(r))return r;
  receipts.set(r.id,r);
  if(receipts.size>32)receipts.delete(receipts.keys().next().value!);
  cached=[...receipts.values()].reverse();for(const listener of subscribers)listener();return r;
}
export const usePluginRuns=()=>useSyncExternalStore(listener=>{subscribers.add(listener);return ()=>{subscribers.delete(listener);};},()=>cached);
export const runningPlugin=(r:PluginRun)=>["queued","running","cancelling"].includes(r.phase);
export const plugins={
  async list(){const rows=await invoke<InstalledPlugin[]>("plugin_list");check(Array.isArray(rows));for(const p of rows){plugin(p.plugin);check(typeof p.enabled==="boolean");}return rows;},
  async choose(){const v=await invoke<PluginReview|null>("plugin_choose");if(v){check(v.reviewId);plugin(v.plugin);}return v;},
  async install(r:PluginReview){const next=await invoke<InstalledPlugin>("plugin_install",{reviewId:r.reviewId,fingerprint:r.plugin.fingerprint,trustNative:true});
    check(plugin(next.plugin).fingerprint===r.plugin.fingerprint && next.plugin.id===r.plugin.id);},
  enable:(p:PluginInfo,enabled:boolean)=>invoke<InstalledPlugin>("plugin_enable",{id:p.id,fingerprint:p.fingerprint,enabled}),
  remove:(p:PluginInfo)=>invoke<null>("plugin_remove",{id:p.id,fingerprint:p.fingerprint}),
  async destination(p:PluginInfo,s:PluginSource){
    const v=await invoke<PluginExportReview|null>("plugin_destination",{id:p.id,fingerprint:p.fingerprint,sessionId:s.sessionId,editorId:s.editorId,runId:s.runId,statement:s.statement,index:s.index,pageSize:s.pageSize});
    if(v)check(v.reviewId && v.destination && plugin(v.plugin).id===p.id && v.plugin.fingerprint===p.fingerprint &&
      v.connectionId===s.connectionId && v.connectionRevision===s.connectionRevision && v.sessionId===s.sessionId && v.editorId===s.editorId &&
      v.runId===s.runId && v.statement===s.statement && v.index===s.index && v.firstRow===s.firstRow && v.rows===s.rows &&
      v.inputBytes>=0 && v.inputBytes<=2*1024*1024 && v.columns.length===s.columns.length &&
      v.columns.every((c,i)=>c.name===s.columns[i].name && c.nativeType===s.columns[i].nativeType));
    return v;
  },
  async start(r:PluginExportReview){
    try{return remember(await invoke<PluginRun>("plugin_start",{reviewId:r.reviewId,fingerprint:r.plugin.fingerprint}),undefined,r.plugin.id);}
    catch(error){
      // Native retains this review ID as the run ID. A lost start reply can
      // be reconciled without launching a second formatter.
      try{return remember(await invoke<PluginRun>("plugin_status",{runId:r.reviewId}),r.reviewId,r.plugin.id);}
      catch{throw error;}
    }
  },
  async status(id:string){return remember(await invoke<PluginRun>("plugin_status",{runId:id}),id);},
  async cancel(id:string){return remember(await invoke<PluginRun>("plugin_cancel",{runId:id}),id);},
};
