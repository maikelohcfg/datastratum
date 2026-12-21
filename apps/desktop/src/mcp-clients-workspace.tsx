import {expiryLabel,DurationEdit} from "./ai-access-duration";
import type {Replacement} from "./ai-access-replacement";
import {AccessPreferences} from "./ai-preferences";
import {SavedAccessReview} from "./ai-saved-review";
import {PolicySummary} from "./ai-permissions-editor";
import { useCallback, useEffect, useRef, useState } from "react";
import { invoke,useOnScreen } from "./native";
import { catalogText } from "./catalog-identifier";
import type { McpAccessProfile, McpAccessGrant, McpAssistantRequest, McpAssistantSummary, McpClientsState, McpInbox } from "../../../packages/contracts/src/index";
import { AiDatabaseAccess } from "./ai-access-workspace";
import { accessSetNative, aiAccessNative } from "./ai-access-native";
import { SqlDatabaseBoundary, SqlReleasePolicy } from "./ai-access-review";
import { AssistantSetup, Progress } from "./ai-integration-setup";
import { assistantsFrom, type Assistant } from "./ai-assistants";
import { openPairingReview } from "./ai-pairing-requests";
import { trustNative, useAssistantTrust } from "./ai-trust";
import { RevokeTrustDialog, SignInSetup } from "./ai-trusted-assistants";
import { Dashboard, accessStatus, interactionName } from "./ai-integration-dashboard";
import { DatabaseSet, DatabaseSetConfirmation, setSqlReachWarning, type DatabaseSetAction } from "./ai-integration-sets";
import { PromptLibrary, Verification, live, paired } from "./ai-integration-prompts";
import { Icon } from "./icons";
import { Identity, RevokeDialog, Session } from "./mcp-client-panels";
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
import { REVOKED, RevokedUnread, RevokesFailed, revokeAllThenRead, revokeThenRead } from "./revoke-native";

const restoreFailure = "Restore was not confirmed. Verify the assistant is connected and open the original saved database before retrying.";

// Match entire native messages. Unknown driver errors can contain private connection details.
const restoreHints = new Map<string,string>([
  ["This approval no longer matches the connection, account or assistant. Review access again.", "The connection, account or assistant no longer matches. Review access again."],
  ["This assistant has no security key of its own, so access cannot be remembered for it. Choose No time limit for this session.", "Reconnect the original assistant with its saved key, or review new session access."],
  ["Restore this approval in the original workbench window.", "Choose Restore access in the original workbench window."],
  ["More than one database session matches this approval. Keep one open and try again.", "More than one database session matches. Keep the intended session open, then restore access again."],
  ["Open the original saved connection in its workbench window, then try restoring access again.", "Open the original saved connection and sign in before restoring access."],
  ["Open the original workspace connection before restoring assistant access.", "Open the original saved connection and sign in before restoring access."],
  ["The saved settings no longer match the established server login.", "The saved settings no longer match the open server login. Check the connection and review access again."],
  ["Enable SQL access for this production connection before restoring the approval.", "Enable SQL grants on the original production connection, then restore access again."],
  ["This assistant is paused in DataStratum.", "Resume assistant access in Manage before restoring this approval."],
]);
// The assistant changed between drawing a button and its click.
class StaleChoice extends Error {}
class RestoreFailure extends Error {
  constructor(reason:unknown) {
    const message = typeof reason==="string" ? reason : reason instanceof Error ? reason.message : "";
    super(restoreHints.get(message) ?? restoreFailure);
  }
}

const capabilities:Record<string,string> = {
  schema:"Schema", monitoring:"Monitoring", navigate:"Navigation", propose:"Proposals",
};
const sqlOperations = new Set(["execute_read_query","explain_query","get_query_result"]);

function ObjectField({value}:{value:string}) {
  const display = catalogText(value);
  return <td><bdi aria-label={display.label} style={{whiteSpace:"pre-wrap"}}>{display.text}</bdi></td>;
}

