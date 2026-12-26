import {useCallback, useLayoutEffect, useRef, useState} from "react";
import type {EditorCloseError, SqliteCatalogError, SqliteTableSnapshot} from "../../../packages/contracts/src/index";
import type {FileReceipt} from "./sqlite-file-native";
import {checkedData, sqliteTable, tableError, type TableSelection} from "./sqlite-table-native";

type DataTab = {snapshot:SqliteTableSnapshot;atRisk:boolean;busy:boolean};
type Opening = {selection:TableSelection;id:string};
export function useSqliteTableTabs(file:FileReceipt, available:boolean, retired:boolean, panel:string, show:(id:string)=>void) {
  const [docs,setDocs]=useState<DataTab[]>([]), [busy,setBusy]=useState(false), [error,setError]=useState("");
  const [review,setReview]=useState<DataTab|null>(null);
  const [retry,setRetry]=useState<Opening|null>(null);
  const mounted=useRef(true), gate=useRef(false), generation=useRef(0);
  const current=useRef({docs,available,panel,show}); current.current={docs,available,panel,show};
  useLayoutEffect(()=>{generation.current++;},[available,panel]);
  useLayoutEffect(()=>{
    mounted.current=true;
    return ()=>{
      mounted.current=false;
      for(const doc of current.current.docs) void sqliteTable.close({sessionId:file.sessionId,dataId:doc.snapshot.dataId}).catch(()=>{});
    };
  },[file.sessionId]);
  const update=useCallback((s:SqliteTableSnapshot,atRisk:boolean,working:boolean)=>{
    setDocs(list=>{
      const existing=list.find(d=>d.snapshot.dataId===s.dataId);
      if(!existing || existing.snapshot===s && existing.atRisk===atRisk && existing.busy===working) return list;
      return list.map(d=>d===existing?{snapshot:s,atRisk,busy:working}:d);
    });
  },[]);
  async function open(selection:TableSelection, stillCurrent?:()=>boolean) {
    if(gate.current || !available || stillCurrent?.() === false) return;
    const existing=docs.find(d=>d.snapshot.objectName===selection.name && d.snapshot.schemaVersion===selection.schemaVersion &&
      d.snapshot.receipt?.state!=="outcome_unknown" && !["closed","changed"].includes(d.snapshot.readError?.kind??""));
    if(existing){show(existing.snapshot.dataId);return;}
    const job=retry?.selection.objectId===selection.objectId && retry.selection.pageId===selection.pageId ? retry : {selection,id:crypto.randomUUID()};
    gate.current=true;setBusy(true);setError("");setRetry(null);
    const issued=generation.current;
    try {
      const s=checkedData(await sqliteTable.open(file.sessionId,selection,job.id),{sessionId:file.sessionId,requestId:job.id,
        access:file.access,objectName:selection.name,objectKind:selection.kind,schemaVersion:selection.schemaVersion});
      if(!mounted.current || issued!==generation.current || stillCurrent?.() === false || !current.current.available || document.querySelector("dialog[open]")) {
        // A late tab has no edits. A release warning still means its opening
        // request is retired. Only an uncertain close can leave a tab to recover.
        try { await sqliteTable.close({sessionId:file.sessionId,dataId:s.dataId}); }
        catch (cause) {
          if(mounted.current) {
            setError(tableError(cause));
            if((cause as Partial<EditorCloseError>|null)?.kind!=="released")setRetry(job);
          }
        }
        return;
      }
      setDocs(prev=>prev.some(d=>d.snapshot.dataId===s.dataId) ? prev : [...prev,{snapshot:s,atRisk:false,busy:false}]);
      current.current.show(s.dataId);
    } catch(cause) {
      if(mounted.current && issued===generation.current){
        if(stillCurrent?.() !== false)setError(tableError(cause));
        // A lost opening reply can be recovered by ID, a closed one cannot.
        if((cause as Partial<SqliteCatalogError>|null)?.kind!=="closed")setRetry(job);
      }
    } finally {gate.current=false;if(mounted.current)setBusy(false);}
  }
  async function close(doc:DataTab) {
    if(gate.current || doc.busy) return;
    gate.current=true;setBusy(true);setError("");setReview(null);setRetry(null);
    function remove() {
      setDocs(list=>list.filter(d=>d.snapshot.dataId!==doc.snapshot.dataId));
      if(current.current.panel===doc.snapshot.dataId) {
        const other = current.current.docs.filter(tab => tab.snapshot.dataId !== doc.snapshot.dataId).at(-1);
        current.current.show(other?.snapshot.dataId ?? "catalog");
      }
    }
    try {if(!retired) await sqliteTable.close({sessionId:file.sessionId,dataId:doc.snapshot.dataId});if(mounted.current)remove();}
    catch(cause) {
      if(mounted.current){setError(tableError(cause));if((cause as Partial<EditorCloseError>|null)?.kind==="released")remove();}
    } finally {gate.current=false;if(mounted.current)setBusy(false);}
  }
  return {docs,busy,error,review,update,open,close,cancelClose:()=>setReview(null),
    askClose:(doc:DataTab)=>{if(!gate.current && !doc.busy){if(doc.atRisk)setReview(doc);else void close(doc);}},
    atRisk:docs.some(d=>d.atRisk)};
}
