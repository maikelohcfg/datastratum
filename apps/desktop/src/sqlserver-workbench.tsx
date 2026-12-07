import {lazy,Suspense,useEffect,useRef,useState} from "react";
import type {CSSProperties} from "react";
import type {SqlServerCatalogObject,SqlServerGridOpened,SqlServerOpened,WorkspaceList} from "../../../packages/contracts/src/index";
import {CommandPalette,navigateTabs} from "./layout";
import {Icon} from "./icons";
import {server,problem} from "./sqlserver-native";
import {sqlServerGrid,gridProblem} from "./sqlserver-grid-native";
import {catalogText} from "./catalog-identifier";
import {liveDiagram} from "./live-diagram-native";
import {invoke,signalReady,WorkspaceKey} from "./native";
import {ShortcutPreferences,useWorkbenchShortcuts,shortcutAria,shortcutText} from "./workbench-shortcuts";
const ServerDocument=lazy(()=>import("./sqlserver-document").then(m=>({default:m.ServerDocument})));
const ServerGrid=lazy(()=>import("./sqlserver-grid-workspace"));
const LiveDiagramWorkspace=lazy(()=>import("./live-diagram-workspace"));
import "./sql-workspace.css";
import "./table-workspace.css";
import "./sqlserver-workbench.css";

type Doc={kind:"query";id:string;opened:SqlServerOpened;name:string}
  |{kind:"diagram";id:string;opened:SqlServerOpened;name:string}
  |{kind:"data";id:string;opened:SqlServerGridOpened;name:string;objectId:number};
export default function SqlServerWorkbench(){
  const [docs,setDocs]=useState<Doc[]>([]),[active,select]=useState(""),[closing,setClosing]=useState("");
  const [opening,setOpening]=useState(false),[issue,setIssue]=useState(""),[palette,setPalette]=useState(false);
  const [side,setSide]=useState(()=>!matchMedia("(max-width:760px)").matches);
  const [workspace,setWorkspace]=useState<string|null>(null);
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
    const diagram = kind === "diagram" && docs.find(doc => doc.kind === "diagram");
    if (diagram) { select(diagram.id); return; }
    pending.current=true;setOpening(true);setIssue("");
    try{const opened=await server.open();
      if(!live.current){await server.close(opened.sessionId,false);return;}
      if(!opened.sessionId || !opened.identity || !Number.isInteger(opened.identity.spid))throw Error("Invalid session receipt.");
      const name=kind === "diagram" ? "Database diagram" : "Query "+(++count.current);setDocs(previous=>[...previous,{kind,id:opened.sessionId,name,opened}]);select(opened.sessionId);
    }catch(e){if(live.current)setIssue(problem(e,"Could not confirm a new SQL Server session."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  async function openGrid(sessionId:string,item:SqlServerCatalogObject){
    if(pending.current)return;
    const prior=docs.find(doc=>doc.kind==="data" && doc.objectId===item.id && doc.opened.table.connectionId===sessionId);
    if(prior){select(prior.id);return;}
    pending.current=true;setOpening(true);setIssue("");
    try{
      const opened=await sqlServerGrid.open(sessionId,item.id),id=opened.table.tabId;
      if(!live.current){await sqlServerGrid.close(id);return;}
      if(!id || opened.table.connectionId!==sessionId || opened.table.schema!==item.schema || opened.table.name!==item.name ||
        opened.table.columns.length!==opened.valueTypes.length){if(id)await sqlServerGrid.close(id);throw Error("Invalid Table Data receipt.");}
      const name=catalogText(item.schema).text+"."+catalogText(item.name).text;
      setDocs(previous=>[...previous,{kind:"data",id,name,opened,objectId:item.id}]);select(id);
    }catch(e){if(live.current)setIssue(gridProblem(e,"Could not open SQL Server Table Data."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  function remove(id:string){
    setDocs(current=>current.filter(doc=>doc.id!==id));setClosing(current=>current===id?"":current);
    select(current=>current===id?(docs.filter(doc=>doc.id!==id).at(-1)?.id ?? ""):current);
  }
  async function closeDiagram(id: string) {
    if (pending.current) return;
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
    <div className="editor-tabs tds-tabs" role="tablist" aria-label="SQL Server editors" onKeyDown={navigateTabs}>{docs.map(({kind,id,name})=><div className="sql-doc-tab" key={id}>
      <button className="editor-tab" role="tab" id={"tds-tab-"+id} aria-selected={active===id} tabIndex={active===id?0:-1}
        onClick={()=>select(id)} onKeyDown={event => { if (event.key === "Delete" && kind === "diagram") { event.preventDefault(); void closeDiagram(id); } }}><Icon name={kind==="data"?"table":kind==="diagram"?"schema":"code"}/>{name}</button>
      <button className="sql-close-tab" aria-label={"Close "+name} onClick={()=>{if (kind === "diagram") void closeDiagram(id); else { select(id);setClosing(id); }}}><Icon name="close"/></button></div>)}
      <button className="icon-button" aria-label="New SQL editor" disabled={opening} onClick={()=>void open()}><Icon name="plus"/></button></div>
    {!docs.length && <><aside className="side-panel" hidden={!side} aria-label="Workspace navigation"><div className="side-heading"><h1>Explorer</h1></div>
      <p className="side-note">Open an editor session to browse the database.</p></aside>
      <main className="tds-pane empty-workspace"><Icon name="database"/><h2>SQL Server workbench</h2><p>Each query tab opens a verified connection to the configured server.</p>
      <button className="sql-button sql-primary" disabled={opening} onClick={()=>void open()}>{opening?"Opening session…":"Open SQL Server session"}</button></main>
      <footer className="status-bar">SQL Server · No open session</footer></>}
    {docs.map(doc=>{
      const {id}=doc,controls={visible:active===id,side,closeRequested:closing===id,keep:()=>setClosing(""),remove:()=>remove(id),newQuery:()=>void open()};
      if (doc.kind === "diagram") return <div key={id} className="tds-pane live-diagram-panel" role="tabpanel" aria-labelledby={"tds-tab-"+id} hidden={active!==id}>
        <Suspense fallback={<p role="status">Opening database diagram…</p>}><LiveDiagramWorkspace serverSearch visible={active===id}
          schemaSource={{ engine: "sqlserver", sessionId: id }}
          load={page => liveDiagram({ engine: "sqlserver", sessionId: id }, page)}/></Suspense>
      </div>;
      return <Suspense key={id} fallback={active===id?<div className="tds-pane empty-workspace" role="status">Opening {doc.kind==="data"?"Table Data":"editor"}…</div>:null}>
        {doc.kind==="query"?<ServerDocument {...controls} opened={doc.opened} name={doc.name} openGrid={item=>void openGrid(id,item)} openingGrid={opening}/>
          :<ServerGrid {...controls} opened={doc.opened}/>}
      </Suspense>;
    })}
    {issue && <div className="tds-open-issue" role="status">{issue}<button className="text-action" onClick={()=>setIssue("")}>Dismiss</button></div>}
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={[{label:"New SQL editor",run:()=>void open()},{label:"Database diagram",run:()=>void open("diagram")},{label:"Toggle side panel",run:()=>setSide(v=>!v),shortcut:shortcutText(keys.side)}]}/>}
  </div></WorkspaceKey.Provider>;
}
