import { ConnectedHome } from "./workbench-home";
import { mergeCommands, useLocalNavigation } from "./workbench-navigation";
import {lazy,Suspense,useContext,useEffect,useRef,useState} from "react";
import type {CSSProperties} from "react";
import type {DiagramObjectRef,MovementMode,SqlServerCatalogObject,SqlServerGridOpened,SqlServerOpened,WorkspaceList} from "../../../packages/contracts/src/index";
import {CommandPalette} from "./layout";
import {Icon} from "./icons";
import {server,problem} from "./sqlserver-native";
import {sqlServerGrid,gridProblem} from "./sqlserver-grid-native";
import {catalogText} from "./catalog-identifier";
import {ExplorerActionMenu} from "./explorer-action-menu";
import type {ExplorerObject} from "./explorer-identity";
import {liveDiagram} from "./live-diagram-native";
import {invoke,signalReady,WorkspaceKey,type Target} from "./native";
import {CommandButton,useWorkbenchShortcuts,shortcutAria,shortcutText} from "./workbench-shortcuts";
import {DocumentStrip,DocumentTabs,useActiveExplorerObject,useExplorerAction,useRevealExplorerObject,WorkspacePresentation, useDocumentTabId } from "./workspace-documents";
import {useMovementDocument} from "./movement-document";
const ServerDocument=lazy(()=>import("./sqlserver-document").then(m=>({default:m.ServerDocument})));
const ServerGrid=lazy(()=>import("./sqlserver-grid-workspace"));
const LiveDiagramWorkspace=lazy(()=>import("./live-diagram-workspace"));
import "./sql-workspace.css";
import "./table-workspace.css";
import "./sqlserver-workbench.css";

type Doc={kind:"query";id:string;opened:SqlServerOpened;name:string;initialSql?:string}
  |{kind:"diagram";id:string;opened:SqlServerOpened;name:string;owned:boolean}
  |{kind:"data";id:string;opened:SqlServerGridOpened;name:string;objectId:number};
