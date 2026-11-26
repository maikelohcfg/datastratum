import { memo, useRef, type KeyboardEvent, type ReactNode } from "react";
import type { MongoAggregateResult, MongoAggregateSpec, MongoDesktopError } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { MongoIcon } from "./mongo-collection";
import { canonicalTokens } from "./mongo-canonical";

// Split long multi-member BSON expressions while keeping wrappers such as $numberLong on one line.
function wrappedContainers(tokens: string[]) {
  const containers: { start: number; position: number; multiple: boolean }[] = [], wrapped = new Set<number>();
  let position = 0;
  for (const [i, token] of tokens.entries()) {
    if (token === "{" || token === "[") containers.push({ start: i, position, multiple: false });
    else if (token === "," && containers.length) containers[containers.length - 1].multiple = true;
    else if (token === "}" || token === "]") {
      const frame = containers.pop();
      if (frame && i > frame.start + 1 && (frame.start === 0 || frame.multiple && position - frame.position > 68)) wrapped.add(frame.start);
    }
    position += token.length + 1;
  }
  return wrapped;
}

// Keep native tokens in their original order, including integer-like document field names.
// Large canonical results render directly to avoid creating a span for each token.
export const AggregateJson = memo(function AggregateJson({ text, id, label }: { text: string; id: string; label: string }) {
  const pieces: ReactNode[] = [];
  const tokens = canonicalTokens(text);
  if (tokens) {
    const wrapped = wrappedContainers(tokens), frames: boolean[] = [];
    let depth = 0;
    const newline = () => "\n" + "  ".repeat(Math.min(depth, 60));
    for (const [i, token] of tokens.entries()) {
      const open = token === "{" || token === "[", close = token === "}" || token === "]";
      const previous = tokens[i - 1], afterOpen = previous === "{" || previous === "[";
      if (close) {
        const split = frames.pop();
        if (split) { depth--; pieces.push(newline()); }
        else if (token === "}" && !afterOpen) pieces.push(" ");
      } else if (afterOpen || previous === ",") {
        if (frames.at(-1)) pieces.push(newline());
        else if (previous !== "[") pieces.push(" ");
      } else if (previous === ":") pieces.push(" ");
      const cls = token.startsWith('"') ? tokens[i + 1] === ":" ? token.startsWith('"$') ? "op" : "key" : "val"
        : /^(null|true|false)$/.test(token) ? "const" : "";
      pieces.push(cls ? <span key={i} className={"agg-json-" + cls}>{token}</span> : token);
      if (open) { frames.push(wrapped.has(i)); if (wrapped.has(i)) depth++; }
    }
  }
  return <pre id={id} aria-label={label}>{pieces.length ? pieces : text}</pre>;
});

export type RunCapture = { id: string; number: number; spec: MongoAggregateSpec; pipeline: string; sessionId?: string };
export type AggregatePhase = "idle" | "running" | "cancelling" | "cancelled" | "completed" | "failed" | "stale";
const bounds = {
  byte_limit: "The 1 MiB result page is full. Only the preceding complete documents are available.",
  document_too_large: "The next output document exceeds the 256 KiB BSON cap or the 1 MiB encoded page limit. The run stopped before it.",
  unrepresentable: "The next BSON document cannot be represented faithfully. The preceding documents remain available.",
};

function TypeChip({ type }: { type: string }) {
  return <span className="mg-type" data-group={["Int32", "Int64", "Double", "Decimal128"].includes(type) ? "number" : type === "ObjectId" ? "id" : ""}>{type}</span>;
}

