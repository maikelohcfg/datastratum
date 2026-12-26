import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type {
  MovementEndpoint, MovementEndpointId, MovementHistory, MovementReceipt, MovementTableReceipt,
} from "../../../packages/contracts/src/index";
import type { ObjectKind } from "./data-movement-tables";
import { movement, movementError } from "./data-movement-native";
import { EndpointSelect } from "./movement-endpoints";
import { endpointKey, objectKey, objectName } from "./use-movement-catalog";

const phase = {
  running: "Running", verified: "Verified", failed: "Failed", partial: "Partial", stopped: "Stopped",
  outcome_unknown: "Outcome unknown",
} satisfies Record<MovementReceipt["phase"], string>;

const tablePhase = { ...phase, pending: "Pending", skipped: "Skipped" };
const rowCount = (value: string) => BigInt(value).toLocaleString();
const counts = [
  ["rowsInserted", "Inserted"], ["rowsUpdated", "Updated"], ["rowsSkipped", "Skipped"], ["rowsVerified", "Verified"],
] as const;

// Background reads must leave Stop available. A foreground action supersedes
// the in-flight read even when both native replies arrive in the same render.
export function useReceiptPolling(receipt: MovementReceipt | null, paused: boolean,
  update: (receipt: MovementReceipt) => void, fail: (message: string) => void) {
  const pending = useRef<symbol | null>(null);
  useEffect(() => {
    if (paused || receipt?.phase !== "running") return;
    const ticket = Symbol();
    pending.current = ticket;
    const timer = window.setTimeout(async () => {
      if (pending.current !== ticket) return;
      try {
        const latest = await movement.status(receipt.id);
        if (pending.current !== ticket) return;
        if (latest) update(latest);
        else fail("Progress is unavailable. Read the receipt again before retrying this operation.");
      } catch (reason) {
        if (pending.current === ticket) fail(movementError(reason));
      }
    }, 450);
    return () => {
      pending.current = null;
      window.clearTimeout(timer);
    };
  }, [receipt, paused, update, fail]);
  return () => { pending.current = null; };
}

function untouchedFailure(table: MovementTableReceipt) {
  return table.phase === "failed" && [table.rowsInserted, table.rowsUpdated, table.rowsSkipped, table.rowsVerified].every(count => count === "0");
}

export function TransferReceipt({ receipt, from, to, stop, stopRequested, resume, repair, busy, kind }: {
  receipt: MovementReceipt; from?: string; to?: string; stop: () => void; stopRequested: boolean; resume?: (trigger: HTMLButtonElement) => void;
  repair?: (table: MovementTableReceipt, trigger: HTMLButtonElement) => void; busy: boolean; kind: ObjectKind }) {
  const running = receipt.phase === "running";
  const summary = useRef<HTMLElement>(null);
  const progress = useRef<HTMLSpanElement>(null);
  const title = useId();
  const focusedStop = useRef<string | null>(null);
  const issueRow = useRef<HTMLTableRowElement>(null);
  const issue = receipt.tables?.find(table => ["failed", "partial", "outcome_unknown"].includes(table.phase));
  const details = useId();
  useLayoutEffect(() => {
    // WebKit retains the scroll position of the previous plan. Reveal the
    // summary once per receipt, without following polls or taking focus back.
    const target = running ? progress.current : summary.current;
    if (!target?.getClientRects().length || target.closest("[inert], [hidden]") || document.activeElement !== document.body) return;
    target.closest(".xf-scroll")?.scrollTo({ top: 0 });
    target.focus({ preventScroll: true });
  }, [receipt.id]);
  useLayoutEffect(() => {
    // Orca ignores a heading gaining focus or changing text. Move from
    // the running status to the named result only if the user stayed on
    // progress or on the disappearing Stop button.
    if (running) return;
    const lostStop = focusedStop.current === receipt.id && document.activeElement === document.body;
    focusedStop.current = null;
    if (!lostStop && document.activeElement !== progress.current) return;
    const result = summary.current;
    if (result?.getClientRects().length && !result.closest("[inert], [hidden]"))
      result.focus({ preventScroll: true });
  }, [receipt.id, running]);
  return <section ref={summary} tabIndex={-1} aria-labelledby={title} aria-describedby={details}
    className={`xf-notice movement-receipt ${receipt.phase === "verified" ? "good" : running ? "" : "warn"}`}>
    <div className="xf-section-heading movement-heading">
      <h2 id={title} aria-describedby={details}>
        <span ref={progress} role="status" tabIndex={-1} aria-atomic="true" aria-label={phase[receipt.phase]} aria-describedby={details}>
          {phase[receipt.phase]}
        </span>
      </h2>
      {running && <button type="button" className="xf-btn" disabled={busy || stopRequested}
        onFocus={() => { focusedStop.current = receipt.id; }} onBlur={() => { focusedStop.current = null; }}
        onClick={event => {
          // Move before the button is disabled, even if the stop takes a while.
          if (document.activeElement === event.currentTarget) progress.current?.focus({ preventScroll: true });
          stop();
        }}>
        {stopRequested ? "Stop requested" : "Stop after this write"}
      </button>}
      {resume && <button type="button" className="xf-btn" onClick={event => resume(event.currentTarget)} disabled={busy}>Resume remaining tables…</button>}
    </div>
    <div id={details}>
      {from && to && <p className="movement-receipt-route"><span>From <bdi>{from}</bdi></span><span>To <bdi>{to}</bdi></span></p>}
      <p>{receipt.message}</p>
    </div>
    <dl className="xf-stats movement-stats">
      <div><dt>Rows committed</dt><dd>{rowCount(receipt.rowsCommitted)}</dd></div>
      <div><dt>Rows verified</dt><dd>{rowCount(receipt.rowsVerified)}</dd></div>
      {receipt.stepsCommitted > 0 && <div><dt>Schema steps verified</dt><dd>{receipt.stepsVerified} / {receipt.stepsCommitted}</dd></div>}
    </dl>
    {issue && <button type="button" className="xf-btn movement-locate-issue" onClick={() => {
      issueRow.current?.focus({ preventScroll: true });
      issueRow.current?.scrollIntoView({ block: "center" });
    }}>Show issue in <code>{objectName(issue.source)}</code></button>}
    {!!receipt.tables?.length && <div className="movement-receipt-table">
      <table className="xf-proof"><caption>{kind === "collection" ? "Collection" : kind === "keyspace" ? "Keyspace" : "Table"} receipts</caption><thead><tr>
        <th scope="col">Source → Destination</th><th scope="col">Outcome</th>
        {counts.map(([key, label]) => <th scope="col" className="movement-count" key={key}>{label}</th>)}
        <th scope="col" className="movement-compact-counts">Rows</th>
      </tr></thead><tbody>{receipt.tables.map(table => <tr key={objectKey(table.source)}
        ref={issue === table ? issueRow : undefined} tabIndex={issue === table ? -1 : undefined}>
        <th scope="row"><code>{objectName(table.source)}</code>{table.destination && <> → <code>{objectName(table.destination)}</code></>}</th>
        <td>{tablePhase[table.phase]}{table.message && <small>{table.message}</small>}
          {untouchedFailure(table) && (repair
            ? <button type="button" className="xf-btn movement-repair-action" disabled={busy}
                aria-label={`Repair mapping for ${objectName(table.source)}`} onClick={event => repair(table, event.currentTarget)}>Repair mapping…</button>
            : kind === "table" && !receipt.resumable && <small>A retained safe checkpoint is required to repair this mapping.</small>)}</td>
        {counts.map(([key]) => <td className="movement-count" key={key}>{rowCount(table[key])}</td>)}
        <td className="movement-compact-counts"><dl>{counts.map(([key, label]) =>
          <div key={key}><dt>{label}</dt><dd>{rowCount(table[key])}</dd></div>)}</dl></td>
      </tr>)}</tbody></table>
    </div>}
  </section>;
}