function GrantDetails({grant:g,summary,reviewSql,busy,inSet=false}:{
  grant:McpAccessGrant; summary:McpAssistantSummary; reviewSql:()=>void; busy:boolean; inSet?:boolean;
}) {
  const sql = summary.sql.find(item=>item.id===g.sqlGrantId && item.clientId===g.clientId);
  const sqlStatus = !sql ? "unavailable" : !live(sql.expiresAt) ? "expired" : sql.status;
  const operations = g.operations.filter(op=>!sqlOperations.has(op) || sqlStatus==="active");
  const active = g.options.capabilities.filter(cap=>cap!=="sql").map(cap=>capabilities[cap] ?? text(cap));
  if (sqlStatus==="active") {
    if(g.options.permissions?.sql!=="block")active.push("Read-only SQL");
    if(g.options.permissions && g.options.permissions.explain!=="block")active.push("Explain query plan");
  }
  return <>
    <h3>{inSet ? <bdi>{text(g.scope.database)}</bdi> : <>{text(g.scope.connectionName)} / {text(g.scope.database)}</>}</h3>
    <p>{text(g.scope.engine)} · {text(g.scope.environment)} · {text(g.scope.role)} · {expiryLabel(g.expiresAt,g.options.minutes)}</p>
    {!!active.length && <p>{summary.paused ? "Paused permissions" : "Active permissions"} · {active.join(" · ")}</p>}
    {g.options.capabilities.includes("sql") && sqlStatus!=="active" &&
      <div className="ai-buttons"><strong>Read-only SQL {text(sqlStatus)}</strong>
        <button disabled={busy} onClick={reviewSql}>Review SQL status</button></div>}
    <details><summary>Scope and operations</summary>
      <PolicySummary permissions={g.options.permissions}/><h4>Connection handle</h4>
      <pre className="ai-handle" tabIndex={0} dir="ltr">{g.id}</pre>
      {g.sqlGrantId && sqlStatus==="active" && <>
        <h4>SQL grant handle</h4>
        <pre className="ai-handle" tabIndex={0} dir="ltr">{g.sqlGrantId}</pre>
      </>}
      <p>For databases with the same name, ask the assistant to call <code>get_session_context</code>.
        Start with the first page, then pass <code>nextAfter</code> as <code>after</code> to the same tool to find more handles.
        Match <code>connection</code> to the connection handle{g.sqlGrantId && sqlStatus==="active" ? <> and <code>sqlGrant</code> to the SQL grant handle</> : null} before choosing a target.</p>
      {(g.options.capabilities.includes("schema") || g.options.objects) && <>
        <h4>{g.options.capabilities.includes("schema") ? "Metadata scope" : "Object scope"}</h4>
        {g.options.objects ? <table className="mcp-table" aria-label="Shared objects">
          <thead><tr><th scope="col">Namespace</th><th scope="col">Name</th><th scope="col">Kind</th></tr></thead>
          <tbody>{g.options.objects.map(o=><tr key={JSON.stringify([o.namespace,o.name,o.kind])}>
            <ObjectField value={o.namespace}/><ObjectField value={o.name}/><ObjectField value={o.kind}/>
          </tr>)}</tbody>
        </table> : <p>All eligible objects in this database</p>}
      </>}
      {g.sqlGrantId && sqlStatus==="active" && <><SqlDatabaseBoundary engine={g.scope.engine}/><SqlReleasePolicy automatic={g.options.automaticRelease}/></>}
      {operations.length ? <code>{operations.map(text).join(", ")}</code> : <p>No active operations on this grant.</p>}
    </details>
  </>;
}

