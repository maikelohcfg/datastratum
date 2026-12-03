import { useLayoutEffect, useRef, useState } from "react";
import type { MigrationApplyStatus } from "../../../packages/contracts/src/index";
import type { ReactNode } from "react";
import { captureScope, type Compare } from "./schema-comparison-chooser";
import { ReadError } from "./schema-snapshot-inspector";
import type { ApplyPair, ApplyAction } from "./migration-apply-native";
import { ApplyIdentity, ApprovalDialog, LiveChecks, LockNotice, Progress, ReceiptDetails, ReviewedChanges, TransactionOutcomes, useReviewedSql } from "./migration-apply-review";
import { boundLabels } from "./migration-apply-native";
import { useMigrationApply } from "./use-migration-apply";
import "./schema-snapshot.css";
import "./migration-apply.css";

function Notice({ title, text, tone, children }: { title: string; text?: string; tone?: "warn" | "good"; children?: ReactNode }) {
  return <section className={"snap-notice ma-notice" + (tone === "warn" ? " snap-warn" : tone === "good" ? " ma-good" : "")}>
    <h2>{title}</h2>{text && <p>{text}</p>}{children}
  </section>;
}

function StoredSql({ status }: { status: MigrationApplyStatus }) {
  const [opened, setOpened] = useState(false);
  const sql = useReviewedSql(status, opened);
  return <details className="ma-receipt" onToggle={e => setOpened(e.currentTarget.open)}><summary>Reviewed transaction SQL</summary>
    {opened && (sql.error ? <ReadError text={sql.error} retry={sql.retry}/> : sql.text ?
      <pre className="ma-batch" role="region" aria-label="Reviewed transaction SQL" tabIndex={0}>{sql.text}</pre> : <p role="status">Reading exact SQL…</p>)}</details>;
}

function ApplyContent({ pair, status:s, busy, act, compare, captures }: {
  pair: ApplyPair; status: MigrationApplyStatus; busy: boolean; act: (a: ApplyAction) => void; compare: Compare; captures: () => void;
}) {
  const [omissions, setOmissions] = useState(false);
  const name = pair.target.connectionName;
  const action = (label: string, cmd: ApplyAction, primary = true) => <button className={"snap-button" + (primary ? " snap-primary" : "")} disabled={busy} onClick={() => act(cmd)}>{label}</button>;
  const compareNew = s.freshTarget && s.freshTarget.id !== pair.reference.id
    ? <button className="snap-button" onClick={() => compare(pair.reference, s.freshTarget!)}>Review fresh comparison</button> : null;
  const note = s.message + (s.sqlstate ? " · SQLSTATE " + s.sqlstate : "");
  const changes = <ReviewedChanges status={s}/>;
  if (s.verification !== "unchecked") {
    if (s.verification === "unavailable") return <Notice title="Verification unavailable" text={note} tone="warn"><TransactionOutcomes status={s}/>{action("Retry verification","verify")}</Notice>;
    if (s.verification === "writer_active") return <Notice title="Original writer still active" text={note} tone="warn"><TransactionOutcomes status={s}/>{action("Check writer again","verify")}</Notice>;
    const expected = s.verification === "expected", baseline = s.verification === "baseline";
    const title = expected ? (s.phase === "committed" ? s.stepCount + (s.stepCount === 1 ? " change verified" : " changes verified") : "Planned changes observed")
      : baseline ? "Original schema observed" : "Fresh schema differs from the expected result";
    return <><Notice title={title} text={note} tone={expected ? "good" : baseline ? undefined : "warn"}><TransactionOutcomes status={s}/></Notice>
      {s.phase === "unknown" && <p className="snap-notice snap-warn">The original commit outcome remains unknown.</p>}
      {s.phase === "partial" && <p className="snap-notice snap-warn">The first transaction committed. The validation transaction did not, so its CHECK constraints remain NOT VALID.</p>}
      <ReviewedChanges key={s.freshTarget?.id} status={s} fresh/>
      <div className="ma-actions">
        {s.omissionCount > 0 && <button className="snap-button" aria-expanded={omissions} onClick={() => setOmissions(!omissions)}>
          {omissions ? "Hide remaining differences" : "Inspect remaining differences"}</button>}
        {compareNew}
      </div>
      {omissions && <ReviewedChanges status={s} section="omissions" fresh/>}
      {s.unexpectedCount > 0 && <ReviewedChanges status={s} section="unexpected" fresh/>}
    </>;
  }
  switch (s.phase) {
    case "disconnected": return <><Notice title="Connect to the saved target" text={note}>{action("Connect to " + name,"connect")}</Notice>{changes}</>;
    case "connected": return <Notice title="Target connection open" text={note}>{action("Check live target","check")}</Notice>;
    case "ready": return <><div className="ma-grid"><LiveChecks pair={pair}/>{changes}</div><LockNotice status={s}/></>;
    case "denied": return <Notice title={s.sqlstate === "42501" ? "This capture role cannot apply the plan" : "Schema changes blocked"} text={note} tone="warn">
      <button className="snap-button" onClick={captures}>Review capture workflow</button></Notice>;
    case "stale": return <Notice title="Target changed before DDL" text={note} tone="warn">{compareNew ??
      <button className="snap-button" onClick={captures}>Review saved captures</button>}</Notice>;
    case "running": case "cancelling": case "committing": return <>
      <Notice title={s.phase === "running" ? "Transaction in progress" : s.phase === "cancelling" ? "Cancellation requested" :
        s.transactions[0] === "committed" ? "Waiting for validation commit acknowledgement" : "Waiting for commit acknowledgement"} text={note}>
        <Progress status={s} name={name}/><TransactionOutcomes status={s}/>
        {s.phase === "running" && action("Cancel transaction","cancel",false)}</Notice>{changes}</>;
    case "validating": return <>
      <Notice title="Validating CHECK constraints" text={note}>
        <p>The first transaction is committed on {name}. Each validation statement may run for up to {boundLabels[s.statementBound]} and cannot be cancelled from here.</p>
        <Progress status={s} name={name}/></Notice>{changes}</>;
    case "partial": return <>
      <Notice title="First transaction committed · Validation failed" text={note} tone="warn"><TransactionOutcomes status={s}/>
        <div className="ma-actions">{action("Verify on fresh connection","verify")}{compareNew}</div></Notice>{changes}</>;
    case "committed": case "rolled_back": case "unknown": return <><Notice
      title={s.phase === "committed" ? "Commit acknowledged" : s.phase === "rolled_back" ? "Transaction rolled back" :
        s.transactions.length === 2 && s.transactions[0] === "committed" ? "Main transaction committed · Validation outcome unknown" : "Commit outcome unknown"}
      text={note} tone={s.phase === "unknown" ? "warn" : undefined}><TransactionOutcomes status={s}/>
      {action(s.phase === "rolled_back" ? "Verify target" : "Verify on fresh connection","verify")}</Notice>
      {s.phase === "unknown" ? <section className="ma-card"><header><h2>Recovery evidence</h2></header>
        <p className="snap-panel">The saved receipt identifies the original writer. Verification checks that it has ended before reading the target from a fresh PostgreSQL session.</p></section> : changes}</>;
    case "failed": return <Notice title="Migration stopped" text={note} tone="warn">{s.runId ? action("Verify target","verify") : action("Reconnect to " + name,"connect")}</Notice>;
  }
}

