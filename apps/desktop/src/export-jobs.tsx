import { Fragment } from "react";
import type { ExportJob, ExportPhase } from "../../../packages/contracts/src/index";
import { byteSize, exactCount, formatGuides } from "./export-formats";
import { Icon } from "./icons";
import { TableDialog } from "./table-forms";
import { activePhase, type ExportJobs, type PendingExport } from "./use-export-jobs";
import "./table-workspace.css";
import "./export-workspace.css";

const phaseLabels: Record<ExportPhase, [string, string]> = {
  queued: ["Opening read-only session", "Waiting for the first batch."],
  streaming: ["Writing temporary file", "Total rows unknown."],
  cancelling: ["Cancelling export", "Waiting for the stream and its temporary file to close."],
  publishing: ["Publishing final file", "Waiting for publication confirmation."],
  published: ["File published", "The destination contains the completed export."],
  cancelled: ["Cancelled", "Cancellation confirmed."],
  failed: ["File write or export failed", "The export did not complete."],
  interrupted: ["Interrupted", "Check the local run record and its files."],
  partial_identified: ["Temporary file identified", "The private temporary file can be removed."],
  cleaned: ["Partial file removed", "Cleanup confirmed."],
  publication_unconfirmed: ["Publication unconfirmed", "Check local files to verify the destination."],
};
// A completed Run and export statement keeps its changes, so the cancellation did not undo anything.
const completedCancel: [string, string] = ["Cancelled after the statement completed", "The statement's changes were not undone."];
const labelsOf = (job: ExportJob) =>
  job.phase === "cancelled" && job.statementCompleted ? completedCancel : phaseLabels[job.phase];
// A Run and export statement sent inside an open transaction. The sentence holds for
// a read and a write, and stays true after that transaction is committed or rolled back.
const transactionNotes = {
  open: "Ran inside an open transaction: any change it made is kept only if that transaction is committed.",
  unknown:
    "Whether it ran inside an open transaction is not known: if it did, any change it made is kept only if that transaction is committed.",
};
function transactionNote(job: ExportJob) {
  if (job.phase !== "published" && !job.statementCompleted) return null;
  return job.transaction === "open" || job.transaction === "unknown" ? transactionNotes[job.transaction] : null;
}
const nameOf = (path: string) => path.split(/[\\/]/).at(-1) || path;
function time(ms: number) {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  const pair = (n: number) => String(n).padStart(2, "0");
  return seconds >= 3600
    ? [Math.floor(seconds / 3600), pair(Math.floor(seconds / 60) % 60), pair(seconds % 60)].join(":")
    : pair(Math.floor(seconds / 60)) + ":" + pair(seconds % 60);
}
function chosen(store: ExportJobs) {
  const request = store.pending.find(p => p.args.jobId === store.selectedId);
  const job = store.jobs.find(j => j.id === store.selectedId);
  if (request || job) return { request, job };
  return { request: store.pending[0], job: store.jobs.find(j => activePhase(j.phase)) ?? store.jobs[0] };
}
function Phase({ job }: { job: ExportJob }) {
  const [label, description] = labelsOf(job);
  const icon =
    job.phase === "published" || job.phase === "cleaned" || (job.phase === "cancelled" && !job.statementCompleted)
      ? "check"
      : activePhase(job.phase)
        ? "activity"
        : "warning";
  return (
    <div className="ex-phase">
      <strong aria-live="polite">
        <Icon name={icon} />
        {label}
      </strong>
      <p>{description}</p>
      {activePhase(job.phase) && (
        <div className="ex-track" role="progressbar" aria-label={label} aria-valuetext={description} />
      )}
    </div>
  );
}
function buttons(job: ExportJob, store: ExportJobs) {
  const disabled = store.busy.includes(job.id);
  if (job.phase === "queued" || job.phase === "streaming")
    return (
      <button className="ex-btn" disabled={disabled} onClick={() => void store.action(job.id, "cancel")}>
        Cancel export
      </button>
    );
  if (job.phase === "interrupted" || job.phase === "publication_unconfirmed")
    return (
      <button className="ex-btn" disabled={disabled} onClick={() => void store.action(job.id, "check")}>
        Check local files
      </button>
    );
  if (job.phase === "partial_identified")
    return (
      <button className="ex-btn" disabled={disabled} onClick={() => void store.action(job.id, "cleanup")}>
        Remove temporary file
      </button>
    );
  return null;
}

