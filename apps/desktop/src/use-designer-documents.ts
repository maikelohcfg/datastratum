import { useLayoutEffect, useState, type RefObject } from "react";
import type { DesignerTableDraft, DesignerView } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import type { TableDocument } from "./use-table-documents";

/// `create` marks a table that does not exist yet; its `table` stays empty until it is named.
export type DesignerDocument = {key:string;target:Target;schema:string;table:string;seed:DesignerView|null;create?:boolean;columns?:DesignerTableDraft};
export type HeldDesigner = {document:DesignerDocument;active:boolean};
export function useDesignerDocuments(held:RefObject<HeldDesigner|null>,selected:string|null,show:(key:string|null)=>void) {
  const [docs,setDocs]=useState<DesignerDocument[]>(()=>held.current?[held.current.document]:[]);
  const active=docs.find(d=>d.key===selected);
  useLayoutEffect(()=>{
    const retained=active?.seed ? active : docs.find(d=>d.key===held.current?.document.key && d.seed) ?? docs.find(d=>d.seed);
    held.current=retained?{document:retained,active:active===retained}:null;
  },[docs,active,held]);
  function open(object:TableDocument) {
    const existing=docs.find(d=>!d.create && d.target.sessionId===object.target.sessionId && d.schema===object.schema && d.table===object.name);
    const key=existing?.key ?? "pg-designer-"+crypto.randomUUID();
    if (!existing) setDocs(all=>[...all,{key,target:object.target,schema:object.schema,table:object.name,seed:null}]);
    show(key); requestAnimationFrame(()=>document.getElementById("tab-"+key)?.focus());
  }
  function create(target:Target,schema:string) {
    const key="pg-designer-"+crypto.randomUUID();
    setDocs(all=>[...all,{key,target,schema,table:"",seed:null,create:true}]);
    show(key); requestAnimationFrame(()=>document.getElementById("tab-"+key)?.focus());
  }
  /// Name a new table, or return to naming with the columns entered so far.
  function rename(key:string,table:string,columns?:DesignerTableDraft) {
    setDocs(all=>all.map(d=>d.key===key && d.create ? {...d,table,seed:null,columns:columns ?? d.columns} : d));
  }
  /// Once its creation is verified, the same tab designs the table that now exists.
  function adopt(key:string) {
    setDocs(all=>all.map(d=>d.key===key ? {...d,create:false,seed:null,columns:undefined} : d));
  }
  function retain(key:string,v:DesignerView|null) {
    setDocs(all=>all.map(d=>d.key===key && d.seed!==v ? {...d,seed:v} : d));
  }
  function close(key:string) {
    setDocs(all=>all.filter(d=>d.key!==key));
    if(active?.key===key){show(null);requestAnimationFrame(()=>document.getElementById("workspace-tab")?.focus());}
  }
  return {docs,active,open,create,rename,adopt,retain,close};
}
