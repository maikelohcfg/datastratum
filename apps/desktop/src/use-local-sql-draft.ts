import {useEffect,useLayoutEffect,useMemo,useRef,useState} from "react";
import type {EditorScope,EditorRange} from "../../../packages/contracts/src/index";
import {blankDraft,createEditor,isSameDraft,markEditorScope,readDraft,replaceWithFormat,type Draft} from "./sql-editor";
import {nativeMessage,rangeLabel,type EditorKey} from "./sql-native";
import type {LocalSqlInput} from "./local-sql-native";
import {useOnScreen} from "./native";

type Scope = {ranges:EditorRange[];message:string};
type Preview = {draft:Draft;all:Scope;statement:Scope;selection:Scope};
function input(draft:Draft,scope:EditorScope):LocalSqlInput {
  return {sql:draft.source,scope,start:scope==="statement" ? draft.caret : draft.from,end:scope==="statement" ? draft.caret : draft.to};
}

type DraftBridge={
  preview:(owner:EditorKey,input:LocalSqlInput)=>Promise<EditorRange[]>;
  format:(owner:EditorKey,sql:string,start:number,end:number)=>Promise<string>;
};
type DraftOptions={
  id:string; name:string; engine:"sqlite"|"duckdb"; starter:string; visible:boolean; available:boolean; closing:boolean;
  busy:boolean; lost:boolean; uncertain:boolean; owner:EditorKey; bridge:DraftBridge;
  start:(input:LocalSqlInput,stillSelected:()=>boolean)=>Promise<void>;
};
export function useLocalSqlDraft({id,name,engine,starter,visible,available,closing,busy,lost,uncertain,owner,bridge,start}:DraftOptions) {
  const host=useRef<HTMLDivElement>(null);
  const queryId=engine+"-query-"+id, tabId=engine+"-tab-"+id;
  const editor=useRef<ReturnType<typeof createEditor>|null>(null);
  const [draft,setDraft]=useState<Draft>(blankDraft), [preview,setPreview]=useState<Preview|null>(null);
  const [menu,setMenu]=useState<"run"|"tx"|null>(null), [note,setNote]=useState("");
  const [formatting,setFormatting]=useState(false), formatJob=useRef<AbortController|null>(null);
  const undo=useRef<ReturnType<typeof replaceWithFormat>|null>(null);
  const selected=draft.from!==draft.to;
  const locked=!available || closing || lost || busy || uncertain || formatting;
  const current=useRef(false), activation=useRef(0);
  current.current=visible && available && !closing && !lost;
  useLayoutEffect(()=>{activation.current++;return ()=>{activation.current++;};},[visible,available,closing,lost]);
  const maxKiB=engine==="duckdb"?128:512, maxBytes=maxKiB*1024;
  const oversized=useMemo(()=>draft.source.length>maxBytes || (draft.source.length*3>maxBytes && new TextEncoder().encode(draft.source).length>maxBytes),[draft.source,maxBytes]);
  const exact=preview && isSameDraft(preview.draft,draft) ? preview : null;
  const context:EditorScope=selected?"selection":"statement";
  const scope=exact?.[context];
  const formatOK=!locked && !oversized && !!draft.source.trim() && !!(selected ? exact?.selection : exact?.all)?.ranges.length;
  const canUndo=!!undo.current && editor.current?.view.getModel()?.getAlternativeVersionId()===undo.current.version;
  const canRun=(scope:EditorScope)=>!locked && !oversized && !!exact?.[scope].ranges.length;
  useLayoutEffect(()=>{
    if(!host.current) return;
    const instance=createEditor(host.current,name,id,starter,()=>null,setNote,()=>{
      if(editor.current) setDraft(readDraft(editor.current.view));
    },engine);
    editor.current=instance; setDraft(readDraft(instance.view));
    const history=instance.view.getModel()!.onDidChangeContent(event=>{
      const previous=undo.current;
      if(event.isUndoing && previous && instance.view.getModel()!.getAlternativeVersionId()===previous.beforeVersion) {
        setNote("Formatting undone.");
        queueMicrotask(()=>{if(editor.current===instance) instance.view.setSelection(previous.before);});
      }
    });
    return ()=>{formatJob.current?.abort();history.dispose();editor.current=null;instance.dispose();};
  },[id,name,starter,engine]);
  useLayoutEffect(()=>{editor.current?.view.updateOptions({readOnly:closing});},[closing]);
  useEffect(()=>{
    if(!visible){setMenu(null);formatJob.current?.abort();return;}
    const frame=requestAnimationFrame(()=>{if(!document.querySelector("dialog[open]")) {editor.current?.view.layout();editor.current?.view.focus();}});
    return ()=>cancelAnimationFrame(frame);
  },[visible]);
  useEffect(()=>{
    if(!visible || !available || lost || busy || !draft.source.trim() || oversized) {setPreview(null);return;}
    let live=true;
    async function describe(scope:EditorScope):Promise<Scope> {
      if(scope==="selection" && !selected) return {ranges:[],message:"Select complete statements."};
      try {return {ranges:await bridge.preview(owner,input(draft,scope)),message:""};}
      catch(reason) {return {ranges:[],message:nativeMessage(reason,"The native editor could not confirm these SQL boundaries.")};}
    }
    const timer=window.setTimeout(async()=>{
      const all=await describe("all");
      if(!live)return;
      const statement=await describe("statement");
      if(!live)return;
      const selection=await describe("selection");
      if(live) setPreview({draft,all,statement,selection});
    },125);
    return ()=>{live=false;clearTimeout(timer);};
  },[draft,visible,available,lost,busy,oversized,selected,owner,bridge]);
  useEffect(()=>{
    if(editor.current) markEditorScope(editor.current,(scope?.ranges??[]).map(range=>({range,keys:[],occurrences:[]})));
  },[scope]);

  function execute(scope:EditorScope) {
    setMenu(null);
    const exactDraft=editor.current && readDraft(editor.current.view);
    if(locked || oversized || !exactDraft || !exactDraft.source.trim() || (scope==="selection" && exactDraft.from===exactDraft.to)) return;
    if(exact && isSameDraft(exactDraft,exact.draft) && !exact[scope].ranges.length) return;
    const issued=activation.current;
    requestAnimationFrame(()=>void start(input(exactDraft,scope),()=>activation.current===issued && current.current && !!editor.current && !document.querySelector("dialog[open]")
      && isSameDraft(exactDraft,readDraft(editor.current.view))));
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
  const onScreen=useOnScreen();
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
  const range=scope?.ranges[0], ordinal=exact?.all.ranges.findIndex(r=>r.from===range?.from && r.to===range.to) ?? -1;
  const scopeNote=oversized ? "SQL exceeds the "+maxKiB+" KiB editor limit." : scope?.message ? scope.message :
    range ? (selected ? "Selected "+rangeLabel(range.startLine,scope!.ranges.at(-1)!.endLine) : ordinal>=0 ? "Statement "+(ordinal+1)+" of "+exact!.all.ranges.length : "Current "+rangeLabel(range.startLine,range.endLine))
      : !draft.source.trim() ? "Unsent draft" : busy ? "Submitted SQL" : "Checking statement boundaries…";

  return {host,draft,selected,menu,setMenu,note,formatting,locked,canUndo,canRun,context,formatOK,format,undoFormat,execute,scopeNote,current,activation};
}