export default function MigrationApplyWorkspace({ reference, target, fingerprint, compare, openCaptures }: ApplyPair & { compare: Compare; openCaptures: () => void }) {
  const pair = { reference, target, fingerprint };
  const { status, busy, error, refresh, run } = useMigrationApply(pair);
  const [approval, setApproval] = useState<MigrationApplyStatus | null>(null);
  const title = useRef<HTMLHeadingElement>(null);
  useLayoutEffect(() => { title.current?.focus({ preventScroll:true }); }, []);
  const ready = status?.phase === "ready" && !error && !busy;
  const modal = approval && ready && approval.approvalId === status.approvalId && approval.sqlHash === status.sqlHash;
  useLayoutEffect(() => {
    if (approval && !modal) { setApproval(null); title.current?.focus({ preventScroll:true }); }
  }, [approval, modal]);
  const verifying = status && status.verification !== "unchecked";
  const running = !!status && ["running","committing","cancelling","validating"].includes(status.phase);
  const outcome = !!status && ["committed","unknown","rolled_back","failed","partial"].includes(status.phase);
  return <div className="snap-workspace"><div className="snap-scroll"><section className="snap-surface" aria-label="PostgreSQL migration application">
    <div className="snap-crumb">{target.connectionName} <span>/</span> <code>{captureScope(target)}</code></div>
    <div className="snap-title"><h1 id="ma-title" ref={title} tabIndex={-1}>{verifying ? "Migration verification" : running ? "Applying migration" : outcome ? "Migration result" : "Apply migration"}</h1>
      {ready && <button className="snap-button snap-primary" onClick={() => setApproval(status)}>Review and apply…</button>}</div>
    <ApplyIdentity target={target}/>
    {error ? <div className="snap-notice snap-warn" role="status"><p>{error}</p><button className="snap-button" onClick={refresh}>Check receipt</button></div> : status ?
      <ApplyContent pair={pair} status={status} busy={busy} act={a => void run(a)} compare={compare} captures={openCaptures}/> : <p role="status">Reading migration receipt…</p>}
    {busy && <p className="snap-notice" role="status">Waiting for the native migration service…</p>}
    {status && <><StoredSql status={status}/><ReceiptDetails pair={pair} status={status}/></>}
    {modal && <ApprovalDialog pair={pair} status={approval} close={() => setApproval(null)} approve={choice => {
      setApproval(null); void run("start",approval,choice);
    }}/>}
  </section></div><footer className="snap-footer"><span>PostgreSQL · {target.connectionName}</span>
    <span>{error ? "Receipt unavailable" : busy ? "Waiting for response" : ready ? "Ready for human approval" :
      verifying ? "Fresh-session verification" : running ? "Transaction open" : outcome ? "Run receipt" : "Write access unchecked"}</span></footer></div>;
}
