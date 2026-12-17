import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { EditorCloseError, MysqlCatalogSource, MysqlEditorSnapshot } from "../../../packages/contracts/src/index";
import type { SourceStatus } from "./mysql-catalog-data";
import { checkedMysqlEditor, mysqlEditor } from "./mysql-sql-native";
import type { MysqlQueryState } from "./mysql-sql-workspace";
import { nativeMessage } from "./sql-native";

type Query = MysqlQueryState & {initial:MysqlEditorSnapshot;name:string;initialSql:string};
function atRisk(doc:Query) {return doc.dirty || doc.busy || doc.snapshot.transaction!=="idle" || !!doc.snapshot.batch?.active;}

export function useMysqlQueryTabs(source:MysqlCatalogSource,status:SourceStatus,retain:()=>void) {
  const available=status==="active";
  const [docs,setDocs]=useState<Query[]>([]), [panel,setPanel]=useState("connection");
  const [opening,setOpening]=useState(false), [openError,setOpenError]=useState("");
  const [review,setReview]=useState<Query|null>(null), [closing,setClosing]=useState(""), [closeError,setCloseError]=useState("");
  const [closeWarning,setCloseWarning]=useState("");
  const current=useRef(available), mounted=useRef(true), tab=useRef(panel), latest=useRef(docs);
  current.current=available;tab.current=panel;latest.current=docs;
  const openJob=useRef(false), openingId=useRef<string|null>(null), closingId=useRef(""), generation=useRef(0), serial=useRef(0);
  const unsafe=docs.some(atRisk) || opening || !!closing;
  useLayoutEffect(()=>{
    mounted.current=true;
    return ()=>{
      mounted.current=false;generation.current++;
      for(const doc of latest.current) void mysqlEditor.close({source,editorId:doc.initial.editorId}).catch(()=>{});
    };
  },[source]);
  function show(next:string) {generation.current++;setPanel(next);}
  async function open(initialSql = "", stillCurrent?: () => boolean) {
    if(!current.current || openJob.current || stillCurrent?.() === false) return;
    if(initialSql && openingId.current){setOpenError("Check the earlier query opening before opening an assistant draft.");return;}
    if(latest.current.length>=8){setOpenError("Close a query to open another editor on this connection.");return;}
    retain();openJob.current=true;setOpening(true);setOpenError("");setCloseWarning("");
    const issued=++generation.current, requestId=openingId.current??crypto.randomUUID();
    openingId.current=requestId;
    try {
      const initial=checkedMysqlEditor(await mysqlEditor.open(source,requestId),source);
      openingId.current=null;
      if(!mounted.current || !current.current || issued!==generation.current || stillCurrent?.() === false || document.querySelector("dialog[open]")){
        await mysqlEditor.close({source,editorId:initial.editorId});return;
      }
      if(!latest.current.some(doc=>doc.initial.editorId===initial.editorId)) {
        const doc={name:(initialSql ? "Assistant draft " : "Query ")+ ++serial.current,initial,initialSql,snapshot:initial,busy:false,dirty:!!initialSql};
        setDocs(prev=>[...prev,doc]);
      }
      setPanel(initial.editorId);
    } catch(reason) {
      if(mounted.current && issued===generation.current) setOpenError(nativeMessage(reason,"The new query session could not be confirmed."));
    } finally {openJob.current=false;if(mounted.current) setOpening(false);}
  }
  const update=useCallback((id:string,state:MysqlQueryState)=>{
    setDocs(prev=>prev.map(doc=>doc.initial.editorId===id && (doc.snapshot!==state.snapshot || doc.dirty!==state.dirty || doc.busy!==state.busy)
      ? {...doc,...state} : doc));
  },[]);
  async function close(doc:Query) {
    setReview(null);
    const id=doc.initial.editorId;
    if(closingId.current) return;
    closingId.current=id;setClosing(id);setCloseError("");setCloseWarning("");
    function remove() {
      const next=latest.current.filter(item=>item.initial.editorId!==id);
      setDocs(next);if(tab.current===id) show(next.at(-1)?.initial.editorId??"connection");
      setClosing("");setOpenError("");
    }
    try {
      if(status!=="closed" && status!=="revised") await mysqlEditor.close({source,editorId:id});
      if(mounted.current) remove();
    } catch(reason) {
      if(!mounted.current) return;
      const failure=reason as Partial<EditorCloseError> | null;
      if(failure?.kind==="released") {
        setCloseWarning(nativeMessage(failure.message,"The local editor was released. Its remote closure could not be confirmed."));
        remove();
      } else setCloseError(nativeMessage(failure?.message??reason,"The native editor close is unconfirmed."));
    } finally {closingId.current="";}
  }
  function askClose(doc:Query) {
    if(closing) return;
    if(atRisk(doc)) setReview(doc); else void close(doc);
  }
  function retryClose() {const doc=latest.current.find(d=>d.initial.editorId===closing);if(doc) void close(doc);}
  return {unsafe,docs,panel,show,open,opening,openError,openingId:openingId.current,update,review,cancelReview:()=>setReview(null),close,closing,closeError,closeWarning,askClose,retryClose};
}
