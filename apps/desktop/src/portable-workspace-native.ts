import {invoke} from "@tauri-apps/api/core";
import type {PortableDraft,PortableProfilePage,PortableWorkspaceView} from "../../../packages/contracts/src/index";
import type {Target} from "./native";
import {fingerprint} from "./mcp-query-native";

type View=PortableWorkspaceView;
export type WorkspaceReference=View["references"][number];
export type WorkspaceProfile=View["profiles"][number];
const byteLength=(value:string)=>new TextEncoder().encode(value).length;
function requireMatch(condition:unknown):asserts condition {
  if(!condition)throw Error("The workspace receipt did not match the reviewed files. Refresh the workspace.");
}
export function onMapping(target:Target|null,reference:WorkspaceReference|undefined) {
  const p=reference?.mapping;
  return !!target && !!p && !reference?.stale && !target.environmentLaunched &&
    target.connectionId===p.id && target.connectionRevision===p.revision && target.database===p.database;
}
function compatible(p:WorkspaceProfile,ref:WorkspaceReference) {
  return p.driver===ref.driver && p.environment===ref.environment;
}
export {compatible};
async function viewReceipt(v:View,id?:string):Promise<View>{
  requireMatch(v && typeof v.id==="string" && v.id && (!id || v.id===id) && typeof v.folder==="string" && typeof v.name==="string" && Array.isArray(v.files) &&
    Array.isArray(v.references) && Array.isArray(v.queries) && Array.isArray(v.profiles) && typeof v.trusted==="boolean" && typeof v.changed==="boolean");
  if(v.problem){requireMatch(typeof v.problem==="string" && !v.trusted);return v;}
  requireMatch(v.version===1 && /^[a-f0-9]{64}$/.test(v.fingerprint) && v.files.length<=97 && v.references.length<=32 && v.queries.length<=64);
  // The portable format orders paths by their UTF-16 code units on every host.
  const sorted=[...v.files].sort((a,b)=>a.path<b.path ? -1 : a.path>b.path ? 1 : 0);
  let total=0;
  const hashes=await Promise.all(sorted.map(async(f,index)=>{
    requireMatch(typeof f.path==="string" && f.path && !f.path.includes("\0") && index===sorted.findIndex(other=>other.path===f.path));
    requireMatch(["manifest","reference","sql"].includes(f.kind) && typeof f.contents==="string" && !f.contents.includes("\0"));
    const count=byteLength(f.contents);total+=count;
    requireMatch(count<=(f.kind==="sql" ? 512 : 64)*1024 && total<=2*1024*1024);
    return f.path+"\0"+await fingerprint(f.contents)+"\n";
  }));
  requireMatch(await fingerprint(hashes.join(""))===v.fingerprint);
  requireMatch(v.references.every(r=>r.id && v.files.some(f=>f.path===r.path && f.kind==="reference") &&
    (!r.mapping || r.stale || compatible(r.mapping,r))) && v.queries.every(q=>
    v.files.some(f=>f.path===q.path && f.kind==="sql") && v.references.some(r=>r.id===q.reference)));
  return v;
}
const mutation=(command:string,workspaceId:string,args:Record<string,unknown>={})=>invoke<View>(command,{workspaceId,...args}).then(v=>viewReceipt(v,workspaceId));
export const portableApi={
  async profiles(after:string){
    const page=await invoke<PortableProfilePage>("portable_profiles",{after});
    requireMatch(page && Array.isArray(page.profiles) && page.profiles.every(p=>p.id>after) && (page.after===null || page.after>after));
    return page;
  },
  async choose(){const v=await invoke<View|null>("portable_choose");return v ? viewReceipt(v) : null;},
  state:(id:string)=>mutation("portable_state",id),
  trust:(v:View)=>mutation("portable_trust",v.id,{fingerprint:v.fingerprint,consent:true}),
  forget:(v:View)=>mutation("portable_forget",v.id),
  map:(v:View,reference:string,p:WorkspaceProfile)=>mutation("portable_map",v.id,{fingerprint:v.fingerprint,reference,profileId:p.id,revision:p.revision}),
  async connect(v:View,r:WorkspaceReference){
    const target=await invoke<Target>("portable_connect",{workspaceId:v.id,fingerprint:v.fingerprint,reference:r.id});
    requireMatch(onMapping(target,r));
    return target;
  },
  async draft(v:View,path:string,target:Target){
    const file=v.files.find(f=>f.path===path && f.kind==="sql");
    const ref=v.references.find(r=>r.id===v.queries.find(q=>q.path===path)?.reference);
    requireMatch(v.trusted && file && onMapping(target,ref));
    if(file.contents.includes("\r") && (/\r(?!\n)/.test(file.contents) || /(^|[^\r])\n/.test(file.contents)))
      throw Error("The SQL editor cannot preserve this file’s mixed or lone carriage returns. Save it with consistent LF or CRLF endings and review the changed workspace.");
    const receipt=await invoke<PortableDraft>("portable_draft",{workspaceId:v.id,fingerprint:v.fingerprint,path,sessionId:target.sessionId});
    try{
      const {open}=receipt;
      requireMatch(receipt.requestId && open.sql===file.contents && open.sqlFingerprint===await fingerprint(file.contents) &&
        open.sessionId===target.sessionId && open.connectionId===target.connectionId && open.connectionRevision===target.connectionRevision &&
        open.editor?.editorId && open.editor.batch===null && open.editor.transaction==="idle" &&
        open.editor.connectionId===target.connectionId && open.editor.connectionRevision===target.connectionRevision);
      return receipt;
    }catch(error){
      if(receipt?.requestId)void invoke("portable_release",{requestId:receipt.requestId}).catch(()=>{});
      throw error;
    }
  },
};