export function AggregateResults({ phase, capture, result, draftChanged, selected, select, reason, cancelMessage, cancellationRace, viewPipeline, reopen }: {
  phase: AggregatePhase; capture: RunCapture | null; result: MongoAggregateResult | null; draftChanged: boolean; selected: number;
  select: (index: number) => void; reason: MongoDesktopError | null; cancelMessage: string; cancellationRace: boolean;
  viewPipeline: () => void; reopen: () => void;
}) {
  const grid = useRef<HTMLTableElement>(null);
  const rows = result?.rows ?? [], row = rows[selected], partial = result && result.end !== "complete" ? bounds[result.end] : "";
  const draftNotice = draftChanged && capture
    ? (result ? "Draft changed. These results belong to Run " : "The draft changed after Run ") + capture.number + "."
    : "";
  const notice = [draftNotice, cancellationRace && "MongoDB completed the run before cancellation took effect.",
    partial, cancelMessage].filter(Boolean).join(" ");
  const denied = reason?.kind === "permission_denied";
  const label = { idle: "Not run", running: "Running", cancelling: "Cancelling", cancelled: "Cancelled", stale: "Session changed",
    completed: partial ? "Partial result" : "Completed", failed: "Failed" }[phase];
  const copy = {
    idle: ["Pipeline has not run", "Review the stages, then choose Run pipeline."],
    running: ["Running aggregation…", "Waiting for the current aggregation session."],
    cancelling: ["Cancellation requested…", "Waiting for the native operation to finish."],
    cancelled: ["Run cancelled", "The native operation confirmed cancellation. Run explicitly to start again."],
    stale: ["Aggregation session changed", "Reopen the original target before running this draft again."],
    failed: [denied ? "Aggregation permission denied" : reason?.kind === "timeout" ? "Aggregation timed out" : "Aggregation failed",
      reason?.code === 13 && denied ? "MongoDB returned server code 13 (Unauthorized)." : (reason?.message ?? "The native aggregation could not be completed.") +
      (reason?.code != null ? " · Server code " + reason.code : "")],
    completed: partial ? ["Read stopped before the first group", "No complete output document was retained."]
      : ["No groups returned", "No input documents matched this pipeline."],
  }[phase];
  function pick(index: number) {
    select(index); grid.current?.querySelectorAll<HTMLButtonElement>("button")[index]?.focus({ preventScroll: true });
  }
  function keys(event: KeyboardEvent) {
    const next = event.key === "Home" ? 0 : event.key === "End" ? rows.length - 1 : event.key === "ArrowDown"
      ? Math.min(selected + 1, rows.length - 1) : event.key === "ArrowUp" ? Math.max(selected - 1, 0) : null;
    if (next !== null) { event.preventDefault(); pick(next); }
  }
  return <section className="agg-pane agg-results" id="agg-results" aria-label="Aggregation results">
    <header className="agg-pane-head"><div className="agg-result-title"><h2 id="aggregation-results-title" tabIndex={-1}>Results</h2>
      <span className="agg-badge" role="status" data-tone={phase === "failed" ? "error" : partial || phase === "stale" || phase === "cancelled" ? "warn" : "info"}>{label}</span></div>
      {capture && <span className="agg-context" title={capture.id + (capture.sessionId ? " · " + capture.sessionId : "")}>Run {capture.number}{capture.sessionId && " · " + capture.sessionId}</span>}</header>
    {notice && <div className="agg-notice" data-warning={!!partial}>
      <Icon name={partial ? "warning" : "message"} /><span role="status" aria-label={notice}>{notice}</span></div>}
    <div className="agg-result-body">
      {row ? <><div className="agg-grid"><table aria-label="Typed aggregation output" onKeyDown={keys} ref={grid}>
        <thead><tr><th scope="col">#</th><th scope="col">_id</th><th scope="col">count</th></tr></thead>
        <tbody>{rows.map((r, i) => {
          const preview = r.key.length > 80 ? r.key.slice(0, 79) + "…" : r.key;
          return <tr key={i} data-selected={i === selected}><td>{i + 1}</td><td><div className="agg-cell">
            <button aria-label={"Inspect group " + (i + 1) + ", " + r.keyType + " " + preview} aria-pressed={i === selected}
              tabIndex={i === selected ? 0 : -1} onClick={() => pick(i)}>{preview}</button><TypeChip type={r.keyType}/></div></td>
            <td><div className="agg-cell"><code>{r.count}</code><TypeChip type="Int64"/></div></td></tr>;
        })}</tbody></table></div>
        <aside className="agg-detail" aria-label="Selected output document"><header><h3>Output document {selected + 1}</h3><small>Canonical Extended JSON</small></header>
          <AggregateJson text={row.canonicalExtendedJson} id="aggregation-output" label="Canonical Extended JSON output"/>
          {row.keyType === "Null" && <p>{capture?.spec.groupField === null ? "One group for all matching input documents." : "MongoDB groups missing fields and BSON nulls under this null key."}</p>}
        </aside></> : <div className="agg-empty">
        {phase === "stale" || phase === "failed" ? <Icon name={phase === "stale" ? "session" : denied ? "shield" : "warning"} /> : <MongoIcon name={phase === "completed" ? "filter" : "pipeline"} />}
        <h3>{copy[0]}</h3><p>{copy[1]}</p>{phase === "stale" && <button className="mg-button" onClick={reopen}>Reopen aggregation</button>}</div>}
    </div>
    <footer className="agg-foot"><span>{result && capture ? rows.length + (rows.length === 1 ? " group" : " groups") + " returned · Output limit " + capture.spec.limit
      : phase === "stale" ? "Earlier output cleared" : phase === "running" || phase === "cancelling" ? "Awaiting outcome" : ""}</span>
      {capture && <button className="text-action" onClick={viewPipeline}>View run pipeline</button>}</footer>
  </section>;
}