type Selection = {type:"home"|"setup"} | {type:"client"; id:string};
type Panel = "saved"|"access"|"verify"|"metadata"|"catalog"|"query"|"row"|"comparison"|"sql"|"change";
type Props = CatalogProps & {
  active:boolean; proposalCell:ProposalCell|null; reviewClient:{clientId:string}|null;
  inbox?:McpInbox; refreshInbox?:()=>void; showInbox?:number; reviewRequest?:(request:McpAssistantRequest)=>void;
};
export default function ExternalClientsWorkspace(props:Props) {
  const [saved,setSaved]=useState<McpAccessProfile|null>(null);
  const [view, setView] = useState<McpClientsState | null>(null);
  const [unavailable, setUnavailable] = useState(false);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [selection, select] = useState<Selection>({type:"home"});
  const [panel, setPanel] = useState<Panel|null>(null);
  const savedIssuing=useRef(false);
  const reportIssuing=useCallback((value:boolean)=>{savedIssuing.current=value;},[]);
  const usedCells=useRef(new WeakSet<ProposalCell>());

  const [replacement,setReplacement]=useState<Replacement>();
  const [revokingGrant,setRevokingGrant]=useState<string|null>(null);
  const [setAction,setSetAction]=useState<DatabaseSetAction|null>(null);
  useEffect(()=>{
    if(!savedIssuing.current && (props.reviewClient || props.proposalCell)) {
      select(props.reviewClient ? {type:"client",id:props.reviewClient.clientId} : {type:"home"});
      setPanel("change");
    }
  },[props.proposalCell,props.reviewClient]);
  const previousInbox=useRef(props.showInbox);
  const inboxFocus=useRef(props.showInbox);
  useEffect(()=>{
    if(previousInbox.current===props.showInbox) return;
    previousInbox.current=props.showInbox;
    inboxFocus.current=props.showInbox;
    if(props.showInbox && !savedIssuing.current) choose({type:"home"});
  },[props.showInbox]);
  const [forgetId,setForgetId]=useState<string|null>(null);
  const [forgetAssistant,setForgetAssistant]=useState<string|null>(null);
  const [confirmRevoke, setConfirmRevoke] = useState(false);
  const sequence = useRef(0), mutating = useRef(false), mounted = useRef(true), reading = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  useEffect(()=>{
    if(!props.active || !inboxFocus.current || !props.inbox || !view || selection.type!=="home" || panel || busy) return;
    inboxFocus.current=undefined;
    if(props.inbox.pending!==1) return;
    const frame=requestAnimationFrame(()=>{
      const buttons=heading.current?.closest(".ai-integrations")?.querySelectorAll<HTMLButtonElement>(".ai-inbox-list button:enabled");
      if(buttons?.length===1) buttons[0].focus();
    });
    return ()=>cancelAnimationFrame(frame);
  },[props.active,props.inbox,view,selection,panel,busy]);
  const refresh = useCallback(async () => {
    if (mutating.current || reading.current) return;
    const id = ++sequence.current; reading.current = true;
    try {
      const next = await mcpNative.state();
      if (mounted.current && id === sequence.current) {setView(next); setUnavailable(false);}
    } catch {
      if (mounted.current && id === sequence.current) {setUnavailable(true); setConfirmRevoke(false); setRevokingGrant(null); setSetAction(null);}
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
      if (mounted.current) {setView(next); setUnavailable(false); success?.(next); props.refreshInbox?.();}
    } catch (error) {
      if (mounted.current) {
        // The native mutation may have completed before its receipt was lost.
        // Read back the authority before exposing another action. A revoke that was
        // carried out but not read back would still show as active: clear the list first.
        // A revoke that failed may still have ended part of what it revoked, so after a failed
        // revoke among several the list is cleared too.
        if (error instanceof RevokedUnread || error instanceof RevokesFailed) setView(null);
        try {
          const current = await mcpNative.state();
          if (mounted.current) {
            setView(current); setRevokingGrant(null); if(panel==="metadata") setPanel(null); props.refreshInbox?.();
            const known = typeof error === "string" && (/^The code did not match\. [12] attempts remain\.$/.test(error)
              || error === "The reviewed PostgreSQL source changed. Open a fresh grant review." || error === "Revoke the existing grant for this registered key first."
              || error === "The reviewed page, source or access changed. Review a fresh page.");
            setNotice(error instanceof RevokedUnread ? REVOKED : error instanceof RevokesFailed ? error.message : known ? error : error instanceof RestoreFailure || error instanceof StaleChoice ? error.message : "The action was not confirmed. Check the current request or session below.");
          }
        } catch {if (mounted.current) {setUnavailable(true); setRevokingGrant(null); setConfirmRevoke(false); if (error instanceof RevokedUnread || error instanceof RevokesFailed) setNotice(error.message);}}
      }
    } finally {mutating.current = false; if (mounted.current) setBusy(false);}
  };
  function choose(next: Selection, nextPanel: Panel|null=null) {
    if (mutating.current) return;
    setReplacement(undefined);setForgetId(null);setForgetAssistant(null);
    select(next); setPanel(nextPanel); setConfirmRevoke(false); setRevokingGrant(null); setSetAction(null); setNotice("");
    props.refreshInbox?.();
    requestAnimationFrame(() => heading.current?.focus());
  }
  const manage=(id:string)=>choose({type:"client",id});
  const pair=(id:string)=>openPairingReview(id);
  const home=()=>choose({type:"home"});
  const client = selection.type === "client" ? view?.clients.find(c => c.id === selection.id) : undefined;
  const signedIn = client?.signedIn;
  const trust = useAssistantTrust(props.active && onScreen);
  const trustOf = trust.state?.trusts.find(t => t.id === signedIn?.trustId);
  const assistants = view ? assistantsFrom(view, props.inbox) : [];
  const forgetting_assistant = assistants.find(a=>a.key===forgetAssistant);
  // Act only if the host still reports the state the card showed when it
  // was clicked, so a card that changed under the pointer is never resumed.
  function pauseAssistant(a:Assistant, paused:boolean) {
    void run(async()=>{
      const [state, inbox] = await Promise.all([mcpNative.state(), invoke<McpInbox>("mcp_inbox")]);
      const now = assistantsFrom(state, inbox).find(x => x.key === a.key);
      if (!now || now.paused !== a.paused || now.paused === paused || !now.pauseTargets.length)
        throw new StaleChoice(`${text(a.label)} changed before your click. Nothing was ${paused ? "paused" : "resumed"}. Check its status and try again.`);
      for (const clientId of now.pauseTargets) await invoke<void>("mcp_client_pause",{clientId,paused});
      return mcpNative.state();
    },()=>setNotice(paused ? `Paused access for ${text(a.label)}. ${a.trustId ? "Conversations that it opens later start without database access and are not paused." : "New conversations that you pair later are not paused."}`
      : `Resumed access for ${text(a.label)}.`));
  }
  function revokeTrust(a:Assistant) {
    if (!a.trustId) return;
    const id = a.trustId;
    void run(()=>revokeThenRead(async()=>{
      try { await trustNative.revoke(id); }
      catch (reason) { throw typeof reason==="string" && reason.startsWith("Revoked for now") ? new StaleChoice(reason) : reason; }
      finally { trust.refresh(); }
    },mcpNative.state),()=>{
      setNotice(`Trust in ${text(a.label)} revoked. Its sessions and their database access ended. It must sign in again.`);
      requestAnimationFrame(() => document.querySelector<HTMLElement>(".ai-assistants > header h2")?.focus());
    });
  }
  // Forget revokes every conversation of the assistant that is not revoked yet, connected or
  // not. A revoke ends the conversation and removes its remembered access, whether or not an
  // approval is in use, so a conversation that reconnects with its saved key meanwhile is
  // ended too. One revoke that fails does not stop the others: the notice says how many
  // failed, and the list read afterwards shows what is left. The answer does not say where a
  // revoke failed. One that failed while saving has ended the conversation's sessions and
  // grants, and the host finishes it at its next read; one the host could not start leaves
  // the conversation listed with what it had, and only choosing Forget again revokes it.
  function forgetConfirmed(a:Assistant) {
    const revokes = a.registrations.filter(c=>c.status!=="revoked").map(c=>()=>mcpNative.revokeOnly(c.id));
    const label = text(a.label);
    void run(()=>revokeAllThenRead(revokes,mcpNative.state,(failed,total)=>
      `${label} was not fully forgotten: ${total===1 ? "its revoke" : `${failed} of ${total} revokes`} failed. The list shows what is left. Choose Forget assistant again if anything is.`),()=>{
      setNotice(`${text(a.label)} was forgotten. Its sessions, grants and remembered access ended. To connect again it must ask, and you confirm a new code.`);
      // The Forget button is gone with the card's access: return focus to the
      // card's heading, or to the list if the card is gone.
      requestAnimationFrame(() => {
        const card = [...document.querySelectorAll<HTMLElement>(".ai-assistant h3")].find(h => h.textContent === text(a.label));
        (card ?? document.querySelector<HTMLElement>(".ai-assistants > header h2"))?.focus();
      });
    });
  }
  const summary = client ? props.inbox?.clients.find(s=>s.clientId===client.id) : undefined;
  const dormant = (view?.persistent ?? []).filter(item=>item.clientId===client?.id && !item.active);
  const forgetting = dormant.find(item=>item.id===forgetId);
  const connected = client && paired(client);
  const canRevoke = client && ["active","paired"].includes(client.status) && !unavailable;
  const activeReview = !summary?.paused && panel==="metadata" && client?.status==="paired" && connected && !unavailable;
  const pg = props.target && !props.target.environmentLaunched && /^postgres(ql)?\b/i.test(props.target.engine);
  const clientSets = connected ? (summary?.sets ?? []).filter(set=>set.server.clientId===client.id) : [];
  const activeSets = clientSets.filter(set=>live(set.expiresAt));
  const memberIds = new Set(clientSets.flatMap(set=>set.grantIds));
  const grants = connected ? (summary?.access ?? []).filter(grant=>grant.clientId===client.id && live(grant.expiresAt)) : [];
  const byGrantId = new Map(grants.map(grant=>[grant.id,grant]));
  const independentGrants = grants.filter(grant=>!memberIds.has(grant.id));
  const currentGrant = independentGrants.find(grant=>grant.id===revokingGrant);
  const currentSet = activeSets.find(set=>set.id===setAction?.setId);
  const currentMember = setAction?.kind==="exclude" && currentSet?.grantIds.includes(setAction.grantId)
    ? byGrantId.get(setAction.grantId) : undefined;
  const visibleSetAction = currentSet && setAction && (setAction.kind!=="exclude" || currentMember);
  const manageCurrent = ()=>client ? manage(client.id) : home();
  function open(kind:Panel) {
    setPanel(kind); setNotice("");
    requestAnimationFrame(()=>heading.current?.focus());
  }
  function confirmSetAction() {
    if (!client || !currentSet || !visibleSetAction || !setAction || busy || unavailable) return;
    setSetAction(null);
    const { kind } = setAction;
    const member = currentMember;
    void run(async () => {
      if (kind==="refresh") { await accessSetNative.refresh(currentSet); return mcpNative.state(); }
      if (kind==="exclude" && !member) return mcpNative.state();
      return revokeThenRead(() => member ? aiAccessNative.revoke(client.id,member.id) : accessSetNative.revoke(client.id,currentSet.id), mcpNative.state);
    },()=>{
      if (kind==="refresh") {setNotice("Database set checked for changes.");return;}
      const warning = setSqlReachWarning(currentSet.server.engine);
      const connection = text(currentSet.server.connectionName);
      let receipt = `Revoked the database set on ${connection}.`;
      if (kind==="exclude" && currentMember) {
        const grant = `Revoked the ${text(currentMember.scope.database)} database grant on ${connection}`;
        receipt = currentSet.mode==="future" ? `${grant} and excluded it from future sharing by this set.`
          : currentSet.grantIds.length===1 ? `${grant}. The database set ended with its last grant.`
            : `${grant} from this set.`;
      }
      setNotice([receipt,warning].filter(Boolean).join(" "));
    });
  }
  if(panel==="change" && view && !unavailable && !summary?.paused) return <McpChangeWorkspace key={JSON.stringify([client?.id,props.proposalCell?.rowId,props.proposalCell?.column,props.proposalCell?.tabId])}
    cell={props.proposalCell} usedCells={usedCells.current} clients={view.clients} receipts={view.changeReceipts ?? []} initialClient={client?.id ?? null} busy={busy} run={run} notice={notice}
    back={manageCurrent}/>;
  if(client && !unavailable) {
    if(panel==="saved" && saved && connected && (!summary?.paused || savedIssuing.current)) return <SavedAccessReview key={client.id+saved.id} clientId={client.id} clientLabel={client.label} canPersist={!!client.clientKeyFingerprint} profile={saved} onIssuing={reportIssuing}
      close={manageCurrent} granted={()=>{props.refreshInbox?.();manageCurrent();}}/>;
    if(panel==="access" && connected && !summary?.paused) return <AiDatabaseAccess key={client.id} client={client} active={props.active} replacement={replacement}
      target={props.target} back={manageCurrent} openSpecialized={open} canPropose={!!props.proposalCell}
      onGranted={()=>{props.refreshInbox?.();open("verify");}}/>;
    if(!summary?.paused && props.active && panel==="catalog" && connected) return <McpCatalogWorkspace key={JSON.stringify([client.id,props.target?.sessionId,props.target?.connectionRevision])}
      client={client} target={props.target} preferred={props.preferred} back={manageCurrent}/>;
    if(!summary?.paused && panel==="query" && (connected || client.query)) return <McpQueryWorkspace {...props} key={client.id}
      client={client} busy={busy} run={run} notice={notice} back={manageCurrent}/>;
    if(!summary?.paused && panel==="row" && (connected || client.rowRead)) return <McpRowWorkspace {...props} key={client.id}
      client={client} busy={busy} run={run} notice={notice} back={manageCurrent}/>;
    if(!summary?.paused && panel==="comparison" && connected) return <McpComparisonWorkspace key={client.id}
      client={client} busy={busy} run={run} notice={notice} back={manageCurrent}/>;
    if(!summary?.paused && panel==="sql") return <McpSqlWorkspace linked={summary?.access.flatMap(g=>g.sqlGrantId?[g.sqlGrantId]:[])} key={client.id} client={client} back={manageCurrent} active={props.active}/>;
  }
  return <div className="mcp-scroll"><div className="mcp-layout ai-integrations">
    <div className="ai-top">
      <div>{selection.type!=="home" && <button disabled={busy} className="ai-back" onClick={home}>← All assistants</button>}
        <h1 ref={heading} tabIndex={-1}>AI integrations</h1></div>
      {selection.type==="home" && <button className="mcp-primary" disabled={busy || !view || unavailable}
        onClick={()=>choose({type:"setup"})}><Icon name="plus"/>Connect assistant</button>}
    </div>
    {notice && <p className="mcp-notice" role="status">{notice}</p>}
    {unavailable ? <section className="mcp-card"><header><h2>Client status unavailable</h2></header><div className="mcp-section">
      <p>DataStratum could not confirm the current local bridge state.</p><button onClick={() => void refresh()}>Refresh clients</button></div></section> :
      !view ? <p className="mcp-section" role="status">Checking local bridge…</p> :
      selection.type==="home" ? <Dashboard state={view} inbox={props.inbox} busy={busy} connect={()=>choose({type:"setup"})}
        manage={manage} pair={pair} reviewRequest={props.reviewRequest} sql={id=>choose({type:"client",id},"sql")} change={id=>choose({type:"client",id},"change")}
        pause={pauseAssistant} forget={a=>setForgetAssistant(a.key)}/> :
      selection.type==="setup" ? <AssistantSetup view={view} busy={busy} selectRequest={pair} signIn={<SignInSetup home={home}/>}/> :
      client ? panel==="verify" ? <Verification key={client.id+client.keyFingerprint} client={client} summary={summary} done={manageCurrent}/> :
      <>
        {connected && <Progress step={2}/>}
        <div className="mcp-grid ai-manage-grid">
          <div className="ai-stack ai-manage-controls">
            <section className="mcp-card">
              {activeReview ? <>
                <GrantReview {...props} key={JSON.stringify([client.id,props.target?.sessionId,props.target?.connectionRevision])}
                  client={client} reconnect={false} busy={busy} run={run}/>
                <div className="mcp-actions"><button disabled={busy} onClick={manageCurrent}>Back to assistant</button>
                  <button disabled={busy} onClick={() => void run(() => mcpNative.decline(client.id), () => {
                    setPanel(null); setNotice("Metadata grant declined."); heading.current?.focus();
                  })}>Decline</button></div>
              </> : <>
                <Session client={client}/>
                {connected && <div className="mcp-actions">
                  <button className="mcp-primary" disabled={busy || summary?.paused} onClick={()=>{setReplacement(undefined);open("access");}}>Choose database access</button>
                  <button disabled={busy} onClick={()=>open("verify")}>Verify it works</button>
                  <span className="ai-access-tag">{accessStatus(client,summary)}</span>
                </div>}
                {connected && summary && <div className="mcp-section ai-buttons">
                  <span>{summary.paused ? "Access stays paused until you resume it. " : ""}{Number.isSafeInteger(summary.queryCount) && summary.queryCount + " SQL requests by this assistant"}</span>
                  <button disabled={busy} onClick={()=>void run(async()=>{
                    await invoke<void>("mcp_client_pause",{clientId:client.id,paused:!summary.paused});
                    return mcpNative.state();
                  })}>{summary.paused ? "Resume assistant access" : "Pause assistant access"}</button>
                </div>}
                {connected && summary && !!summary.sessionAllowances?.length && <section className="mcp-section">
                  <h3>Allowed for this session</h3><p>Pausing this assistant clears these choices.</p>
                  <ul>{summary.sessionAllowances.map(allowance=><li key={JSON.stringify([allowance.operation,...allowance.grantIds])}>
                    <strong>{interactionName(allowance.operation)}</strong>
                    <ul>{allowance.grantIds.map(id=>{
                      const target=summary.access.find(g=>g.id===id && g.clientId===client.id)?.scope;
                      return <li key={id}>{target ? <><bdi>{text(target.connectionName)}</bdi> / <bdi>{text(target.database)}</bdi></> : "Database grant unavailable"}</li>;
                    })}</ul>
                  </li>)}</ul>
                </section>}
                {connected && summary && independentGrants.map(g=><div className="mcp-section ai-grant" key={g.id}>
                  <GrantDetails grant={g} summary={summary} busy={busy} reviewSql={()=>open("sql")}/>
                  <DurationEdit value={g.options.minutes} disabled={busy || summary.paused} persistent={!!client.clientKeyFingerprint && g.scope.engine!=="sqlite"}
                    save={async value=>{await aiAccessNative.duration(client.id,g.id,value);props.refreshInbox?.();}}/>
                  <button disabled={busy || summary.paused} onClick={()=>{setReplacement({kind:"database",grant:g});open("access");}}>Change permissions…</button>
                  <button disabled={busy} onClick={()=>setRevokingGrant(g.id)}>Revoke database access…</button>
                </div>)}
                {!!dormant.length && <section className="mcp-section"><h3>Remembered access</h3>
                  {dormant.map(item=><div className="ai-grant" key={item.id}>
                    <h4><bdi>{text(item.connectionName)}</bdi> · {text(item.environment)}</h4>
                    <p>{text(item.engine)} · {item.database ? text(item.database) : item.databases.map(text).join(", ") || "No current databases"}{item.future && " · Includes future databases"}</p>
                    <p>{item.paused && "Paused · "}Until revoked · Waiting for this assistant to reconnect with its saved key while the original connection is open.</p>
                    <div className="ai-buttons">{!connected && <small>It returns without asking you when this assistant reconnects with its saved key.</small>}{item.paused && connected && <small>Resume assistant access before restoring.</small>}{connected && <button disabled={busy || item.paused || summary?.paused} onClick={()=>void run(async()=>{
                      try { await aiAccessNative.restore(client.id,item.id); } catch (reason) { throw new RestoreFailure(reason); }
                      return mcpNative.state();
                    },()=>setNotice("Restore requested. Check active access for confirmation."))}>Restore access</button>}
                    <button disabled={busy} onClick={()=>setForgetId(item.id)}>Revoke remembered access…</button></div>
                  </div>)}</section>}
                {canRevoke && <div className="mcp-actions"><button disabled={busy} onClick={()=>setConfirmRevoke(true)}>{signedIn ? "End session…" : "Revoke client access…"}</button></div>}
              </>}
            </section>
            {connected && summary && !activeReview && <AccessPreferences key={client.id} clientId={client.id} paused={summary.paused}
              grants={independentGrants.filter(g=>g.scope.engine.toLowerCase()!=="sqlite").map(g=>({id:g.id,label:g.scope.connectionName+" / "+g.scope.database}))}
              sets={activeSets.map(s=>({id:s.id,label:"Database set · "+s.server.connectionName}))} review={profile=>{setSaved(profile);open("saved");}}/>}
            {connected && summary && !activeReview && activeSets.map(set=><DatabaseSet durationEditor={<DurationEdit value={set.defaults.minutes} disabled={busy || summary.paused} persistent={!!client.clientKeyFingerprint}
              save={async value=>{await accessSetNative.duration(client.id,set.id,value);props.refreshInbox?.();}}/>} key={set.id} set={set} busy={busy}
              replace={summary.paused ? undefined : ()=>{setReplacement({kind:"set",set,members:set.grantIds.flatMap(id=>byGrantId.get(id) ?? [])});open("access");}}
              members={set.grantIds.flatMap(id=>byGrantId.get(id) ?? [])} action={setSetAction}
              grantDetails={grant=><GrantDetails grant={grant} summary={summary} busy={busy} reviewSql={()=>open("sql")} inSet/>}/>)}
            {!activeReview && !summary?.paused && (connected || client.change || client.query || client.rowRead || !!summary?.sql.length) &&
              <section className="mcp-card"><header><h2>Specialized access and reviews</h2></header>
                <div className="mcp-section ai-buttons">
                  {(connected || !!summary?.sql.length) && <button disabled={busy} onClick={()=>open("sql")}>Review SQL query grants</button>}
                  {connected && <button disabled={busy} onClick={()=>open("comparison")}>{client.comparison ? "View comparison grant" : "Review comparison grant"}</button>}
                  {connected && (pg || summary?.catalog) && <button disabled={busy} onClick={()=>open("catalog")}>Review catalog access</button>}
                  {connected && pg && client.status==="paired" && <button disabled={busy} onClick={()=>open("metadata")}>Review metadata grant</button>}
                  {(connected && pg || client.rowRead) && <button disabled={busy} onClick={()=>open("row")}>{client.rowRead ? "View row grant" : "Review row-read grant"}</button>}
                  {(connected && pg || client.query) && <button disabled={busy} onClick={()=>open("query")}>{client.query ? "View query grant" : "Review query plan"}</button>}
                  {(client.change || connected && props.proposalCell) && <button disabled={busy} onClick={()=>open("change")}>{client.change ? "View staging row proposal" : "Review selected staging cell"}</button>}
                </div>
                {connected && !pg && <p className="mcp-section">Open a saved PostgreSQL connection to review individual table, row and query plan grants.</p>}
              </section>}
          </div>
          <aside className="ai-stack ai-manage-context"><section className="mcp-card"><Identity client={client} trust={trustOf}/></section>
            {connected && !activeReview && <PromptLibrary client={client} summary={summary}/>}</aside>
        </div>
      </> :
      <section className="mcp-card"><header><h2>Session ended</h2></header>
        <div className="mcp-section">
          <p>This assistant session is no longer available. Choose an assistant under All assistants to review its access.</p>
          <button onClick={() => choose({type:"setup"})}>Connect assistant</button>
        </div></section>}
    {view && !unavailable && selection.type!=="setup" && <>
      <ChangeHistory items={view.changeReceipts ?? []} busy={busy} run={run}/>
      {!!view.activity.length && <details className="mcp-audit"><summary>Local activity · {view.activity.length} {view.activity.length === 1 ? "event" : "events"}</summary>
        <ol>{view.activity.map((entry,i)=><li key={i}>{text(entry)}</li>)}</ol>
        <p>Recorded locally. Activity contains administrative outcomes and counts.</p>
      </details>}
    </>}
    {forgetting && client && !unavailable && <RevokeDialog scope="remembered" label={forgetting.connectionName+" / "+(forgetting.database ?? forgetting.databases.join(", "))} close={yes=>{
      setForgetId(null);
      if(yes)void run(()=>revokeThenRead(()=>aiAccessNative.forget(client.id,forgetting.id),mcpNative.state),()=>setNotice("Remembered access revoked."));
    }}/>}
    {forgetting_assistant?.trustId && !unavailable && <RevokeTrustDialog name={forgetting_assistant.label} close={yes=>{
      setForgetAssistant(null);
      if(yes)revokeTrust(forgetting_assistant);
    }}/>}
    {forgetting_assistant && !forgetting_assistant.trustId && !unavailable && <RevokeDialog scope="assistant" label={forgetting_assistant.label} close={yes=>{
      setForgetAssistant(null);
      if(yes)forgetConfirmed(forgetting_assistant);
    }}/>}
    {confirmRevoke && canRevoke && <RevokeDialog scope={signedIn ? "session" : "client"} label={client.label} close={yes => {
      setConfirmRevoke(false);
      // A signed-in session is ended where it lives, so the assistant is told
      // at its next request and can open a new one under the same trust.
      if (yes && signedIn) void run(() => revokeThenRead(() => trustNative.endSession(signedIn.sessionId), mcpNative.state),
        () => {setPanel(null); setNotice(trustOf?.trust === "sessionOnly" ? "Session ended, and with it the trust in this assistant." : "Session ended. The assistant can open a new one without a code until you revoke its trust."); trust.refresh(); heading.current?.focus();});
      else if (yes) void run(() => mcpNative.revoke(client.id), () => {setPanel(null); setNotice("Revocation recorded."); heading.current?.focus();});
    }}/>}
    {currentGrant && client && !unavailable && <RevokeDialog scope="access"
      label={[client.label,currentGrant.scope.connectionName,currentGrant.scope.database].join(" / ")} close={yes=>{
        setRevokingGrant(null);
        if(yes)void run(()=>revokeThenRead(()=>aiAccessNative.revoke(client.id,currentGrant.id),mcpNative.state),
          ()=>setNotice("Database access revoked."));
      }}/>}
    {visibleSetAction && setAction && currentSet && client && !unavailable && <DatabaseSetConfirmation
      kind={setAction.kind} set={currentSet} member={currentMember} assistant={client.label}
      dismiss={()=>setSetAction(null)} confirm={confirmSetAction}/>}
  </div></div>;
}
