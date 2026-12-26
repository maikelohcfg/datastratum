import { type Ref, useId, useLayoutEffect, useRef } from "react";
import type {
  DiagramObjectRef, MovementReceipt, MovementReview, MovementTableRequest, MovementWriteMode,
} from "../../../packages/contracts/src/index";
import { type ObjectKind, writeModeDescription, writeModes } from "./data-movement-tables";
import { environmentName, objectKind, production, useEndpointName } from "./movement-endpoints";
import { objectKey, objectName } from "./use-movement-catalog";

export const reviewBlocked = (review: MovementReview) => !!review.issues.length || !!review.tables?.some(table => table.issues.length);

function planCount(tables: MovementTableRequest[], kind: ObjectKind) {
  const modes = (Object.keys(writeModes) as MovementWriteMode[]).flatMap(mode => {
    const count = tables.filter(table => table.writeMode === mode).length;
    return count ? [`${count} ${writeModes[mode][0]}`] : [];
  });
  return [`${tables.length} ${kind}${tables.length === 1 ? "" : "s"} in the reviewed plan`, ...modes].join(" · ");
}

export function ConfirmTransfer({ review, repair, prior, endpointStatus, cancel, apply }: { review: MovementReview; repair?: DiagramObjectRef;
  prior: MovementReceipt | null; endpointStatus: string; cancel: () => void; apply: () => void }) {
  const endpointName = useEndpointName();
  const dialog = useRef<HTMLDialogElement>(null);
  const back = useRef<HTMLButtonElement>(null);
  const titleId = useId();
  useLayoutEffect(() => {
    const element = dialog.current;
    const previous = document.activeElement;
    if (!element) return;
    element.showModal();
    back.current?.focus({ preventScroll: true });
    return () => {
      if (element.open) element.close();
      if (previous instanceof HTMLElement && previous.isConnected && !previous.closest("[hidden], [inert]") && !previous.matches(":disabled")) {
        previous.focus({ preventScroll: true });
      }
    };
  }, []);
  const migration = review.request.mode === "migrate";
  const resume = !!review.request.resumeFrom;
  const kind = objectKind(review.source.engine);
  const tables = review.tables?.map(row => row.table) ?? review.request.tables;
  const matchKeys = new Map(review.tables?.map(row => [objectKey(row.table.source), row.matchColumns] as const));
  const activeTables = tables?.filter(table => table.action !== "skip");
  const repaired = repair && tables?.find(table => objectKey(table.source) === objectKey(repair));
  const skipped = tables?.filter(table => table.action === "skip") ?? [];
  const verified = new Set(prior?.tables?.filter(table => table.phase === "verified").map(table => objectKey(table.source)));
  return <dialog className={`xf-dialog${repair ? " movement-repair-dialog" : ""}`} ref={dialog} aria-labelledby={titleId} onCancel={event => { event.preventDefault(); cancel(); }}>
    <h2 id={titleId}>{repair ? "Continue this transfer?" : resume ? "Resume this transfer?" : migration ? "Apply schema and copy data?" : "Copy data to this destination?"}</h2>
    <dl>
      <dt>Source</dt><dd>{endpointName(review.source)}<small>{environmentName(review.source)}{!tables && ` · ${review.request.sourceObjects.map(objectName).join(", ")}`}</small></dd>
      <dt>Destination</dt><dd>{endpointName(review.destination)}<small className="movement-environment" data-production={production(review.destination)}>
        {environmentName(review.destination)}{review.request.destinationObject ? ` · ${objectName(review.request.destinationObject)}` : ""}</small></dd>
    </dl>
    {activeTables ? <>
      <p>{planCount(activeTables, kind)}.</p>
      {skipped.length > 0 && <p>{skipped.length} {kind}{skipped.length === 1 ? "" : "s"} skipped · {skipped.map(table => objectName(table.source)).join(", ")}</p>}
      {repaired && <div className="movement-repair-summary">
        {repaired.action === "skip" ? <p>Skip <code>{objectName(repaired.source)}</code> in this transfer.</p>
          : <p><strong>{objectName(repaired.source)} → {repaired.destination && objectName(repaired.destination)}</strong>
            <br/>{writeModes[repaired.writeMode][0]}{matchKeys.get(objectKey(repaired.source))?.length
              ? ` · Match key ${matchKeys.get(objectKey(repaired.source))?.join(", ")}` : ""}</p>}
        {verified.size > 0 && <p>{verified.size} previously verified {kind}{verified.size === 1 ? "" : "s"} will be checked before continuing.</p>}
      </div>}
      <ol className="movement-confirm-tables" tabIndex={repair ? 0 : undefined} aria-label={repair ? "Reviewed table plan" : undefined}>{activeTables.map(table => {
        const key = objectKey(table.source);
        const matchKey = matchKeys.get(key);
        return <li key={key}>
        <strong>{objectName(table.source)} → {table.destination && objectName(table.destination)}</strong>
        <small>{table.action === "create" ? `Create ${kind} · ` : ""}{writeModes[table.writeMode][0]} · {writeModeDescription(table.writeMode, kind)}</small>
        {!!matchKey?.length && <small>Match key · {matchKey.join(", ")}</small>}
        {repair && verified.has(key) && <small>Previously verified · no writes planned</small>}
        </li>;
      })}</ol>
    </> : <p>{migration ? "This creates the reviewed objects and copies their data." : "This appends rows to the selected object. Existing identifiers cause a conflict."} The desktop checks each acknowledged write with a fresh destination read.</p>}
    {endpointStatus && <p role="status">{endpointStatus}</p>}
    <footer><button type="button" ref={back} className="xf-btn" onClick={cancel}>Back to review</button>
      <button type="button" className="xf-btn primary" disabled={!!endpointStatus} onClick={apply}>{repair ? "Continue transfer" : resume ? "Resume transfer" : migration ? "Migrate schema and data" : "Start copy"}</button></footer>
  </dialog>;
}

export function ReviewSummary({ review, current, summary }: {
  review: MovementReview; current: boolean; summary: Ref<HTMLElement>;
}) {
  const endpointName = useEndpointName();
  const title = useId();
  const description = useId();
  const tables = review.tables?.map(row => row.table) ?? review.request.tables;
  const included = tables?.filter(table => table.action !== "skip");
  const issues = new Set(review.issues);
  for (const table of review.tables ?? []) {
    for (const message of table.issues) issues.add(`${objectName(table.table.source)}. ${message}`);
  }
  // Orca on WebKitGTK skips focus events on headings. Name the review
  // region with its heading and announce the destination on entry.
  return <section ref={summary} tabIndex={-1} aria-labelledby={title} aria-describedby={description}
    className={`xf-notice movement-review-summary${issues.size ? " warn" : ""}`}>
    <h2 id={title} aria-describedby={description}>
      {issues.size ? "Review needs attention" : current ? "Review ready" : "Review needs updating"}
    </h2>
    <p id={description}>Destination · {endpointName(review.destination)} · <strong className="movement-environment" data-production={production(review.destination)}>
      {environmentName(review.destination)}
    </strong>
      {tables && included && <><br/>{planCount(included, objectKind(review.source.engine))}
        {tables.length > included.length && ` · ${tables.length - included.length} skipped`}</>}
    </p>
    {!!issues.size && <ul>{[...issues].map(issue => <li key={issue}>{issue}</li>)}</ul>}
  </section>;
}