export function ExportHistory({ store, detailsOnSelect = false }: { store: ExportJobs; detailsOnSelect?: boolean }) {
  const current = chosen(store);
  function select(id: string) {
    store.select(id);
    if (detailsOnSelect) store.setDetails(id); else store.setExpanded(true);
  }
  return (
    <section aria-label="Local export history">
      <h2 className="side-section">Export history</h2>
      {store.listError && (
        <p className="side-note" role="status">
          {store.listError}
        </p>
      )}
      {!store.ready && <p className="side-note">Reading job history…</p>}
      {store.ready && !store.jobs.length && !store.pending.length && !store.listError && (
        <p className="side-note">No exports recorded.</p>
      )}
      <ul className="ex-side-list">
        {store.pending.map(p => (
          <li key={p.args.jobId}>
            <button
              aria-pressed={current.request?.args.jobId === p.args.jobId}
              onClick={() => select(p.args.jobId)}
            >
              <Icon name="file" />
              <span>
                <strong>{nameOf(p.destination)}</strong>
                <small>Start confirmation · {formatGuides[p.args.format].name}</small>
              </span>
            </button>
          </li>
        ))}
        {store.jobs.map(job => (
          <li key={job.id}>
            <button aria-pressed={!current.request && current.job?.id === job.id} onClick={() => select(job.id)}>
              <Icon name="file" />
              <span>
                <strong>{nameOf(job.destination)}</strong>
                <small>
                  {formatGuides[job.format].name} · {labelsOf(job)[0]}
                </small>
                <small>{job.database} · {job.schema}.{job.table} · {new Date(job.startedAtMs).toLocaleString()}</small>
              </span>
            </button>
          </li>
        ))}
      </ul>
      <button className="text-action side-retry" onClick={() => void store.refresh()}>
        Refresh job history
      </button>
    </section>
  );
}
function RequestStatus({
  pending,
  store,
  canRetry,
}: {
  pending: PendingExport;
  store: ExportJobs;
  canRetry: boolean;
}) {
  const waiting = pending.state === "starting" || pending.state === "checking";
  return (
    <article className="ex-card">
      <div className="ex-title">
        <h3>{nameOf(pending.destination)}</h3>
        <p>
          {formatGuides[pending.args.format].name} · {pending.table}
        </p>
      </div>
      <p role="status" className="ex-hint">
        {pending.state === "starting"
          ? "Starting export…"
          : pending.state === "checking"
            ? "Checking the original request…"
            : pending.message}
      </p>
      <div className="ex-actions">
        <button disabled={waiting} className="ex-btn" onClick={() => void store.checkRequest(pending.args.jobId)}>
          Check start status
        </button>
        {pending.state === "missing" && (
          <>
            <button disabled={!canRetry} className="ex-btn" onClick={() => store.retry(pending.args.jobId)}>
              Retry same request
            </button>
            <button className="ex-btn" onClick={() => store.dismiss(pending.args.jobId)}>
              Dismiss request
            </button>
          </>
        )}
      </div>
      <div className="ex-record-footer">Request {pending.args.jobId}</div>
    </article>
  );
}
function JobCard({ job, store }: { job: ExportJob; store: ExportJobs }) {
  const [rows, bytes] = [exactCount(job.rows), byteSize(job.bytes)];
  const session = job.sessionId
    ? (activePhase(job.phase) && job.phase !== "publishing" ? "Read-only job session" : "Recorded job session") +
      " · " +
      job.sessionId
    : job.phase === "queued"
      ? "Waiting for read-only job session"
      : "No job session recorded";
  return (
    <article className="ex-card">
      <div className="ex-card-head">
        <div className="ex-file-icon">
          <Icon name="file" />
        </div>
        <div className="ex-title">
          <h3>{nameOf(job.destination)}</h3>
          <p>
            <span className="ex-format">{formatGuides[job.format].name}</span>
            <code>
              {job.schema}.{job.table}
            </code>{" "}
            · {job.scope}
          </p>
        </div>
        <div className="ex-actions">
          {buttons(job, store)}
          <button className="ex-btn" onClick={() => store.setDetails(job.id)}>
            Job details <Icon name="chevron" />
          </button>
        </div>
      </div>
      <div className="ex-progress">
        <dl className="ex-metrics">
          <div>
            <dt>Rows written</dt>
            <dd>{rows}</dd>
          </div>
          <div>
            <dt>File bytes</dt>
            <dd title={job.bytes === null ? "Waiting for writer count" : exactCount(job.bytes) + " bytes"}>
              {bytes}
            </dd>
          </div>
          <div>
            <dt>Elapsed</dt>
            <dd>{time(job.elapsedMs)}</dd>
          </div>
        </dl>
        <Phase job={job} />
      </div>
      <div className="ex-record-footer">
        <Icon name="session" />
        {session}
        <span className="ex-path">{job.destination}</span>
      </div>
      {transactionNote(job) && <p className="ex-hint">{transactionNote(job)}</p>}
      {job.message && (
        <p className="ex-hint" role="status">
          {job.message}
        </p>
      )}
      {store.actionErrors[job.id] && (
        <div className="ex-notice" role="status">
          {store.actionErrors[job.id]}
          <button
            className="ex-btn"
            disabled={store.busy.includes(job.id)}
            onClick={() => void store.checkJob(job.id)}
          >
            Check job status
          </button>
        </div>
      )}
    </article>
  );
}
export function ExportDock({ store, canRetry }: { store: ExportJobs; canRetry: (p: PendingExport) => boolean }) {
  const { request, job } = chosen(store);
  const count = store.jobs.filter(j => activePhase(j.phase)).length + store.pending.length;
  return (
    <section className="ex-dock" aria-label="Background jobs">
      <header className="ex-dock-head">
        <Icon name="activity" />
        <h2>Background jobs</h2>
        <span className="ex-count">{count ? count + " active" : store.jobs.length + " recent"}</span>
        <button
          className="ex-collapse"
          aria-expanded={store.expanded}
          aria-controls="background-job-body"
          onClick={() => store.setExpanded(!store.expanded)}
        >
          <Icon name="chevron" />
          {store.expanded ? "Collapse" : "Expand"}
        </button>
      </header>
      {store.expanded && (
        <div className="ex-dock-content" id="background-job-body">
          {store.listError && (
            <div className="ex-notice" role="status">
              {store.listError}
              <button className="ex-btn" onClick={() => void store.refresh()}>
                Refresh status
              </button>
            </div>
          )}
          {request ? (
            <RequestStatus store={store} pending={request} canRetry={canRetry(request)} />
          ) : job ? (
            <JobCard job={job} store={store} />
          ) : (
            <p className="side-note">{store.ready ? "No exports recorded." : "Reading job history…"}</p>
          )}
        </div>
      )}
    </section>
  );
}
export function ExportDetails({ store }: { store: ExportJobs }) {
  const job = store.jobs.find(j => j.id === store.detailsId);
  if (!job) return null;
  const list = [
    ["Source", job.database + "." + job.schema + "." + job.table],
    ["Connection", job.connectionId + " · revision " + job.connectionRevision],
    ["Format", formatGuides[job.format].name],
    ["Scope", job.scope],
    ["Database role", job.role],
    ["Job session", job.sessionId ?? "No session recorded"],
    ["Data tab session", job.sourceTabId],
    ["Destination", job.destination],
    ["Rows written", exactCount(job.rows)],
    ["File bytes", job.bytes === null ? "Waiting for writer count" : exactCount(job.bytes) + " bytes"],
    ["Started", new Date(job.startedAtMs).toLocaleString()],
    ["Elapsed", time(job.elapsedMs)],
    ["Local run record", labelsOf(job)[0]],
  ];
  return (
    <TableDialog
      title="Export job details"
      subtitle={nameOf(job.destination) + " · " + job.id}
      guide="exports" className="export-dialog"
      close={() => store.setDetails(null)}
      footer={
        <>
          {buttons(job, store)}
          <button className="td-primary" onClick={() => store.setDetails(null)}>
            Done
          </button>
        </>
      }
    >
      <Phase job={job} />
      <dl className="ex-facts">
        {list.map(([key, val]) => (
          <Fragment key={key}>
            <dt>{key}</dt>
            <dd>{val}</dd>
          </Fragment>
        ))}
      </dl>
      {transactionNote(job) && <p className="ex-hint">{transactionNote(job)}</p>}
      {job.message && <p className="ex-hint">{job.message}</p>}
      {store.actionErrors[job.id] && (
        <p role="status" className="ex-error">
          {store.actionErrors[job.id]}{" "}
          <button disabled={store.busy.includes(job.id)} onClick={() => void store.checkJob(job.id)}>
            Check job status
          </button>
        </p>
      )}
    </TableDialog>
  );
}
