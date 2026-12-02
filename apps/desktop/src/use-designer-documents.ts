import { useLayoutEffect, useState, type RefObject } from "react";
import type { DesignerView } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import type { TableDocument } from "./use-table-documents";

export type DesignerDocument = {key:string;target:Target;schema:string;table:string;seed:DesignerView|null};
export type HeldDesigner = {document:DesignerDocument;active:boolean};
export function useDesignerDocuments(held:RefObject<HeldDesigner|null>,selected:string|null,show:(key:string|null)=>void) {
  const [docs,setDocs]=useState<DesignerDocument[]>(()=>held.current?[held.current.document]:[]);
  const active=docs.find(d=>d.key===selected);
  useLayoutEffect(()=>{
    const retained=active?.seed ? active : docs.find(d=>d.key===held.current?.document.key && d.seed) ?? docs.find(d=>d.seed);
    held.current=retained?{document:retained,active:active===retained}:null;
  },[docs,active,held]);
  function open(object:TableDocument) {
    const existing=docs.find(d=>d.target.sessionId===object.target.sessionId && d.schema===object.schema && d.table===object.name);
    const key=existing?.key ?? "pg-designer-"+crypto.randomUUID();
    if (!existing) setDocs(all=>[...all,{key,target:object.target,schema:object.schema,table:object.name,seed:null}]);
    show(key); requestAnimationFrame(()=>document.getElementById("tab-"+key)?.focus());
  }
  function retain(key:string,v:DesignerView|null) {
    setDocs(all=>all.map(d=>d.key===key && d.seed!==v ? {...d,seed:v} : d));
  }
  function close(key:string) {
    setDocs(all=>all.filter(d=>d.key!==key));
    if(active?.key===key){show(null);requestAnimationFrame(()=>document.getElementById("workspace-tab")?.focus());}
  }
  return {docs,active,open,retain,close};
}
