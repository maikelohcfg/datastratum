import {lazy,Suspense,useEffect,useRef,useState} from "react";
import type {CSSProperties} from "react";
import type {DiagramObjectRef,SqlServerCatalogObject,SqlServerGridOpened,SqlServerOpened,WorkspaceList} from "../../../packages/contracts/src/index";
import {CommandPalette,navigateTabs} from "./layout";
import {Icon} from "./icons";
import {server,problem} from "./sqlserver-native";
import {sqlServerGrid,gridProblem} from "./sqlserver-grid-native";
import {catalogText} from "./catalog-identifier";
import {ExplorerActionMenu} from "./explorer-action-menu";
import type {ExplorerObject} from "./explorer-identity";
import {liveDiagram} from "./live-diagram-native";
import {invoke,signalReady,WorkspaceKey} from "./native";
import {ShortcutPreferences,useWorkbenchShortcuts,shortcutAria,shortcutText} from "./workbench-shortcuts";
const ServerDocument=lazy(()=>import("./sqlserver-document").then(m=>({default:m.ServerDocument})));
const ServerGrid=lazy(()=>import("./sqlserver-grid-workspace"));
const LiveDiagramWorkspace=lazy(()=>import("./live-diagram-workspace"));
const DataMovementWorkspace=lazy(()=>import("./data-movement-workspace"));
import "./sql-workspace.css";
import "./table-workspace.css";
import "./sqlserver-workbench.css";

type Doc={kind:"query";id:string;opened:SqlServerOpened;name:string}
  |{kind:"diagram";id:string;opened:SqlServerOpened;name:string;owned:boolean}
  |{kind:"data";id:string;opened:SqlServerGridOpened;name:string;objectId:number};
