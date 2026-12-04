import {lazy,Suspense,useEffect,useRef,useState} from "react";
import type {CSSProperties} from "react";
import type {SqlServerOpened,WorkspaceList} from "../../../packages/contracts/src/index";
import {CommandPalette,navigateTabs} from "./layout";
import {Icon} from "./icons";
import {server,problem} from "./sqlserver-native";
import {invoke,signalReady,WorkspaceKey} from "./native";
import {ShortcutPreferences,useWorkbenchShortcuts,shortcutAria,shortcutText} from "./workbench-shortcuts";
const ServerDocument=lazy(()=>import("./sqlserver-document").then(m=>({default:m.ServerDocument})));
import "./sql-workspace.css";
import "./table-workspace.css";
import "./sqlserver-workbench.css";

type Doc={opened:SqlServerOpened;name:string};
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
  async function open(){
    if(pending.current)return;
    pending.current=true;setOpening(true);setIssue("");
    try{const opened=await server.open();
      if(!live.current){await server.close(opened.sessionId,false);return;}
      if(!opened.sessionId || !opened.identity || !Number.isInteger(opened.identity.spid))throw Error("Invalid session receipt.");
      const name="Query "+(++count.current);setDocs(previous=>[...previous,{name,opened}]);select(opened.sessionId);
    }catch(e){if(live.current)setIssue(problem(e,"Could not confirm a new SQL Server session."));}
    finally{pending.current=false;if(live.current)setOpening(false);}
  }
  function remove(id:string){
    const next=docs.filter(doc=>doc.opened.sessionId!==id);setDocs(next);setClosing("");
    if(active===id)select(next.at(-1)?.opened.sessionId ?? "");
  }
  return <WorkspaceKey.Provider value={workspace}><div className="workbench tds-shell" data-side={side} style={{"--side-width":side?"238px":"0px"} as CSSProperties}>
    <nav className="rail" aria-label="Workbench areas"><div className="brand" title="DataStratum"><span className="brand-mark"><b/><b/><b/></span></div>
      <button className="rail-button" aria-pressed={side} onClick={()=>setSide(v=>!v)}><Icon name="database"/>Explorer</button>
      <button className="rail-button" disabled={opening} onClick={()=>void open()}><Icon name="plus"/>New query</button><ShortcutPreferences/></nav>
    <header className="top-bar"><strong className="wordmark">DataStratum</strong><span className="divider"/><span className="workspace-name">SQL Server</span>
      <div className="header-actions"><button id="open-commands" className="command-button" aria-label="Find a command" aria-keyshortcuts={shortcutAria(keys.palette)} onClick={()=>setPalette(true)}>
        <Icon name="search"/><span>Find a command</span>{keys.palette && <kbd>{shortcutText(keys.palette)}</kbd>}</button>
      <button className="icon-button" aria-label="Toggle side panel" aria-pressed={side} aria-keyshortcuts={shortcutAria(keys.side)} onClick={()=>setSide(v=>!v)}><Icon name="side"/></button></div></header>
    <div className="editor-tabs tds-tabs" role="tablist" aria-label="SQL Server editors" onKeyDown={navigateTabs}>{docs.map(({opened,name})=><div className="sql-doc-tab" key={opened.sessionId}>
      <button className="editor-tab" role="tab" id={"tds-tab-"+opened.sessionId} aria-selected={active===opened.sessionId} tabIndex={active===opened.sessionId?0:-1}
        onClick={()=>select(opened.sessionId)}><Icon name="code"/>{name}</button>
      <button className="sql-close-tab" aria-label={"Close "+name} onClick={()=>{select(opened.sessionId);setClosing(opened.sessionId);}}><Icon name="close"/></button></div>)}
      <button className="icon-button" aria-label="New SQL editor" disabled={opening} onClick={()=>void open()}><Icon name="plus"/></button></div>
    {!docs.length && <><aside className="side-panel" hidden={!side} aria-label="Workspace navigation"><div className="side-heading"><h1>Explorer</h1></div>
      <p className="side-note">Open an editor session to browse the database.</p></aside>
      <main className="tds-pane empty-workspace"><Icon name="database"/><h2>SQL Server workbench</h2><p>Each query tab opens a verified connection to the configured server.</p>
      <button className="sql-button sql-primary" disabled={opening} onClick={()=>void open()}>{opening?"Opening session…":"Open SQL Server session"}</button></main>
      <footer className="status-bar">SQL Server · No open session</footer></>}
    {docs.map(({opened,name})=><Suspense key={opened.sessionId} fallback={active===opened.sessionId?<div className="tds-pane empty-workspace" role="status">Opening editor…</div>:null}><ServerDocument opened={opened} name={name} visible={active===opened.sessionId} side={side}
      closeRequested={closing===opened.sessionId} keep={()=>setClosing("")} remove={()=>remove(opened.sessionId)} newQuery={()=>void open()}/></Suspense>)}
    {issue && <div className="tds-open-issue" role="status">{issue}<button className="text-action" onClick={()=>setIssue("")}>Dismiss</button></div>}
    {palette && <CommandPalette dismiss={()=>setPalette(false)} commands={[{label:"New SQL editor",run:()=>void open()},{label:"Toggle side panel",run:()=>setSide(v=>!v),shortcut:shortcutText(keys.side)}]}/>}
  </div></WorkspaceKey.Provider>;
}
