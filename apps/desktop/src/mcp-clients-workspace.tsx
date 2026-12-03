import { useCallback, useEffect, useRef, useState } from "react";
import { useOnScreen } from "./native";
import type { McpClientsState } from "../../../packages/contracts/src/index";
import { Configuration, Identity, Pair, RevokeDialog, Session, statusName } from "./mcp-client-panels";
import { McpChangeWorkspace, ChangeHistory } from "./mcp-change-workspace";
import type { ProposalCell } from "./mcp-change-native";
import { McpCatalogWorkspace } from "./mcp-catalog-workspace";
import { McpQueryWorkspace } from "./mcp-query-workspace";
import { McpRowWorkspace } from "./mcp-row-workspace";
import { McpComparisonWorkspace } from "./mcp-comparison-workspace";
import { McpSqlWorkspace } from "./mcp-sql-workspace";
import { mcpNative } from "./mcp-clients-native";
import { GrantReview, text, type CatalogProps, type Run } from "./mcp-grant-review";
import "./schema-snapshot.css";
import "./mcp-clients.css";

type Selection = { type: "configure" } | { type: "pending" | "client"; id: string };
export default function ExternalClientsWorkspace(props: CatalogProps & {active:boolean;proposalCell:ProposalCell|null;reviewClient:{clientId:string}|null}) {
  const [view, setView] = useState<McpClientsState | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [selection, select] = useState<Selection>({type:"configure"});
  const usedCells=useRef(new WeakSet<ProposalCell>());
  const [changeRoute,setChangeRoute]=useState<{clientId:string|null}|null>(null);
  useEffect(()=>{
    if(props.reviewClient)setChangeRoute(props.reviewClient);
    else if(props.proposalCell)setChangeRoute({clientId:null});
  },[props.proposalCell,props.reviewClient]);
  const [catalogClient,setCatalogClient]=useState<string|null>(null);
  const [queryClient,setQueryClient]=useState<string|null>(null);
  const [rowClient,setRowClient]=useState<string|null>(null);
  const [comparisonClient,setComparisonClient] = useState<string|null>(null);
  const [sqlClient,setSqlClient] = useState<string|null>(null);
  const [review, setReview] = useState(false);
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const [reconnect, setReconnect] = useState(false);
  const sequence = useRef(0), mutating = useRef(false), mounted = useRef(true), reading = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const refresh = useCallback(async () => {
    if (mutating.current || reading.current) return;
    const id = ++sequence.current; reading.current = true;
    try {
      const next = await mcpNative.state();
      if (mounted.current && id === sequence.current) {setView(next); setUnavailable(false);}
    } catch {
      if (mounted.current && id === sequence.current) {setUnavailable(true); setConfirmRevoke(false); setReview(false);}
    } finally {reading.current = false;}
  }, []);
  const onScreen = useOnScreen();
  useEffect(() => {
    mounted.current = true;
    if (!props.active || !onScreen) return;
    void refresh();
    const timer = window.setInterval(() => {if (document.visibilityState === "visible") void refresh();}, 1000);
    window.addEventListener("focus",refresh);
    return () => {mounted.current = false; ++sequence.current; clearInterval(timer); window.removeEventListener("focus",refresh);};
  }, [refresh,props.active,onScreen]);

  const run: Run = async (action, success) => {
    if (mutating.current || unavailable) return;
    ++sequence.current;
    mutating.current = true; setBusy(true); setNotice("");
    try {
      const next = await action();
      if (mounted.current) {setView(next); setUnavailable(false); success?.(next);}
    } catch (error) {
      if (mounted.current) {
        // The native mutation may have completed before its receipt was lost.
        // Read back the authority before exposing another action.
        try {
          const current = await mcpNative.state();
          if (mounted.current) {
            setView(current); setReview(false);
            const known = typeof error === "string" && (/^The code did not match\. [12] attempts remain\.$/.test(error)
              || error === "The reviewed PostgreSQL source changed. Open a fresh grant review." || error === "Revoke the existing grant for this registered key first."
              || error === "The reviewed page, source or access changed. Review a fresh page.");
            setNotice(known ? error : "The action was not confirmed. Check the current request or registration below.");
          }
        } catch {if (mounted.current) {setUnavailable(true); setReview(false); setConfirmRevoke(false);}}
      }
    } finally {mutating.current = false; if (mounted.current) setBusy(false);}
  };
  function choose(next: Selection) {
    if (mutating.current) return;
    select(next); setCatalogClient(null); setChangeRoute(null); setQueryClient(null); setRowClient(null); setComparisonClient(null); setSqlClient(null); setConfirmRevoke(false); setReview(false); setReconnect(false); setNotice("");
    requestAnimationFrame(() => heading.current?.focus());
  }
  const request = selection.type === "pending" ? view?.pending.find(p => p.id === selection.id) : undefined;
  const client = selection.type === "client" || (selection.type === "pending" && !request) ? view?.clients.find(c => c.id === selection.id) : undefined;
  const activeReview = review && client?.status === "paired" && client.connected && !unavailable;
  const step = selection.type === "configure" ? 0 : request ? 1 : activeReview ? 2 : 3;
  const canRevoke = client && ["active","paired"].includes(client.status) && !unavailable;
  if(changeRoute && view && !unavailable) return <McpChangeWorkspace key={JSON.stringify([changeRoute.clientId,props.proposalCell?.rowId,props.proposalCell?.column,props.proposalCell?.tabId])}
    cell={props.proposalCell} usedCells={usedCells.current} clients={view.clients} receipts={view.changeReceipts ?? []} initialClient={changeRoute.clientId} busy={busy} run={run} notice={notice}
    back={()=>choose(changeRoute.clientId ? {type:"client",id:changeRoute.clientId} : {type:"configure"})}/>;
  if(props.active && client && catalogClient===client.id && client.connected && ["paired","active"].includes(client.status) && !unavailable)
    return <McpCatalogWorkspace key={JSON.stringify([client.id,props.target?.sessionId,props.target?.connectionRevision])}
      client={client} target={props.target} preferred={props.preferred} back={()=>choose({type:"client",id:client.id})}/>;
  if(client && queryClient===client.id && (client.connected || client.query) && !unavailable) return <McpQueryWorkspace {...props} key={client.id}
    client={client} busy={busy} run={run} notice={notice} back={()=>choose({type:"client",id:client.id})}/>;
  if(client && rowClient===client.id && (client.connected || client.rowRead) && !unavailable) return <McpRowWorkspace {...props} key={client.id}
    client={client} busy={busy} run={run} notice={notice} back={()=>choose({type:"client",id:client.id})}/>;
  if(client && comparisonClient===client.id && client.connected && !unavailable) return <McpComparisonWorkspace key={client.id}
    client={client} busy={busy} run={run} notice={notice} back={()=>choose({type:"client",id:client.id})}/>;
  if(client && sqlClient===client.id && !unavailable) return <McpSqlWorkspace key={client.id}
    client={client} back={()=>choose({type:"client",id:client.id})}/>;
  return <div className="mcp-scroll"><div className="mcp-layout">
    <div className="mcp-crumb">Workspace / External clients</div><h1 ref={heading} tabIndex={-1}>External MCP clients</h1>
    <ol className="mcp-steps" aria-label="Pairing progress">{["Configure","Pair","Grant","Session"].map((name,i) => <li key={name} aria-current={i === step ? "step" : undefined}>{name}</li>)}</ol>
    <div className="mcp-grid"><aside className="mcp-card" aria-label="Client identity and transport">
      <Identity client={unavailable ? undefined : request ?? client}/>
      <nav className="mcp-section mcp-clients" aria-label="Client registrations">
        <button disabled={busy} aria-current={selection.type === "configure" ? "page" : undefined} onClick={() => choose({type:"configure"})}>Configure client</button>
        {!!view?.pending.length && <h3>Pending requests</h3>}
        {view?.pending.map(p => <button key={p.id} disabled={busy || unavailable} aria-current={request?.id === p.id ? "page" : undefined}
          onClick={() => choose({type:"pending",id:p.id})}><bdi>{text(p.label)}</bdi> · {p.keyFingerprint.slice(-6)}<small>Confirm pairing code</small></button>)}
        {!!view?.clients.length && <h3>Registrations</h3>}{view?.clients.map(c => <button key={c.id} disabled={busy || unavailable}
          aria-current={client?.id === c.id ? "page" : undefined} onClick={() => choose({type:"client",id:c.id})}>
          <bdi>{text(c.label)}</bdi> · {c.id.slice(0,8)}<small>{statusName[c.status] ?? "Status unavailable"}</small></button>)}
      </nav></aside>
      <section className="mcp-card" aria-label="Pairing and grant">
        {notice && <p className="mcp-notice" role="status">{notice}</p>}
        {unavailable ? <><header><h2>Client status unavailable</h2></header><div className="mcp-section"><p>DataStratum could not confirm the current local bridge state.</p><button onClick={() => void refresh()}>Refresh clients</button></div></> :
          !view ? <p className="mcp-section" role="status">Checking local bridge…</p> :
          selection.type === "configure" ? <Configuration configuration={view.configuration} message={view.message}/> :
          request ? <Pair key={request.id} request={request} busy={busy} reconnect={reconnect && !!request.clientKeyFingerprint} setReconnect={setReconnect}
            confirm={code => void run(() => mcpNative.confirm(request.id,code), next => {
              if (next.clients.some(c => c.id === request.id)) {select({type:"client",id:request.id}); setNotice("Pairing confirmed."); heading.current?.focus();}
              else if (next.pending.some(p => p.id === request.id)) setNotice("The code did not match. Check the local pairing window.");
            })}
            decline={() => void run(() => mcpNative.decline(request.id), () => {setNotice("Pairing request declined."); heading.current?.focus();})}/> :
          client ? <>{activeReview ? <GrantReview {...props} key={JSON.stringify([client.id,props.target?.sessionId,props.target?.connectionRevision])}
            client={client} reconnect={reconnect} busy={busy} run={run}/> : <Session client={client}/>}
            {canRevoke && client.connected && !activeReview && <div className="mcp-actions"><button disabled={busy}
              onClick={()=>{setNotice("");setCatalogClient(client.id);}}>Review catalog access</button></div>}
            {client.connected && !activeReview && <div className="mcp-actions"><button disabled={busy || unavailable} onClick={()=>{
              setNotice("");setComparisonClient(client.id);
            }}>{client.comparison ? "View comparison grant" : "Review comparison grant"}</button></div>}
            {!activeReview && (client.connected || client.rowRead) && <div className="mcp-actions">
              <button disabled={busy || unavailable} onClick={()=>{setRowClient(client.id);setNotice("");}}>
                {client.rowRead ? "View row grant" : "Review row-read grant"}</button></div>}
            {!activeReview && client.connected && <div className="mcp-actions">
              <button disabled={busy || unavailable} onClick={()=>{setSqlClient(client.id);setNotice("");}}>Review SQL query grants</button></div>}
            {!activeReview && (client.connected || client.query) && <div className="mcp-actions">
              <button disabled={busy || unavailable} onClick={()=>{setQueryClient(client.id);setNotice("");}}>
                {client.query ? "View query grant" : "Review query plan"}</button></div>}
            {!activeReview && (client.change || props.proposalCell && client.connected) && <div className="mcp-actions">
              <button disabled={busy || unavailable} onClick={()=>{setChangeRoute({clientId:client.id});setNotice("");}}>{client.change ? "View staging row proposal" : "Review selected staging cell"}</button></div>}
            {canRevoke && <div className="mcp-actions">{client.status === "paired" && !activeReview &&
              <button className="mcp-primary" disabled={busy || !client.connected} onClick={() => {setReview(true); setNotice(""); heading.current?.focus();}}>Review metadata grant</button>}
              {activeReview ? <button disabled={busy} onClick={() => void run(() => mcpNative.decline(client.id), () => {
                setReview(false); setNotice("Metadata grant declined."); heading.current?.focus();
              })}>Decline</button> : <button disabled={busy} onClick={() => setConfirmRevoke(true)}>Revoke client access…</button>}</div>}</> :
          <><header><h2>{selection.type === "pending" ? "Pairing request ended" : "Registration ended"}</h2></header><div className="mcp-section">
            <p>{selection.type === "pending" ? "The code expired, the request was declined, or the bridge disconnected. Start a new connection from the external client to pair." : "Choose an available registration to review its current state."}</p>
            <button onClick={() => choose({type:"configure"})}>Configure a client</button></div></>}
      </section></div>
    {view && !unavailable && <ChangeHistory items={view.changeReceipts ?? []} busy={busy} run={run}/>}
    {view && <details className="mcp-audit"><summary>Local activity · {view.activity.length} {view.activity.length === 1 ? "event" : "events"}</summary>
      <ol>{view.activity.map((entry,i) => <li key={i}>{text(entry)}</li>)}</ol>
      <p>Recorded locally. Activity contains administrative outcomes and counts.</p></details>}
    {confirmRevoke && canRevoke && <RevokeDialog label={client.label} close={yes => {
      setConfirmRevoke(false);
      if (yes) void run(() => mcpNative.revoke(client.id), () => {setReview(false); setNotice("Revocation recorded."); heading.current?.focus();});
    }}/>}
  </div></div>;
}