export function DestinationVerification({ receipt, endpoints, preferred, busy, verify, refresh }: {
  receipt: MovementReceipt;
  endpoints: MovementEndpoint[];
  preferred: string;
  busy: boolean;
  verify: (endpoint: MovementEndpointId) => void;
  refresh: () => void;
}) {
  const target = receipt.verificationTarget;
  const [selected, setSelected] = useState(preferred);
  if (receipt.phase !== "outcome_unknown") return null;
  if (!target) return <section className="xf-notice warn" aria-label="Destination verification unavailable">
    <h3>Destination verification unavailable</h3>
    <p>This receipt has no retained exact keys and value fingerprints for a destination check.</p>
  </section>;
  const candidates = endpoints.filter(endpoint => endpoint.engine === target.engine && endpoint.database === target.database);
  const endpoint = candidates.find(endpoint => endpointKey(endpoint) === selected);
  const observation = receipt.destinationObservation;
  return <section className="xf-panel movement-resume" aria-label="Verify destination">
    <header><h3>Verify destination</h3></header>
    <div className="xf-pad">
      <p>Read the current mapped values for the uncertain batch in <code>{target.database} · {objectName(target.object)}</code>. Verification sends no writes. The original acknowledgement stays unknown.</p>
      <EndpointSelect label="Verification destination connection" endpoints={candidates}
        value={endpoint ? selected : ""} set={setSelected} disabled={busy}/>
      {candidates.length === 0 && <p>Reconnect the original destination in this window, then refresh connections.</p>}
      <div className="xf-buttons">
        <button type="button" className="xf-btn" disabled={busy} onClick={refresh}>Refresh verification connections</button>
        <button type="button" className="xf-btn primary" disabled={busy || !endpoint}
          onClick={() => endpoint && verify(endpoint.id)}>Verify destination</button>
      </div>
      {observation && <div className="xf-notice" aria-live="polite">
        <h4>Last observed destination values</h4>
        <p><time dateTime={observation.observedAt}>{new Date(observation.observedAt).toLocaleString()}</time></p>
        <dl className="xf-stats movement-stats">
          <div><dt>Matched</dt><dd>{observation.matched.toLocaleString()}</dd></div>
          <div><dt>Different</dt><dd>{observation.different.toLocaleString()}</dd></div>
          <div><dt>Missing</dt><dd>{observation.missing.toLocaleString()}</dd></div>
        </dl>
        <p>These counts describe the uncertain batch’s destination values at the time of the check. Keyed modes use the destination’s key comparison. Existing rows, including rows skipped by Insert missing, can contribute to the counts.</p>
      </div>}
    </div>
  </section>;
}

export function RecentReceipts({ history, choose, disabled }: { history: MovementHistory[]; choose: (item: MovementHistory) => void; disabled: boolean }) {
  return <section className="xf-panel xf-receipts" aria-label="Recent operation receipts">
    <header><h3>Recent receipts</h3></header>
    {history.map(item => <button key={item.receipt.id} type="button" disabled={disabled} onClick={() => choose(item)}>
      <span>{item.source} → {item.destination}</span><span>{phase[item.receipt.phase]}</span>
    </button>)}
  </section>;
}
