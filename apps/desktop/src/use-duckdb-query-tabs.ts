import {useCallback,useLayoutEffect,useRef,useState} from "react";
import type {DuckdbEditorSnapshot,DuckdbSourceReceipt,EditorCloseError} from "../../../packages/contracts/src/index";
import {duckdbEditor,checkDuckdbEditor} from "./duckdb-editor-native";
import {nativeMessage} from "./sql-native";

export type DuckdbQueryState={dirty:boolean;busy:boolean;hasBatch:boolean};
type Tab=DuckdbQueryState & {initial:DuckdbEditorSnapshot;name:string};
type Opening={tableId:string|null;requestId:string};
function reviewClose(tab:Tab) {return tab.busy || tab.dirty || tab.hasBatch;}

export function useDuckdbQueryTabs(receipt:DuckdbSourceReceipt,tableId:string|null,available:boolean,retired:boolean) {
  const [docs,setDocs]=useState<Tab[]>([]), [panel,setPanel]=useState("connection");
  const [opening,setOpening]=useState(false), [closing,setClosing]=useState(""), [error,setError]=useState("");
  const [review,setReview]=useState<Tab|null>(null);
  const mounted=useRef(false), live=useRef(available), source=useRef(tableId), selected=useRef(panel), tabs=useRef(docs);
  const serial=useRef(0), generation=useRef(0), openJob=useRef(false), closeJob=useRef(false);
  const awaiting=useRef<Opening|null>(null);
  live.current=available;source.current=tableId;selected.current=panel;tabs.current=docs;
  const {sessionId,kind}=receipt;
  useLayoutEffect(()=>{
    mounted.current=true;
    return ()=>{
      mounted.current=false;generation.current++;
      for(const {initial} of tabs.current) void duckdbEditor.close({sessionId,editorId:initial.editorId}).catch(()=>{});
    };
  },[sessionId]);
  function show(id:string) {generation.current++;setPanel(id);}
  function invalidate() {generation.current++;}
  async function obtain(target:Opening) {
    return checkDuckdbEditor(await duckdbEditor.open(sessionId,target.requestId,target.tableId),{sessionId,kind,...target});
  }
  async function open() {
    if(!live.current || openJob.current || closeJob.current || (kind==="database" && !tableId)) return;
    if(tabs.current.length>=8) {setError("Close a query to open another editor on this source.");return;}
    const issued=++generation.current;
    openJob.current=true;setOpening(true);setError("");
    try {
      if(awaiting.current && awaiting.current.tableId!==tableId) {
        const previous=await obtain(awaiting.current);
        await duckdbEditor.close({sessionId,editorId:previous.editorId});
        awaiting.current=null;
      }
      if(!mounted.current || !live.current || issued!==generation.current || source.current!==tableId) return;
      const target=awaiting.current??{tableId,requestId:crypto.randomUUID()};
      awaiting.current=target;
      const initial=await obtain(target);
      awaiting.current=null;
      if(!mounted.current || !live.current || issued!==generation.current || source.current!==tableId || document.querySelector("dialog[open]")) {
        await duckdbEditor.close({sessionId,editorId:initial.editorId});return;
      }
      const name="Query "+ ++serial.current;
      setDocs(prev=>[...prev,{name,initial,dirty:false,busy:false,hasBatch:false}]);show(initial.editorId);
    } catch(reason) {
      if(mounted.current && issued===generation.current) setError(nativeMessage(reason,"The editor could not be opened. Check the source and try again."));
    } finally {openJob.current=false;if(mounted.current)setOpening(false);}
  }
  const update=useCallback((id:string,state:DuckdbQueryState)=>{
    setDocs(prev=>prev.map(doc=>doc.initial.editorId===id && (doc.dirty!==state.dirty || doc.busy!==state.busy || doc.hasBatch!==state.hasBatch) ? {...doc,...state}:doc));
  },[]);
  async function close(doc:Tab) {
    if(closeJob.current) return;
    closeJob.current=true;generation.current++;setReview(null);setError("");setClosing(doc.initial.editorId);
    function remove() {
      if(!mounted.current) return;
      const next=tabs.current.filter(t=>t.initial.editorId!==doc.initial.editorId);
      setDocs(next);if(selected.current===doc.initial.editorId) show(next.at(-1)?.initial.editorId??"connection");
    }
    try {
      if(!retired) await duckdbEditor.close({sessionId,editorId:doc.initial.editorId});
      remove();
    } catch(reason) {
      if(!mounted.current)return;
      const failure=reason as Partial<EditorCloseError>|null;
      if(failure?.kind==="released")remove();
      setError(nativeMessage(failure?.message??reason,"The editor close is unconfirmed. Try closing this tab again."));
    }
    finally {closeJob.current=false;if(mounted.current)setClosing("");}
  }
  function askClose(doc:Tab) {if(reviewClose(doc))setReview(doc);else void close(doc);}
  return {docs,panel,show,invalidate,open,opening,closing,error,update,review,close,askClose,dismiss:()=>setReview(null)};
}
