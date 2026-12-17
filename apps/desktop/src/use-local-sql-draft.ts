import {useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import type {EditorScope,EditorRange} from "../../../packages/contracts/src/index";
import {blankDraft,createEditor,isSameDraft,markEditorScope,readDraft,replaceWithFormat,useSqlEditorActivation,type CatalogCompletion,type Draft} from "./sql-editor";
import {nativeMessage,rangeLabel,type EditorKey} from "./sql-native";
import type {LocalSqlInput} from "./local-sql-native";
import {useOnScreen} from "./native";
import {useDocumentTabId} from "./workspace-documents";

type Scope = {ranges:EditorRange[];message:string};
type Preview = Scope & {draft:Draft;scope:EditorScope};
function input(draft:Draft,scope:EditorScope):LocalSqlInput {
  return {sql:draft.source,scope,start:scope==="statement" ? draft.caret : draft.from,end:scope==="statement" ? draft.caret : draft.to};
}

type DraftBridge={
  preview:(owner:EditorKey,input:LocalSqlInput)=>Promise<EditorRange[]>;
  format:(owner:EditorKey,sql:string,start:number,end:number)=>Promise<string>;
};
type DraftOptions={
  id:string; name:string; engine:"sqlite"|"duckdb"; starter:string; preserveSource?:boolean; visible:boolean; available:boolean; closing:boolean;
  busy:boolean; lost:boolean; uncertain:boolean; owner:EditorKey; bridge:DraftBridge;
  catalog:CatalogCompletion;
  start:(input:LocalSqlInput,stillSelected:()=>boolean)=>Promise<void>;
};
export function useLocalSqlDraft({id,name,engine,starter,preserveSource=false,visible,available,closing,busy,lost,uncertain,owner,bridge,start,catalog}:DraftOptions) {
  const host=useRef<HTMLDivElement>(null);
  const queryId=engine+"-query-"+id, tabId=useDocumentTabId()(engine+"-tab-"+id);
  const editor=useRef<ReturnType<typeof createEditor>|null>(null);
  const [draft,setDraft]=useState<Draft>(blankDraft), [preview,setPreview]=useState<Preview|null>(null);
  const [settled,setSettled]=useState<{scope:EditorScope;label:string}|null>(null);
  const [menu,setMenu]=useState<"run"|"tx"|null>(null), [note,setNote]=useState("");
  const [formatting,setFormatting]=useState(false), formatJob=useRef<AbortController|null>(null);
  const undo=useRef<ReturnType<typeof replaceWithFormat>|null>(null);
  const selected=draft.from!==draft.to;
  const locked=!available || closing || lost || busy || uncertain || formatting;
  const onScreen=useOnScreen();
  const completion=useRef<CatalogCompletion|null>(null);
  completion.current=visible && onScreen && !locked ? catalog : null;
  const current=useRef(false), activation=useRef(0);
  current.current=visible && onScreen && available && !closing && !lost;
  useLayoutEffect(()=>{activation.current++;return ()=>{activation.current++;};},[visible,onScreen,available,closing,lost]);
  const maxKiB=engine==="duckdb"?128:512, maxBytes=maxKiB*1024;
  const oversized=useMemo(()=>draft.source.length>maxBytes || (draft.source.length*3>maxBytes && new TextEncoder().encode(draft.source).length>maxBytes),[draft.source,maxBytes]);
  const exact=preview && isSameDraft(preview.draft,draft) ? preview : null;
  const context:EditorScope=selected?"selection":"statement";
  const hasText=useMemo(()=>/\S/.test(draft.source),[draft.source]);
  const range=exact?.ranges[0];
  const confirmedLabel=range && (selected ? "Selected "+rangeLabel(range.startLine,exact!.ranges.at(-1)!.endLine)
    : "Current "+rangeLabel(range.startLine,range.endLine));
  const formatOK=!locked && !oversized && hasText;
  const canUndo=!!undo.current && editor.current?.view.getModel()?.getAlternativeVersionId()===undo.current.version;
  const canRun=(scope:EditorScope)=>formatOK && (scope!=="selection" || selected) && (scope!==exact?.scope || !!exact.ranges.length);
  const canExport=canRun(context) && (!exact || exact.ranges.length===1);
  useLayoutEffect(()=>{
    if(!host.current) return;
    const instance=createEditor(host.current,name,id,starter,()=>null,setNote,()=>{
      if(editor.current) setDraft(readDraft(editor.current.view));
    },engine,preserveSource,undefined,undefined,()=>completion.current);
    editor.current=instance; setDraft(readDraft(instance.view));
    const history=instance.view.getModel()!.onDidChangeContent(event=>{
      const previous=undo.current;
      if(event.isUndoing && previous && instance.view.getModel()!.getAlternativeVersionId()===previous.beforeVersion) {
        setNote("Formatting undone.");
        queueMicrotask(()=>{if(editor.current===instance) instance.view.setSelection(previous.before);});
      }
    });
    return ()=>{formatJob.current?.abort();history.dispose();editor.current=null;instance.dispose();};
  },[id,name,starter,engine,preserveSource]);
  useLayoutEffect(()=>{editor.current?.view.updateOptions({readOnly:closing});},[closing]);
  useSqlEditorActivation(visible && onScreen, editor);
  useEffect(()=>{
    if(!visible || !onScreen){setMenu(null);formatJob.current?.abort();return;}
  },[visible,onScreen]);
  useEffect(()=>{
    if(!visible || !onScreen || !available || lost || busy || !hasText || oversized) {setPreview(null);return;}
    let live=true;
    const timer=window.setTimeout(async()=>{
      try {
        const ranges=await bridge.preview(owner,input(draft,context));
        if(live)setPreview({draft,scope:context,ranges,message:""});
      } catch(reason) {
        if(live)setPreview({draft,scope:context,ranges:[],message:nativeMessage(reason,"The native editor could not confirm these SQL boundaries.")});
      }
    },125);
    return ()=>{live=false;clearTimeout(timer);};
  },[draft,visible,onScreen,available,lost,busy,oversized,hasText,context,owner,bridge]);
  useLayoutEffect(()=>{
    const instance=editor.current;
    if(!instance) return;
    const markers=instance.decorations.getRanges();
    if(!visible || !onScreen || !available || lost || busy || !hasText || oversized || exact && !confirmedLabel) {
      if(markers.length) instance.decorations.clear();
      setSettled(null);
    } else if(exact && confirmedLabel) {
      const ranges=exact.ranges;
      if(ranges.length!==markers.length || ranges.some((range,i)=>range.startLine!==markers[i].startLineNumber || range.endLine!==markers[i].endLineNumber)) {
        markEditorScope(instance,ranges.map(range=>({range,keys:[],occurrences:[]})));
      }
      setSettled(previous=>previous?.scope===context && previous.label===confirmedLabel ? previous : {scope:context,label:confirmedLabel});
    } else if(settled && (settled.scope!==context || !markers.some(mark=>draft.line>=mark.startLineNumber && draft.line<=mark.endLineNumber))) {
      instance.decorations.clear();
      setSettled(null);
    }
  },[visible,onScreen,available,lost,busy,hasText,oversized,exact,confirmedLabel,context,draft.line,settled]);

  function execute(scope:EditorScope) {
    setMenu(null);
    const exactDraft=editor.current && readDraft(editor.current.view);
    if(locked || oversized || !exactDraft || !exactDraft.source.trim() || (scope==="selection" && exactDraft.from===exactDraft.to)) return;
    if(exact?.scope===scope && isSameDraft(exactDraft,exact.draft) && !exact.ranges.length) return;
    const issued=activation.current;
    requestAnimationFrame(()=>void start(input(exactDraft,scope),()=>activation.current===issued && current.current && !!editor.current && !document.querySelector("dialog[open]")
      && isSameDraft(exactDraft,readDraft(editor.current.view))));
  }
  function exportInput() {
    const exactDraft=editor.current && readDraft(editor.current.view);
    if(locked || oversized || !current.current || !exactDraft?.source.trim()) return null;
    const scope=exactDraft.from===exactDraft.to ? "statement" : "selection";
    if(exact?.scope===scope && isSameDraft(exactDraft,exact.draft) && exact.ranges.length!==1) return null;
    return input(exactDraft,scope);
  }
  async function format() {
    const view=editor.current?.view;
    if(!view || locked || oversized || !draft.source.trim() || formatJob.current) return;
    const original=readDraft(view), whole=original.from===original.to;
    const piece=whole ? original.source : original.source.slice(original.from,original.to);
    const issued=activation.current;
    const job=new AbortController();formatJob.current=job;setFormatting(true);setNote("");
    try {
      const candidate=await bridge.format(owner,original.source,original.from,original.to);
      if(job.signal.aborted || issued!==activation.current || !current.current || !editor.current || document.querySelector("dialog[open]") || !isSameDraft(original,readDraft(view))) return;
      if(candidate===piece) {setNote("SQL is already formatted.");return;}
      undo.current=replaceWithFormat(view,candidate);setDraft(readDraft(view));setNote(whole?"Formatted document.":"Formatted selection.");view.focus();
    } catch(reason) {if(!job.signal.aborted) setNote(nativeMessage(reason,"Formatting is unavailable for this SQL range."));}
    finally {if(formatJob.current===job) formatJob.current=null;if(editor.current)setFormatting(false);}
  }
  function undoFormat() {
    const view=editor.current?.view, previous=undo.current;
    if(!canUndo || !previous || !view) return;
    view.trigger("format-toolbar","undo",null);view.setSelection(previous.before);view.focus();setNote("Formatting undone.");
  }
  const shortcuts=useRef({context,execute,format});
  shortcuts.current={context,execute,format};
  useEffect(()=>{
    if(!visible || !onScreen) return;
    function key(event:KeyboardEvent) {
      if(event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      if(event.key==="F6") {
        event.preventDefault();event.stopPropagation();
        if(editor.current?.view.hasTextFocus()) document.getElementById(tabId)?.focus(); else editor.current?.view.focus();
        return;
      }
      if(!(event.target instanceof Element) || !event.target.closest("#"+CSS.escape(queryId))) return;
      const modifier=event.metaKey||event.ctrlKey;
      const pretty=!modifier && event.altKey && event.shiftKey && (event.code==="KeyF"||event.key.toLowerCase()==="f");
      if(!pretty && !(modifier && event.key==="Enter")) return;
      event.preventDefault();event.stopPropagation();if(event.repeat) return;
      if(pretty) void shortcuts.current.format();
      else if(!(event.altKey && event.shiftKey)) shortcuts.current.execute(event.shiftKey?"all":event.altKey?"statement":shortcuts.current.context);
    }
    window.addEventListener("keydown",key,true);return ()=>window.removeEventListener("keydown",key,true);
  },[visible,onScreen,queryId,tabId]);
  const scopeNote=oversized ? "SQL exceeds the "+maxKiB+" KiB editor limit." : exact?.message ? exact.message :
    confirmedLabel ?? (!exact && settled?.scope===context ? settled.label :
      !hasText ? "Unsent draft" : busy ? "Submitted SQL" : selected ? "Selection" : "Current statement");

  return {host,tabId,draft,selected,menu,setMenu,note,formatting,locked,canUndo,canRun,canExport,context,formatOK,format,undoFormat,execute,exportInput,scopeNote,current,activation};
}