export default function SqlServerWorkbench({saved,editorRisk}: {saved?: {workspace?:string; target:Target};editorRisk?:{current:boolean}} = {}){
  const documentTabId = useDocumentTabId();
  const [docs,setDocs]=useState<Doc[]>([]),[active,select]=useState(""),[closing,setClosing]=useState("");
  const [opening,setOpening]=useState(false),[issue,setIssue]=useState(""),[palette,setPalette]=useState(false);
  // The standalone Explorer overlays the first columns at this width.
  // Remember the wide layout, and only show an overlay when explicitly opened.
  const [narrow,setNarrow]=useState(()=>matchMedia("(max-width:760px)").matches);
  const [docked,setDocked]=useState(true),[overlay,setOverlay]=useState(false);
  const [side,setSide]=narrow ? [overlay,setOverlay] as const : [docked,setDocked] as const;
  useEffect(()=>{
    if(saved) return;
    const query=matchMedia("(max-width:760px)");
    const resize=()=>{setNarrow(query.matches);setOverlay(false);};
    query.addEventListener("change",resize);
    return ()=>query.removeEventListener("change",resize);
  },[!!saved]);
  const [launcherWorkspace,setWorkspace]=useState<string|null>(null);
  const workspace=saved?.workspace ?? launcherWorkspace;
  const presentation=useContext(WorkspacePresentation);
  const transport=saved?.target.engine.split(" · ")[1] ?? "Verified TLS";
  useEffect(()=>{
    if(!editorRisk) return;
    editorRisk.current=docs.length>0;
    return ()=>{editorRisk.current=false;};
  },[docs.length,editorRisk]);
  const [explorerHost,setExplorerHost]=useState<HTMLDivElement|null>(null);
  const [reveal,setReveal]=useState<{object:ExplorerObject;serial:number}|null>(null);
  const [diagramFocus,setDiagramFocus]=useState<{object:DiagramObjectRef;request:number;sessionId:string}>();
  const movement=useMovementDocument(source=>docs.some(doc=>doc.kind!=="data" && doc.opened.sessionId===source.sessionId),setIssue);
  const request=useRef(0);
  const selected=docs.find(doc=>doc.id===active);
  const owner = selected?.kind === "data" ? selected.opened.table.connectionId : selected?.opened.sessionId;
  const explorerOwner = reveal?.object.sessionId ?? owner;
  const currentObject = selected?.kind === "data" ? sqlServerObject(saved?.target.sessionId ?? selected.opened.table.connectionId, selected.opened.identity.database, selected.opened.table) : null;
  useActiveExplorerObject(currentObject);
  const revealShared=useRevealExplorerObject();
  function revealObject(object: ExplorerObject) {
    if(saved && revealShared) { revealShared({...object,sessionId:saved.target.sessionId}); return; }
    setSide(true); setReveal({object,serial:++request.current});
  }
  function showInDiagram(opened: SqlServerOpened, object: DiagramObjectRef) {
    const id="tds-diagram-"+opened.sessionId;
    setDiagramFocus({object,request:++request.current,sessionId:opened.sessionId});
    setReveal(null);
    setDocs(previous=>previous.some(doc=>doc.id===id) ? previous : [...previous,{kind:"diagram",id,opened,name:"Database diagram",owned:false}]);
    select(id);
  }
  function move(mode:MovementMode,sessionId?:string,object?:DiagramObjectRef) {
    if(saved && presentation) { presentation.openMovement(mode,saved.target.sessionId,object); return; }
    movement.open({mode,initialSource:sessionId ? {workspaceId:workspace ?? undefined,sessionId,schema:object?.schema,object:object?.name} : undefined});
  }
  const count=useRef(0),live=useRef(true),pending=useRef(false);
  const toggleSide=()=>saved && presentation ? presentation.toggleExplorer() : setSide(v=>!v);
  const keys=useWorkbenchShortcuts({palette:()=>setPalette(v=>!v),side:toggleSide});
  useEffect(()=>{
    let active=true;live.current=true;signalReady();
    if(!saved?.workspace) void invoke<WorkspaceList>("workspaces_list").then(list=>{
      if(active)setWorkspace(list.keys[0] ?? null);
    }).catch(()=>{});
    return ()=>{active=false;live.current=false;};
  },[saved?.workspace]);
  useExplorerAction(action=>{
    if(!saved) return false;
    if(action.kind==="ai-handoff") {
      if (!workspace || !action.available() || action.sessionId !== saved.target.sessionId || action.approval.scope.database !== saved.target.database) return true;
      if (pending.current) { action.fail("Finish opening the current SQL Server document before opening the assistant request."); return true; }
      const { sql, object } = action.approval;
      if (sql !== null) void open("query", undefined, sql, action.available);
      else if (object) {
        const session = saved.target.sessionId;
        void server.catalogObjects(workspace, session, 0, object.name, object.namespace, true).then(page => {
          if (!action.available()) return;
          const table = page.items.find(item => item.name === object.name && item.schema === object.namespace && item.kind === object.kind);
          if (table) return openGrid(session, table, action.available);
          action.fail("The reviewed SQL Server object is no longer available.");
        }).catch(() => action.fail("The reviewed SQL Server object could not be located in its original database."));
      }
      return true;
    }
    if(action.kind==="query" && action.sessionId!==saved.target.sessionId) return true;
    if(pending.current) return false;
    if(action.kind==="query") { void open(); return true; }
    if(action.kind==="diagram") { void open("diagram"); return true; }
    if(action.kind==="diagram-object") { void open("diagram",action.object); return true; }
    if(action.kind==="sqlserver-object") {
      void openGrid(saved.target.sessionId,{id:action.id,name:action.name,schema:action.schema,kind:action.objectKind}); return true;
    }
    return false;
  });
  async function open(kind: "query" | "diagram" = "query", focus?: DiagramObjectRef, initialSql?: string, stillCurrent?: () => boolean){
    if(pending.current || stillCurrent?.() === false)return;
    const diagram = kind === "diagram" && docs.find(doc => doc.kind === "diagram" && doc.owned);
    if (diagram && diagram.kind==="diagram") {
      if(focus) setDiagramFocus({object:focus,request:++request.current,sessionId:diagram.opened.sessionId});
      movement.deactivate();setReveal(null);select(diagram.id);return;
    }
    pending.current=true;setOpening(true);setIssue("");
    try{
      if(saved && !workspace) throw "The SQL Server workspace is unavailable.";
      const opened=await server.open(saved ? workspace! : undefined,saved?.target.sessionId);
      if(!live.current || stillCurrent?.() === false || initialSql && opened.identity?.database !== saved?.target.database){await server.close(opened.sessionId,false);return;}
      if(!opened.sessionId || !opened.identity || !Number.isInteger(opened.identity.spid))throw Error("Invalid session receipt.");
      const name=kind === "diagram" ? "Database diagram" : (initialSql ? "Assistant draft " : "Query ")+(++count.current);
      const doc:Doc=kind==="diagram" ? {kind,id:opened.sessionId,name,opened,owned:true} : {kind,id:opened.sessionId,name,opened,initialSql};
      if(focus) setDiagramFocus({object:focus,request:++request.current,sessionId:opened.sessionId});
      setDocs(previous=>[...previous,doc]);movement.deactivate();setReveal(null);select(opened.sessionId);
    }catch(e){if(live.current)setIssue(problem(e,"Could not confirm a new SQL Server session."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  async function openGrid(sessionId:string,item:SqlServerCatalogObject,stillCurrent?:()=>boolean){
    if(pending.current || stillCurrent?.() === false)return;
    const source=saved?.target.sessionId ?? sessionId;
    const prior=docs.find(doc=>doc.kind==="data" && doc.objectId===item.id && doc.opened.table.connectionId===source);
    if(prior){movement.deactivate();setReveal(null);setOverlay(false);select(prior.id);return;}
    pending.current=true;setOpening(true);setIssue("");
    try{
      if(saved && !workspace) throw "The SQL Server workspace is unavailable.";
      const opened=await sqlServerGrid.open(source,item.id,saved ? workspace! : undefined),id=opened.table.tabId;
      if(!live.current || stillCurrent?.() === false){await sqlServerGrid.close(id);return;}
      if(!id || opened.table.connectionId!==source || opened.table.schema!==item.schema || opened.table.name!==item.name ||
        opened.table.columns.length!==opened.valueTypes.length){if(id)await sqlServerGrid.close(id);throw Error("Invalid Table Data receipt.");}
      const name=catalogText(item.schema).text+"."+catalogText(item.name).text;
      setDocs(previous=>[...previous,{kind:"data",id,name,opened,objectId:item.id}]);movement.deactivate();setReveal(null);setOverlay(false);select(id);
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
  const localNav = useLocalNavigation(!saved, side, setSide, {
    label: "SQL Server", newSql: opening ? undefined : () => void open(), palette: () => setPalette(true),
    transfer: mode => move(mode, owner), rootNotice: setIssue,
  });
  const tabs=<>{saved && <button className="editor-tab" role="tab" id="tab-connection" aria-selected={!active} onClick={()=>{movement.deactivate();select("");}}><Icon name="database"/>Connection</button>}{docs.map(doc=>{
      const {kind,id,name}=doc;
      const object=doc.kind==="data" ? sqlServerObject(doc.opened.table.connectionId,doc.opened.identity.database,doc.opened.table) : null;
      const anchor=<button className="editor-tab" role="tab" id={"tds-tab-"+id} data-sql-editor={kind === "query" ? name : undefined} aria-selected={!movement.active && active===id} tabIndex={!movement.active && active===id?0:-1}
        title={object ? [object.database,object.schema,object.name].map(part=>catalogText(part).text).join(".") : undefined}
        onClick={()=>{movement.deactivate();setReveal(null);select(id);}} onKeyDown={event => { if (event.key === "Delete" && kind === "diagram") { event.preventDefault(); void closeDiagram(id); } }}><Icon name={kind==="data"?"table":kind==="diagram"?"schema":"code"}/>{name}</button>;
      return <div className="sql-doc-tab" key={id}>
      {!saved && object ? <ExplorerActionMenu anchor={anchor} label={"Actions for " + name} trigger={false}
        items={[{label:"Reveal in Explorer",icon:"side",run:()=>revealObject(object)}]}/> : anchor}
      <button className="sql-close-tab" aria-label={"Close "+name} onClick={()=>{if (kind === "diagram") void closeDiagram(id); else { movement.deactivate();select(id);setClosing(id); }}}><Icon name="close"/></button></div>;})}
      {movement.isOpen && <div className="sql-doc-tab"><button className="editor-tab" role="tab" aria-selected={movement.active}
        tabIndex={movement.active ? 0 : -1} aria-controls="tds-movement" id="tds-movement-tab" onClick={movement.activate}
        onKeyDown={event=>{if(event.key==="Delete"){event.preventDefault();movement.close();}}}>
        <Icon name="activity"/>{movement.label}</button>
        <button className="sql-close-tab" aria-label="Close data movement" onClick={movement.close}><Icon name="close"/></button></div>}
    </>;
  const explorerObjects=new Map(docs.flatMap(doc=>doc.kind==="data" ? [["tds-tab-"+doc.id,sqlServerObject(doc.opened.table.connectionId,doc.opened.identity.database,doc.opened.table)] as const] : []));
  return <WorkspaceKey.Provider value={workspace}><div ref={localNav.root} data-guide={movement.active ? "transfer" : selected?.kind === "diagram" ? "diagram" : selected?.kind === "query" ? "tsql" : selected?.kind === "data" ? "tdsTable" : "sqlserver"}
    className={`workbench tds-shell${saved ? " tds-saved" : ""}`} data-side={!saved && side} style={{"--side-width":side?"238px":"0px"} as CSSProperties}>
    {localNav.rail}
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/><span className="workspace-name">{saved ? catalogText(saved.target.connectionName).text : "SQL Server"}</span>
      <div className="header-actions"><CommandButton shortcut={keys.palette} expanded={palette} open={() => setPalette(true)}/>
      {!saved && <button className="sql-button tds-diagram-command" aria-label="Database diagram" title="Database diagram"
        disabled={opening} onClick={()=>void open("diagram")}><Icon name="schema"/><span>Diagram</span></button>}
      <button className="icon-button" aria-label="Toggle side panel" aria-pressed={saved ? presentation?.explorerOpen : side} aria-keyshortcuts={shortcutAria(keys.side)} onClick={toggleSide}><Icon name="side"/></button></div></header>
    {saved ? <DocumentTabs label="SQL Server editors" explorerObjects={explorerObjects}>{tabs}</DocumentTabs> :
      <DocumentStrip className="tds-tabs" label="SQL Server editors">{tabs}
        <button className="icon-button" aria-label="New SQL editor" disabled={opening} onClick={()=>void open()}><Icon name="plus"/></button></DocumentStrip>}
    <div className="tds-explorer-host" ref={setExplorerHost}/>
    {!saved && localNav.panel && <aside className="side-panel" hidden={!side} aria-label="Workspace navigation">{localNav.panel}</aside>}
    {saved && !active && !movement.active && <><main className="tds-pane workspace-main"><ConnectedHome connection={{
      name: saved.target.connectionName, database: saved.target.database, engine: "SQL Server", environment: saved.target.environment,
      browse: presentation?.browse ? () => presentation.browse?.(saved.target.sessionId) : undefined,
      newSql: opening ? undefined : () => void open(),
      transfer: () => move("copy", saved.target.sessionId),
    }}/></main>
      <footer className="status-bar">{catalogText(saved.target.connectionName).text}</footer></>}
    {!saved && !docs.length && !movement.active && <>{!localNav.panel && <aside className="side-panel" hidden={!side} aria-label="Workspace navigation"><div className="side-heading"><h1>Explorer</h1></div>
      <p className="side-note">Open an editor session to browse the database.</p></aside>}
      <main className="tds-pane empty-workspace"><Icon name="database"/><h2>SQL Server workbench</h2><p>Each query tab opens a verified connection to the configured server.</p>
      <button className="sql-button sql-primary" disabled={opening} onClick={()=>void open()}>{opening?"Opening session…":"Open SQL Server session"}</button></main>
      <footer className="status-bar">SQL Server · No open session</footer></>}
    {docs.map(doc=>{
      const {id}=doc,controls={visible:!movement.active && active===id,side:!saved && side && !localNav.panel,closeRequested:closing===id,keep:()=>setClosing(""),remove:()=>remove(id),newQuery:()=>void open()};
      if (doc.kind === "diagram") return <div className="tds-document" key={id}>
        {doc.owned && <Suspense><ServerDocument {...controls} visible={false} opened={doc.opened} name={doc.name} transport={transport} connection={saved?.target}
          openGrid={item=>void openGrid(doc.opened.sessionId,item)} openingGrid={opening}
          explorerHost={explorerHost} explorerVisible={!localNav.panel && !movement.active && explorerOwner===doc.opened.sessionId}
          currentObject={currentObject?.sessionId===doc.opened.sessionId ? currentObject : null}
          reveal={reveal} showInDiagram={object=>{setDiagramFocus({object,request:++request.current,sessionId:doc.opened.sessionId});setReveal(null);select(id);}}
          transfer={item=>move("copy",doc.opened.sessionId,item)} migrate={()=>move("migrate",doc.opened.sessionId)} notice={setIssue}/></Suspense>}
        <div className="tds-pane live-diagram-panel" role="tabpanel" aria-labelledby={documentTabId("tds-tab-"+id)} hidden={movement.active || active!==id}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={!movement.active && active===id}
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
        {doc.kind==="query"?<ServerDocument {...controls} opened={doc.opened} name={doc.name} initialSql={doc.initialSql} transport={transport} connection={saved?.target} openGrid={item=>void openGrid(id,item)} openingGrid={opening}
          explorerHost={explorerHost} explorerVisible={!localNav.panel && !movement.active && explorerOwner===id}
          currentObject={currentObject?.sessionId===id ? currentObject : null} reveal={reveal} showInDiagram={item=>showInDiagram(doc.opened,item)}
          transfer={item=>move("copy",id,item)} migrate={()=>move("migrate",id)} notice={setIssue}/>
          :<ServerGrid {...controls} connection={saved?.target} side={false} opened={doc.opened} transport={transport} standalone={!saved} environment={saved?.target.environment} revealInExplorer={()=>revealObject(sqlServerObject(doc.opened.table.connectionId,doc.opened.identity.database,doc.opened.table))}/>}
      </Suspense>;
    })}
    {movement.isOpen && <div className="tds-pane" id="tds-movement" role="tabpanel" aria-labelledby="tds-movement-tab" hidden={!movement.active} inert={!movement.active}>
      {movement.content({ sessions: JSON.stringify(docs.map(doc => doc.id)), active: movement.active, disconnecting: !!closing })}
    </div>}
    {movement.review}
    {issue && <div className="tds-open-issue" role="status">{issue}<button className="text-action" onClick={()=>setIssue("")}>Dismiss</button></div>}
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={mergeCommands([{label:"New SQL editor",run:()=>void open()},{label:"Database diagram",run:()=>void open("diagram")},{label:"Toggle side panel",run:toggleSide,shortcut:shortcutText(keys.side)},
      {label:"Transfer data…",run:()=>move("copy",saved?.target.sessionId)},...((saved || owner) ? [{label:"Migrate schema and data…",run:()=>move("migrate",saved?.target.sessionId ?? owner)}] : []),
      ...(currentObject ? [{label:"Reveal in Explorer",run:()=>revealObject(currentObject)}] : [])], presentation?.windowCommands)}/>}
  </div></WorkspaceKey.Provider>;
}

function sqlServerObject(sessionId:string,database:string,object:DiagramObjectRef): ExplorerObject {
  return {engine:"sqlserver",sessionId,database,schema:object.schema,name:object.name,kind:"relation"};
}