export default function SqlServerWorkbench(){
  const [docs,setDocs]=useState<Doc[]>([]),[active,select]=useState(""),[closing,setClosing]=useState("");
  const [opening,setOpening]=useState(false),[issue,setIssue]=useState(""),[palette,setPalette]=useState(false);
  const [side,setSide]=useState(()=>!matchMedia("(max-width:760px)").matches);
  const [workspace,setWorkspace]=useState<string|null>(null);
  const [explorerHost,setExplorerHost]=useState<HTMLDivElement|null>(null);
  const [reveal,setReveal]=useState<{object:ExplorerObject;serial:number}|null>(null);
  const [diagramFocus,setDiagramFocus]=useState<{object:DiagramObjectRef;request:number;sessionId:string}>();
  const [movement,setMovement]=useState<{mode:"copy"|"migrate";sessionId?:string;object?:DiagramObjectRef}|null>(null);
  const request=useRef(0);
  const selected=docs.find(doc=>doc.id===active);
  const owner = selected?.kind === "data" ? selected.opened.table.connectionId : selected?.opened.sessionId;
  const explorerOwner = reveal?.object.sessionId ?? owner;
  const currentObject = selected?.kind === "data" ? sqlServerObject(selected.opened.table.connectionId, selected.opened.identity.database, selected.opened.table) : null;
  function revealObject(object: ExplorerObject) { setSide(true); setReveal({object,serial:++request.current}); }
  function showInDiagram(opened: SqlServerOpened, object: DiagramObjectRef) {
    const id="tds-diagram-"+opened.sessionId;
    setDiagramFocus({object,request:++request.current,sessionId:opened.sessionId});
    setReveal(null);
    setDocs(previous=>previous.some(doc=>doc.id===id) ? previous : [...previous,{kind:"diagram",id,opened,name:"Database diagram",owned:false}]);
    select(id);
  }
  function move(mode:"copy"|"migrate",sessionId?:string,object?:DiagramObjectRef) { setMovement({mode,sessionId,object}); }
  const count=useRef(0),live=useRef(true),pending=useRef(false);
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(v=>!v),side:()=>setSide(v=>!v)});
  useEffect(()=>{
    let active=true;live.current=true;signalReady();
    void invoke<WorkspaceList>("workspaces_list").then(list=>{
      if(active)setWorkspace(list.keys[0] ?? null);
    }).catch(()=>{});
    return ()=>{active=false;live.current=false;};
  },[]);
  async function open(kind: "query" | "diagram" = "query"){
    if(pending.current)return;
    const diagram = kind === "diagram" && docs.find(doc => doc.kind === "diagram" && doc.owned);
    if (diagram) { setReveal(null); select(diagram.id); return; }
    pending.current=true;setOpening(true);setIssue("");
    try{const opened=await server.open();
      if(!live.current){await server.close(opened.sessionId,false);return;}
      if(!opened.sessionId || !opened.identity || !Number.isInteger(opened.identity.spid))throw Error("Invalid session receipt.");
      const name=kind === "diagram" ? "Database diagram" : "Query "+(++count.current);
      const doc:Doc=kind==="diagram" ? {kind,id:opened.sessionId,name,opened,owned:true} : {kind,id:opened.sessionId,name,opened};
      setDocs(previous=>[...previous,doc]);setReveal(null);select(opened.sessionId);
    }catch(e){if(live.current)setIssue(problem(e,"Could not confirm a new SQL Server session."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  async function openGrid(sessionId:string,item:SqlServerCatalogObject){
    if(pending.current)return;
    const prior=docs.find(doc=>doc.kind==="data" && doc.objectId===item.id && doc.opened.table.connectionId===sessionId);
    if(prior){setReveal(null);select(prior.id);return;}
    pending.current=true;setOpening(true);setIssue("");
    try{
      const opened=await sqlServerGrid.open(sessionId,item.id),id=opened.table.tabId;
      if(!live.current){await sqlServerGrid.close(id);return;}
      if(!id || opened.table.connectionId!==sessionId || opened.table.schema!==item.schema || opened.table.name!==item.name ||
        opened.table.columns.length!==opened.valueTypes.length){if(id)await sqlServerGrid.close(id);throw Error("Invalid Table Data receipt.");}
      const name=catalogText(item.schema).text+"."+catalogText(item.name).text;
      setDocs(previous=>[...previous,{kind:"data",id,name,opened,objectId:item.id}]);setReveal(null);select(id);
    }catch(e){if(live.current)setIssue(gridProblem(e,"Could not open SQL Server Table Data."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  function remove(id:string){
    setDocs(current=>current.filter(doc=>doc.id!==id));setClosing(current=>current===id?"":current);
    select(current=>current===id?(docs.filter(doc=>doc.id!==id).at(-1)?.id ?? ""):current);
  }
  async function closeDiagram(id: string) {
    if (pending.current) return;
    const diagram=docs.find(doc=>doc.kind==="diagram" && doc.id===id);
    if (diagram?.kind === "diagram" && !diagram.owned) { remove(id); return; }
    pending.current = true; setClosing(id); setIssue("");
    try { await server.close(id, false); remove(id); }
    catch (reason) { setIssue(problem(reason, "Could not close the diagram session.")); }
    finally { pending.current = false; setClosing(""); }
  }
  return <WorkspaceKey.Provider value={workspace}><div className="workbench tds-shell" data-side={side} style={{"--side-width":side?"238px":"0px"} as CSSProperties}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark"><b/><b/><b/></span></div>
      <button className="rail-button" aria-pressed={side} onClick={()=>setSide(v=>!v)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled={opening} onClick={()=>void open("diagram")}><Icon name="schema"/>Database diagram</button>
      <button className="rail-button" disabled={opening} onClick={()=>void open()}><Icon name="plus"/>New query</button><ShortcutPreferences/></nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/><span className="workspace-name">SQL Server</span>
      <div className="header-actions"><button id="open-commands" className="command-button" aria-label="Find a command" aria-keyshortcuts={shortcutAria(keys.palette)} onClick={()=>setPalette(true)}>
        <Icon name="search"/><span>Find a command</span>{keys.palette && <kbd>{shortcutText(keys.palette)}</kbd>}</button>
      <button className="icon-button" aria-label="Toggle side panel" aria-pressed={side} aria-keyshortcuts={shortcutAria(keys.side)} onClick={()=>setSide(v=>!v)}><Icon name="side"/></button></div></header>
    <div className="editor-tabs tds-tabs" role="tablist" aria-label="SQL Server editors" onKeyDown={navigateTabs}>{docs.map(doc=>{
      const {kind,id,name}=doc;
      const object=doc.kind==="data" ? sqlServerObject(doc.opened.table.connectionId,doc.opened.identity.database,doc.opened.table) : null;
      const anchor=<button className="editor-tab" role="tab" id={"tds-tab-"+id} aria-selected={!movement && active===id} tabIndex={!movement && active===id?0:-1}
        title={object ? [object.database,object.schema,object.name].map(part=>catalogText(part).text).join(".") : undefined}
        onClick={()=>{setMovement(null);setReveal(null);select(id);}} onKeyDown={event => { if (event.key === "Delete" && kind === "diagram") { event.preventDefault(); void closeDiagram(id); } }}><Icon name={kind==="data"?"table":kind==="diagram"?"schema":"code"}/>{name}</button>;
      return <div className="sql-doc-tab" key={id}>
      {object ? <ExplorerActionMenu anchor={anchor} label={"Actions for " + name} trigger={false}
        items={[{label:"Reveal in Explorer",icon:"side",run:()=>revealObject(object)}]}/> : anchor}
      <button className="sql-close-tab" aria-label={"Close "+name} onClick={()=>{if (kind === "diagram") void closeDiagram(id); else { setMovement(null);select(id);setClosing(id); }}}><Icon name="close"/></button></div>;})}
      {movement && <div className="sql-doc-tab"><button className="editor-tab" role="tab" aria-selected="true" aria-controls="tds-movement" id="tds-movement-tab">
        <Icon name="activity"/>{movement.mode==="copy"?"Transfer data":"Migrate schema and data"}</button>
        <button className="sql-close-tab" aria-label="Close data movement" onClick={()=>setMovement(null)}><Icon name="close"/></button></div>}
      <button className="icon-button" aria-label="New SQL editor" disabled={opening} onClick={()=>void open()}><Icon name="plus"/></button></div>
    <div className="tds-explorer-host" ref={setExplorerHost}/>
    {!docs.length && !movement && <><aside className="side-panel" hidden={!side} aria-label="Workspace navigation"><div className="side-heading"><h1>Explorer</h1></div>
      <p className="side-note">Open an editor session to browse the database.</p></aside>
      <main className="tds-pane empty-workspace"><Icon name="database"/><h2>SQL Server workbench</h2><p>Each query tab opens a verified connection to the configured server.</p>
      <button className="sql-button sql-primary" disabled={opening} onClick={()=>void open()}>{opening?"Opening session…":"Open SQL Server session"}</button></main>
      <footer className="status-bar">SQL Server · No open session</footer></>}
    {docs.map(doc=>{
      const {id}=doc,controls={visible:!movement && active===id,side,closeRequested:closing===id,keep:()=>setClosing(""),remove:()=>remove(id),newQuery:()=>void open()};
      if (doc.kind === "diagram") return <div className="tds-document" key={id}>
        {doc.owned && <Suspense><ServerDocument {...controls} visible={false} opened={doc.opened} name={doc.name}
          openGrid={item=>void openGrid(doc.opened.sessionId,item)} openingGrid={opening}
          explorerHost={explorerHost} explorerVisible={!movement && explorerOwner===doc.opened.sessionId}
          currentObject={currentObject?.sessionId===doc.opened.sessionId ? currentObject : null}
          reveal={reveal} showInDiagram={object=>{setDiagramFocus({object,request:++request.current,sessionId:doc.opened.sessionId});setReveal(null);select(id);}}
          transfer={item=>move("copy",doc.opened.sessionId,item)} migrate={()=>move("migrate",doc.opened.sessionId)} notice={setIssue}/></Suspense>}
        <div className="tds-pane live-diagram-panel" role="tabpanel" aria-labelledby={"tds-tab-"+id} hidden={!!movement || active!==id}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={!movement && active===id}
          focusObject={diagramFocus?.sessionId===doc.opened.sessionId ? diagramFocus : undefined}
          revealObject={object => revealObject(sqlServerObject(doc.opened.sessionId,doc.opened.identity.database,object))}
          openData={object => { void server.objects(doc.opened.sessionId,0,object.name,object.schema,true).then(page=>{
            const item=page.items.find(item=>item.name===object.name && item.schema===object.schema);
            if (item) void openGrid(doc.opened.sessionId,item); else setIssue("This table is unavailable in Explorer.");
          }, reason=>setIssue(problem(reason,"This table is unavailable in Explorer."))); }}
          schemaSource={{ engine: "sqlserver", sessionId: doc.opened.sessionId }}
          load={page => liveDiagram({ engine: "sqlserver", sessionId: doc.opened.sessionId }, page)}/></Suspense>
        </div></div>;
      return <Suspense key={id} fallback={active===id?<div className="tds-pane empty-workspace" role="status">Opening {doc.kind==="data"?"Table Data":"editor"}…</div>:null}>
        {doc.kind==="query"?<ServerDocument {...controls} opened={doc.opened} name={doc.name} openGrid={item=>void openGrid(id,item)} openingGrid={opening}
          explorerHost={explorerHost} explorerVisible={!movement && explorerOwner===id}
          currentObject={currentObject?.sessionId===id ? currentObject : null} reveal={reveal} showInDiagram={item=>showInDiagram(doc.opened,item)}
          transfer={item=>move("copy",id,item)} migrate={()=>move("migrate",id)} notice={setIssue}/>
          :<ServerGrid {...controls} side={false} opened={doc.opened} revealInExplorer={()=>revealObject(sqlServerObject(doc.opened.table.connectionId,doc.opened.identity.database,doc.opened.table))}/>}
      </Suspense>;
    })}
    {movement && <div className="tds-pane" id="tds-movement" role="tabpanel" aria-labelledby="tds-movement-tab">
      <Suspense fallback={<p role="status">Opening data movement…</p>}><DataMovementWorkspace mode={movement.mode}
        initialSource={movement.sessionId ? { workspaceId: workspace ?? undefined, sessionId: movement.sessionId,
          schema: movement.object?.schema, object: movement.object?.name } : undefined} close={()=>setMovement(null)}/></Suspense>
    </div>}
    {issue && <div className="tds-open-issue" role="status">{issue}<button className="text-action" onClick={()=>setIssue("")}>Dismiss</button></div>}
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={[{label:"New SQL editor",run:()=>void open()},{label:"Database diagram",run:()=>void open("diagram")},{label:"Toggle side panel",run:()=>setSide(v=>!v),shortcut:shortcutText(keys.side)},
      {label:"Transfer data…",run:()=>move("copy")},...(owner ? [{label:"Migrate schema and data…",run:()=>move("migrate",owner)}] : []),
      ...(currentObject ? [{label:"Reveal in Explorer",run:()=>revealObject(currentObject)}] : [])]}/>}
  </div></WorkspaceKey.Provider>;
}

function sqlServerObject(sessionId:string,database:string,object:DiagramObjectRef): ExplorerObject {
  return {engine:"sqlserver",sessionId,database,schema:object.schema,name:object.name,kind:"relation"};
}
