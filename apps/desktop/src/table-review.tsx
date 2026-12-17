import { useState } from "react";
import type {
  TableApplyReceipt,
  TableChangeReview,
  TableDataInfo,
  TableDraft,
  TableStagedChange,
  TableVerification,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { TableDialog } from "./table-forms";
import { actionNames, identityLabel, postgresInput, safeText, safeTextLabel, safeValueLabel } from "./table-values";
import { RowChangePreview } from "./row-change-preview";

function TargetFacts({
  target,
  table,
  session = table.tabId,
}: {
  target: Target;
  table: TableDataInfo;
  session?: string;
}) {
  return (
    <dl className="td-facts">
      <div>
        <dt>Target</dt>
        <dd>
          {target.environment} · {target.host}:{target.port}
        </dd>
      </div>
      <div>
        <dt>Database role</dt>
        <dd>{table.role}</dd>
      </div>
      <div>
        <dt>Table</dt>
        <dd>
          {safeText(target.database)}.{safeText(table.schema)}.{safeText(table.name)}
        </dd>
      </div>
      <div>
        <dt>Data session</dt>
        <dd>{session}</dd>
      </div>
    </dl>
  );
}

export function ReviewDialog({
  target,
  table,
  draft,
  review,
  apply,
  close,
}: {
  target: Target;
  table: TableDataInfo;
  draft: TableDraft;
  review: TableChangeReview;
  apply: () => void;
  close: () => void;
}) {
  const [index, setIndex] = useState(0);
  const stmt = review.statements[index],
    change = draft.changes.find(c => c.id === stmt?.changeId);
  const total = review.statements.length;
  return (
    <TableDialog
      title="Review staged changes"
      subtitle={total + " " + (total === 1 ? "operation" : "operations") + " in one PostgreSQL transaction"}
      close={close}
      footer={
        <>
          <span className="td-footer-note">Expected · 1 affected row per operation</span>
          <button onClick={close}>Back to data</button>
          <button className="td-primary" onClick={apply}>
            Apply {total} {total === 1 ? "change" : "changes"}
          </button>
        </>
      }
    >
      <TargetFacts target={target} table={table} />
      <div
        className="td-op-tabs"
        role="tablist"
        aria-label="Reviewed operations"
        onKeyDown={e => {
          const next =
            e.key === "ArrowRight"
              ? (index + 1) % total
              : e.key === "ArrowLeft"
                ? (index + total - 1) % total
                : e.key === "Home"
                  ? 0
                  : e.key === "End"
                    ? total - 1
                    : null;
          if (next === null) return;
          e.preventDefault();
          setIndex(next);
          e.currentTarget.querySelectorAll<HTMLButtonElement>("button")[next]?.focus();
        }}
      >
        {review.statements.map((s, i) => {
          const c = draft.changes.find(d => d.id === s.changeId);
          return (
            <button
              role="tab"
              aria-selected={i === index}
              tabIndex={i === index ? 0 : -1}
              key={s.changeId}
              onClick={() => setIndex(i)}
            >
              {i + 1} · {c ? actionNames[c.action] : "Change"}
              {c ? " · " + identityLabel(table, c.original, c.fields) : ""}
            </button>
          );
        })}
      </div>
      {stmt && (
        <div role="tabpanel" aria-label={"Operation " + (index + 1)}>
          {change && <RowChangePreview columns={table.columns} change={change} />}
          <details className="td-statement disclosure">
            <summary>SQL and parameters</summary>
            <pre tabIndex={0} className="td-code" aria-label="Parameterized PostgreSQL">
              {stmt.sql}
            </pre>
            <h3>Bound parameters</h3>
            <div className="td-scroll">
              <table>
                <thead>
                  <tr>
                    <th>Parameter</th>
                    <th>Type</th>
                    <th>Purpose</th>
                    <th>Value</th>
                  </tr>
                </thead>
                <tbody>
                  {stmt.parameters.map((p, i) => (
                    <tr key={i}>
                      <td>${i + 1}</td>
                      <td>{p.nativeType}</td>
                      <td>{safeText(p.label)}</td>
                      <td className="td-exact">{safeTextLabel(p.value, true)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </details>
          <p className="td-help">
            Omitted insert fields use their database defaults where available. Triggers can change other fields.
          </p>
        </div>
      )}
    </TableDialog>
  );
}

export function ConflictDialog({
  table,
  target,
  change,
  receipt,
  busy,
  problem,
  rebase,
  discard,
  close,
}: {
  table: TableDataInfo;
  target: Target;
  change: TableStagedChange;
  receipt: TableApplyReceipt;
  busy: boolean;
  problem: string;
  rebase: () => void;
  discard: () => void;
  close: () => void;
}) {
  const current = receipt.currentRow,
    pre = change.original;
  const both = !!current && !!pre;
  const changed = table.columns
    .map((c, i) => ({ c, i }))
    .filter(({ c, i }) => {
      const field = change.fields.find(f => f.column === c.number);
      return (
        !!field ||
        table.keyColumns.includes(c.number) ||
        (both && postgresInput(current[i]) !== postgresInput(pre[i]))
      );
    });
  const versionChanged =
    !!receipt.originalVersion && !!receipt.currentVersion && receipt.originalVersion !== receipt.currentVersion;
  return (
    <TableDialog
      title={versionChanged ? "Resolve changed row" : "Resolve row conflict"}
      subtitle={safeText(table.schema) + "." + safeText(table.name) + " · " + identityLabel(table, pre, change.fields)}
      close={close}
      footer={
        <>
          <button onClick={close}>Back</button>
          <button disabled={busy} onClick={discard}>
            {receipt.currentRead && current ? "Use database value" : "Discard conflicting draft"}
          </button>
          <button className="td-primary" disabled={busy || !receipt.currentRead || !current} onClick={rebase}>
            Rebase draft
          </button>
        </>
      }
    >
      <TargetFacts target={target} table={table} />
      <p>
        Expected one affected row{receipt.matchedRows != null ? ", PostgreSQL reported " + receipt.matchedRows : ""}.
        The group rolled back.
      </p>
      {!pre ? (
        <p className="td-help">This insert has no captured original row. Discard it to prepare a different change.</p>
      ) : !receipt.currentRead ? (
        <p className="td-help">The independent current-row read was unavailable.</p>
      ) : !current ? (
        <p className="td-help">The row is missing or is no longer visible to this role.</p>
      ) : null}
      <div className="td-scroll">
        <table>
          <thead>
            <tr>
              <th>Field</th>
              <th>Original</th>
              <th>Current database</th>
              <th>Staged</th>
            </tr>
          </thead>
          <tbody>
            {changed.map(({ c, i }) => {
              const field = change.fields.find(f => f.column === c.number);
              return (
                <tr key={c.number}>
                  <th>{safeText(c.name)}</th>
                  <td>{pre?.[i] ? safeValueLabel(pre[i], true) : "Unavailable"}</td>
                  <td>{current?.[i] ? safeValueLabel(current[i], true) : "Unavailable"}</td>
                  <td>
                    {change.action === "delete" ? "Delete row" : field ? safeTextLabel(field.value, true) : "Unchanged"}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
      {receipt.currentVersion && <p className="td-help">Current PostgreSQL row version · {receipt.currentVersion}</p>}
      {both && <p className="td-help">Rebasing captures the current row and requires a new review before Apply.</p>}
      {problem && (
        <p className="td-form-error" role="alert">
          {problem}
        </p>
      )}
    </TableDialog>
  );
}

export function VerificationDialog({
  table,
  target,
  verification,
  changes,
  archive,
  close,
}: {
  table: TableDataInfo;
  target: Target;
  verification: TableVerification;
  changes: TableStagedChange[];
  archive: () => void;
  close: () => void;
}) {
  return (
    <TableDialog
      title="Verify current rows"
      subtitle="Fresh read on the same database target"
      close={close}
      footer={
        <>
          <button onClick={close}>Return to locked batch</button>
          <button className="td-primary" onClick={archive}>
            Archive checked batch
          </button>
        </>
      }
    >
      <TargetFacts table={table} target={target} session={verification.sessionId} />
      <p>
        Original Data session {table.tabId} lost its commit acknowledgement. These observations describe the
        independently read state. Other writers may have changed these rows.
      </p>
      {verification.observations.map((o, n) => {
        const d = changes.find(c => c.id === o.changeId);
        const fields = table.columns
          .map((c, i) => ({ c, i, field: d?.fields.find(f => f.column === c.number) }))
          .filter(({ c, field }) => !!field || table.keyColumns.includes(c.number));
        return (
          <details className="td-observation disclosure" key={o.changeId + "-" + o.keyDescription + "-" + n} open={n === 0}>
            <summary>
              {o.keyDescription} ·{" "}
              {!o.checked ? "Could not verify" : o.current ? "Row currently visible" : "Row missing or not visible"}
            </summary>
            {o.checked && d && (
              <div className="td-scroll">
                <table>
                  <thead>
                    <tr>
                      <th>Field</th>
                      <th>Original</th>
                      <th>Intended</th>
                      <th>Current</th>
                    </tr>
                  </thead>
                  <tbody>
                    {fields.map(({ c, i, field }) => (
                      <tr key={c.number}>
                        <th>{safeText(c.name)}</th>
                        <td>{d.original?.[i] ? safeValueLabel(d.original[i], true) : "No captured row"}</td>
                        <td>
                          {d.action === "delete"
                            ? "Delete row"
                            : field
                              ? safeTextLabel(field.value, true)
                              : d.action === "insert"
                                ? "Database default"
                                : "Unchanged"}
                        </td>
                        <td>{o.current?.[i] ? safeValueLabel(o.current[i], true) : "No visible row"}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </details>
        );
      })}
      <p className="td-help">The original commit outcome remains unknown.</p>
    </TableDialog>
  );
}
