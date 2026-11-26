import { Fragment, useEffect, useId, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import type { PrivateDraftDocument } from "../../../packages/contracts/src/index";
import { MAX_PRIVATE_DRAFT_BYTES } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { savedTime } from "./private-draft-library-view";
import { draftErrorMessage } from "./private-draft-native";
import type { PrivateDraftSession } from "./private-draft-session";
import "./private-draft-strip.css";

type Mode = "keep" | "compare";
type Copy = { status: "loading" } | { status: "ready"; document: PrivateDraftDocument | null }
  | { status: "failed"; message: string };

function ComparisonText({ title, detail, source, other, device }: {
  title: string; detail: string; source: string; other: string; device?: boolean;
}) {
  // Keep line highlighting bounded. A large retained query fits in one text node.
  const parts = source.length <= 32000 && other.length <= 32000 ? source.split(/(\r\n|\n|\r)/, 481) : [];
  const theirs = parts.length > 0 && parts.length < 481 ? other.split(/(\r\n|\n|\r)/, 481) : [];
  const changes = new Set<number>();
  if (theirs.length) {
    for (let index = 0; index < parts.length; index += 2) {
      if (parts[index] !== theirs[index] || parts[index + 1] !== theirs[index + 1]) changes.add(index / 2 + 1);
    }
  }
  const differences = useId();
  const truncated = source.length > MAX_PRIVATE_DRAFT_BYTES;
  return <section className={device ? "draft-side draft-side-device" : "draft-side"}>
    <h3>{title}</h3><p>{detail}</p>
    {changes.size > 0 && <span className="draft-sr-only" id={differences}>Changes on lines {Array.from(changes).join(", ")}.</span>}
    <pre aria-label={title + " SQL"} aria-describedby={changes.size > 0 ? differences : undefined} tabIndex={0}><code>{theirs.length ?
      parts.map((part, index) => {
        if (index % 2 !== 0) return <Fragment key={index}>{part}</Fragment>;
        return <span key={index} className={changes.has(index / 2 + 1) ? "draft-line-changed" : undefined}>{part}</span>;
      }) : source.slice(0, MAX_PRIVATE_DRAFT_BYTES)}</code></pre>
    {truncated && <small>Showing the first {MAX_PRIVATE_DRAFT_BYTES.toLocaleString()} characters.</small>}
  </section>;
}

function RetentionDialog({ session, mode, close }: { session: PrivateDraftSession; mode: Mode; close: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const backToEditor = useRef(false);
  const heading = useId(), description = useId();
  const compare = mode === "compare";
  const [copy, setCopy] = useState<Copy>({ status: "loading" });
  const [refresh, setRefresh] = useState(0);
  useLayoutEffect(() => {
    const panel = dialog.current!;
    const tab = panel.closest(".sql-document");
    const previous = document.activeElement;
    panel.showModal();
    cancel.current?.focus({ preventScroll: true });
    return () => {
      panel.close();
      if (!tab?.isConnected || tab.closest("[hidden]") || !tab.getClientRects().length) return;
      if (!backToEditor.current && previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) {
        previous.focus({ preventScroll: true });
      } else tab.querySelector<HTMLElement>(".monaco-editor textarea")?.focus({ preventScroll: true });
    };
  }, []);
  useEffect(() => {
    if (!compare) return;
    let current = true;
    setCopy({ status: "loading" });
    void session.compare().then(
      document => { if (current) setCopy({ status: "ready", document }); },
      error => { if (current) setCopy({ status: "failed", message: draftErrorMessage(error, "The device copy could not be read.") }); },
    );
    return () => { current = false; };
  }, [session, compare, refresh]);
  const title = session.snapshot().saved?.title ?? session.title;
  function confirm() {
    backToEditor.current = true;
    close();
    session.keep(compare);
  }
  return <dialog ref={dialog} className={"sql-dialog draft-save-dialog" + (compare ? " draft-comparison" : "")}
    aria-labelledby={heading} aria-describedby={description} onCancel={event => { event.preventDefault(); close(); }}>
    <header><Icon name={compare ? "warning" : "file"} /><h2 id={heading}>
      {compare ? "Device copy changed" : "Keep draft on this device?"}</h2></header>
    <div className="draft-dialog-body">
      <p id={description}>{compare ? `Saving paused for ${title}. Keeping a separate copy saves your editor text as a new draft.` :
        "Anyone using your device account can read this SQL. DataStratum stores it locally and automatically saves later edits for this profile revision."}</p>
      {compare ? <>
        <div className="draft-compare-grid">
          <ComparisonText title="Your editor text" detail="Unsaved changes" source={session.source}
            other={copy.status === "ready" ? copy.document?.source ?? "" : session.source} />
          {copy.status === "loading" ? <p role="status">Reading the device copy…</p> :
            copy.status === "failed" ? <div role="status"><p>{copy.message}</p><button type="button"
              className="text-action" onClick={() => setRefresh(value => value + 1)}>Retry reading</button></div> :
            copy.document ? <ComparisonText device title="Device copy" detail={"Saved " + savedTime(copy.document.summary.updatedAtMs)}
              source={copy.document.source} other={session.source} /> : <p>The original device copy was removed.</p>}
        </div>
      </> : <dl className="draft-retention-facts">
        <div><dt>Saved</dt><dd>Exact SQL text, including typed literals and comments.</dd></div>
        <div><dt>Excluded</dt><dd>Bound parameter values, results, query history and transaction state.</dd></div>
      </dl>}
      <p className="draft-dialog-scope"><Icon name="laptop"/><span>{title} · {session.target.connectionName} /
        {" "}{session.target.database} · revision {session.target.connectionRevision}</span></p>
    </div>
    <footer><button className="sql-button" type="button" ref={cancel}
      onClick={() => { backToEditor.current = compare; close(); }}>{compare ? "Return to editing" : "Cancel"}</button>
      <button className="sql-button sql-primary" type="button" onClick={confirm}>
        {compare ? "Keep separate copy" : "Keep draft"}</button></footer>
  </dialog>;
}

export function PrivateDraftStrip({ session, available, visible }: {
  session: PrivateDraftSession; available: boolean; visible: boolean;
}) {
  const { phase, saved, message } = useSyncExternalStore(session.subscribe, session.snapshot);
  const [sheet, setSheet] = useState<{ owner: PrivateDraftSession; mode: Mode } | null>(null);
  const launcher = session.target.environmentLaunched;
  const currentSheet = available && visible && sheet?.owner === session
    && ((sheet.mode === "keep" && phase === "temporary" && !launcher) || (sheet.mode === "compare" && phase === "conflict")) ? sheet : null;
  useLayoutEffect(() => { if (sheet && !currentSheet) setSheet(null); }, [sheet, currentSheet]);
  const when = saved ? savedTime(saved.updatedAtMs) : "";
  const status = {
    temporary: launcher ? "Temporary editor · a saved profile is required to keep a draft." : "This tab only",
    waiting: "Changes waiting to save…", saving: "Saving to this device…",
    saved: "Saved on this device" + (when ? " at " + when : ""),
    failed: "Save failed. " + (when ? "Last confirmed at " + when + "." : "No device copy confirmed."),
    unknown: "Save status unknown. Check the device copy.",
    conflict: "Device copy changed. Your editor text is still here.",
  }[phase];
  const action = phase === "temporary" && !launcher ? "Keep draft on this device…" :
    phase === "conflict" ? "Compare copies…" : phase === "failed" ? "Retry save" : phase === "unknown" ? "Check device copy" : null;
  function act() {
    if (!available || !visible) return;
    if (phase === "temporary" || phase === "conflict") setSheet({ owner: session, mode: phase === "temporary" ? "keep" : "compare" });
    else if (phase === "failed") session.retry();
    else if (phase === "unknown") void session.check();
  }
  return <div className="draft-save-strip" data-phase={phase} aria-label="Private draft">
    <span className="draft-file-icon"><Icon name="file"/></span>
    <div className="draft-save-info"><strong>{saved?.title ?? session.title}</strong>
      <p role="status">{status}{message && <span className="draft-save-detail"> {message}</span>}</p></div>
    {action && <button type="button" className="text-action draft-save-action" onClick={act} disabled={!available}
      aria-haspopup={phase === "temporary" || phase === "conflict" ? "dialog" : undefined}>{action}</button>}
    {currentSheet && <RetentionDialog mode={currentSheet.mode} session={session} close={() => setSheet(null)}/>}
  </div>;
}
