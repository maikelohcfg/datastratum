import { Fragment, useCallback, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { IndexProposal } from "../../../packages/contracts/src/index";
import { catalogText, displayPgIdentifier } from "./catalog-identifier";
import { decideIndexProposal, readIndexProposal } from "./index-proposal-native";
import { useOnScreen } from "./native";
import { IndexPlan } from "./index-plan";

const text = (s: string) => catalogText(s).text;
const labels: Record<IndexProposal["phase"], string> = {
  review: "Awaiting approval", declined: "Declined", expired: "Expired proposal", production: "Blocked by policy",
  changed: "Connection changed", running: "Building index", stale: "Precondition changed", ack: "Commit acknowledged",
  unknown: "Outcome unknown", verified: "Index verified", observed: "Definition matches", absent: "Index absent",
  conflict: "Different definition", busy: "Writer still active", unavailable: "Verification unavailable", failed: "Build failed",
};
const verifiable = new Set(["ack", "unknown", "busy", "unavailable"]);
const warning = new Set(["unknown", "conflict", "busy", "unavailable", "changed", "stale", "production", "failed"]);
const timeLeft = (seconds: number) => Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");

function ExactSql({sql, numbered = false}: {sql: string; numbered?: boolean}) {
  const safe = sql.replace(/[\p{Cf}\p{Zl}\p{Zp}\u0000-\u0009\u000b-\u001f\u007f-\u009f]/gu,
    c => "\\u{" + c.codePointAt(0)!.toString(16).toUpperCase() + "}");
  return <div className="idx-sql" dir="ltr">
    <pre tabIndex={0} aria-label="Exact SQL" className={numbered ? "idx-numbered" : undefined}><code>{safe.split("\n").map((line, i) =>
      <Fragment key={i}>{i > 0 && "\n"}<span className="idx-line">{line}</span></Fragment>)}</code></pre>
    {safe !== sql && <details><summary>Inspect exact UTF-8 bytes</summary><p>Invisible characters are escaped above.</p>
      <pre tabIndex={0}>{Array.from(new TextEncoder().encode(sql), b => b.toString(16).padStart(2,"0")).join(" ")}</pre></details>}
  </div>;
}

function Confirmation({p, seconds, close, approve}: {p: IndexProposal; seconds: number; close: () => void; approve: () => void}) {
  const dialog = useRef<HTMLDialogElement>(null), back = useRef<HTMLButtonElement>(null);
  const id = useId();
  useLayoutEffect(() => {
    const d = dialog.current!, opener = document.activeElement;
    d.showModal(); back.current?.focus();
    return () => {d.close(); if (opener instanceof HTMLElement && opener.isConnected) opener.focus();};
  }, []);
  return <dialog className="idx-dialog" aria-labelledby={id} ref={dialog} onCancel={e => {e.preventDefault(); close();}}>
    <p className="idx-crumb">PostgreSQL · {text(p.environment)}</p><h2 id={id}>Create this index in staging?</h2>
    <p>Run the reviewed statement once as <code>{text(p.writer)}</code> on <strong>{text(p.database)}</strong> using {text(p.connectionName)}, revision {text(p.connectionRevision)}.</p>
    <ExactSql sql={p.sql}/>
    <p>Writes to <code>{displayPgIdentifier(p.schema)}.{displayPgIdentifier(p.table)}</code> wait during the build. Approval expires in <strong>{timeLeft(seconds)}</strong>.</p>
    <div className="idx-actions"><button ref={back} onClick={close}>Back to review</button>
      <button className="idx-primary" disabled={!seconds} onClick={approve}>Approve and run once</button></div>
  </dialog>;
}

export default function IndexProposalWorkspace({proposalId, sessionId, connected}: {proposalId: string; sessionId: string; connected: boolean}) {
  const [receipt, setReceipt] = useState<IndexProposal | null>(null);
  const [error, setError] = useState("");
  const [waiting, setWaiting] = useState(false);
  const [confirm, setConfirm] = useState<string | null>(null);
  const [seconds, setSeconds] = useState(0);
  const deadline = useRef(0);
  const epoch = useRef(0);
  const changing = useRef(false);
  const reading = useRef(false);
  const heading = useRef<HTMLHeadingElement>(null);
  const accept = useCallback((p: IndexProposal) => {
    setReceipt(p);
    setError("");
    setSeconds(p.remainingSeconds);
    deadline.current = performance.now() + p.remainingSeconds * 1000;
    setConfirm(digest => digest === p.digest && p.phase === "review" && p.remainingSeconds > 0 ? digest : null);
  }, []);
  const refresh = useCallback(async () => {
    if (changing.current || reading.current) return;
    const token = epoch.current;
    reading.current = true;
    try {
      const p = await readIndexProposal(sessionId,proposalId);
      if (token === epoch.current) accept(p);
    } catch {
      if (token === epoch.current) {setError("The desktop could not confirm the proposal status."); setConfirm(null);}
    } finally { if (token === epoch.current) reading.current = false; }
  }, [sessionId,proposalId,accept]);
  useEffect(() => {
    ++epoch.current;
    reading.current = false;
    changing.current = false;
    setWaiting(false);
    setConfirm(null);
    setReceipt(null);
    setError("");
    setSeconds(0);
    return () => {++epoch.current;};
  }, [sessionId,proposalId,connected]);
  useEffect(() => {
    void refresh();
    window.addEventListener("focus",refresh);
    return () => window.removeEventListener("focus",refresh);
  }, [connected,refresh]);
  // A running build is followed in any pane; a proposal waiting for review only while its
  // connection is on screen.
  const onScreen = useOnScreen();
  useEffect(() => {
    if (!receipt || !["review","running"].includes(receipt.phase)) return;
    if (receipt.phase === "review" && !onScreen) return;
    const timer = window.setInterval(() => {if (!document.hidden) void refresh();}, receipt.phase === "running" ? 700 : 3000);
    return () => window.clearInterval(timer);
  }, [sessionId,receipt?.phase,refresh,onScreen]);
  useEffect(() => {
    if (receipt?.phase !== "review") return;
    const t = window.setInterval(() => {
      const left = Math.max(0,Math.ceil((deadline.current - performance.now()) / 1000));
      setSeconds(left); if (!left) setConfirm(null);
    },250);
    return () => window.clearInterval(t);
  }, [receipt?.phase]);

  async function act(action: "approve" | "decline" | "verify") {
    if (!receipt || !connected || error || changing.current) return;
    if (action !== "verify" && (receipt.phase !== "review" || performance.now() >= deadline.current)) {setConfirm(null); void refresh(); return;}
    if (action === "approve" && confirm !== receipt.digest) return;
    const token = ++epoch.current;
    changing.current = true;
    reading.current = false;
    setWaiting(true);
    setConfirm(null);
    try {
      const next = await decideIndexProposal(action,sessionId,receipt);
      if (token === epoch.current) accept(next);
    } catch {
      if (token !== epoch.current) return;
      try {
        const observed = await readIndexProposal(sessionId,proposalId);
        if (token === epoch.current) accept(observed);
      } catch {
        if (token === epoch.current) setError("The desktop did not confirm this action. Check the proposal status before taking another action.");
      }
    } finally {
      if (epoch.current === token) {changing.current=false; setWaiting(false); heading.current?.focus();}
    }
  }

  const p = receipt;
  const object = p ? displayPgIdentifier(p.schema) + "." + displayPgIdentifier(p.table) : "";
  const approval = p?.phase === "review" && !!seconds && !error && !waiting && connected;
  return <div className="idx-scroll"><article className="idx-page">
    <p className="idx-crumb">Assistant / Proposals / PostgreSQL</p>
    <header className="idx-title"><div><h1 ref={heading} tabIndex={-1}>{p ? "Create an index on " + text(p.table) : "Index proposal"}</h1>
      {p && <p><code>{object}</code></p>}</div>{p && <span role="status" className={"idx-badge" + (warning.has(p.phase) ? " idx-warning" : "")}>{labels[p.phase]}</span>}</header>
    {!connected && <p role="status">Reconnect the original saved profile to work with this proposal.</p>}
    {error && <div className="idx-error" role="alert">
      <p>{error}</p><button disabled={waiting} onClick={() => void refresh()}>Check proposal status</button></div>}
    {!p ? !error && <p role="status">Checking the proposal…</p> : <div className="idx-grid"><div className="idx-stack">
      <section className="idx-panel"><header><h2>Proposed SQL</h2><span>1 statement · 0 parameters</span></header>
        <ExactSql sql={p.sql} numbered/><div className="idx-body"><p>Add a B-tree index for the reviewed filter and sort. Existing indexes are preserved.</p>
        <dl className="idx-effects"><dt>Locking</dt><dd>Reads continue. Writes wait during the build.</dd><dt>Storage</dt><dd>The index uses disk and adds work to future writes.</dd>
          <dt>Row impact</dt><dd>Scans the table. Changes zero business rows.</dd></dl></div></section>
      <section className="idx-panel"><header><h2>Estimated plan</h2><span>PostgreSQL EXPLAIN</span></header>
        <IndexPlan plan={p.plan}/><p className="idx-body">The proposed B-tree can supply the requested order. Costs are planner estimates. Runtime improvement is unmeasured.</p>
        <details><summary>Inspect query and estimate</summary><ExactSql sql={p.query}/><p>Bound parameter $1 · {text(p.parameterType)} · {text(p.parameterValue)}</p>
          <p>Planning role · <code>{text(p.planner)}</code> · Read-only EXPLAIN</p></details></section>
    </div><section className="idx-panel idx-target"><header><h2>Execution target</h2><span>Revision {text(p.connectionRevision)}</span></header>
      <dl className="idx-facts">{[["Environment",text(p.environment)],["Connection",text(p.connectionName)],["Database",text(p.database)],["Table",object],
        ["Writer role",text(p.writer)],["Requested by","Embedded assistant"]].map(([k,v])=><div key={k}><dt>{k}</dt><dd><bdi>{v}</bdi></dd></div>)}</dl>
      <details><summary>Preconditions and binding</summary><p>Proposal <code>{text(p.id)}</code> belongs to assistant turn <code>{text(p.turnId)}</code>.
        The desktop rechecks the original table, columns, available index name, writer and connection before dispatch.</p><p>Operation digest · <code>{text(p.digest)}</code></p>
        <p>Lock timeout · 2 seconds<br/>Statement timeout · 30 seconds</p></details>
      <div className="idx-decision"><h3>{p.phase === "review" ? "Approve this change?" : labels[p.phase]}</h3>
        <p role="status">{waiting ? "Waiting for the desktop…" : p.message}</p>
        {p.phase==="review" && <p>Expires in <strong>{timeLeft(seconds)}</strong></p>}
        <div className="idx-actions">{p.phase === "review" ? <><button className="idx-primary" disabled={!approval} onClick={() => setConfirm(p.digest)}>Review approval…</button>
          <button disabled={!approval} onClick={() => void act("decline")}>Decline</button></> :
          verifiable.has(p.phase) && <button className="idx-primary" disabled={waiting || !!error || !connected} onClick={() => void act("verify")}>Verify in fresh session</button>}</div></div>
      {p.events.length>0 && <details><summary>Local activity · {p.events.length} events</summary><ol>{p.events.map((e,i)=><li key={i}>{text(e)}</li>)}</ol></details>}
    </section></div>}
    {p && confirm === p.digest && approval && <Confirmation p={p} seconds={seconds} close={() => setConfirm(null)} approve={() => void act("approve")}/>}
  </article></div>;
}
