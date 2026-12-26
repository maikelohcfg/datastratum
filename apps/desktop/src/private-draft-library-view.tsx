import { Fragment, useId, useLayoutEffect, useRef, type ReactNode } from "react";
import type { PrivateDraftDocument, PrivateDraftSummary } from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import type { Target } from "./native";

const clock = new Intl.DateTimeFormat(undefined, { hour: "numeric", minute: "2-digit" });
const date = new Intl.DateTimeFormat(undefined, { year: "numeric", month: "short", day: "numeric" });

export function dayLabel(timestamp: number) {
  const start = new Date();
  const day = new Date(timestamp).toDateString();
  if (day === start.toDateString()) return "Today";
  start.setDate(start.getDate() - 1);
  return day === start.toDateString() ? "Yesterday" : date.format(timestamp);
}
export function savedTime(timestamp: number) {
  return clock.format(timestamp);
}

// Highlight the small read-only preview with React text nodes. Larger sources
// still display their exact full text without creating thousands of DOM nodes.
const tokens =
  /--[^\r\n]*|'(?:''|[^'])*'|"(?:""|[^"])*"|:[a-z_]\w*|\b(?:SELECT|FROM|WHERE|AND|OR|ORDER|BY|LIMIT|OFFSET|ASC|DESC|UPDATE|SET|INSERT|INTO|VALUES|DELETE|MERGE|USING|ON|WHEN|THEN|RETURNING|WITH|AS|JOIN|INNER|LEFT|RIGHT|FULL|GROUP|HAVING|DISTINCT|COUNT|SUM|IS|NOT|NULL)\b|\b\d+(?:\.\d+)?\b/gi;
function highlight(line: string) {
  const result: ReactNode[] = [];
  let end = 0;
  for (const match of line.matchAll(tokens)) {
    const word = match[0];
    const style = word.startsWith("--")
      ? "comment"
      : /^['\d]/.test(word)
        ? "literal"
        : word.startsWith(":")
          ? "parameter"
          : word.startsWith('"')
            ? ""
            : "keyword";
    result.push(
      line.slice(end, match.index),
      style ? (
        <span className={"private-sql-" + style} key={match.index}>
          {word}
        </span>
      ) : (
        word
      ),
    );
    end = match.index + word.length;
  }
  result.push(line.slice(end));
  return result;
}
function SavedSql({ source, numberOfLines }: { source: string; numberOfLines: number }) {
  if (!source) {
    return (
      <pre
        className="history-sql private-empty-source"
        aria-label="Saved SQL text"
        aria-description="Empty SQL text"
        tabIndex={0}
      >
        {source}
      </pre>
    );
  }
  if (source.length > 32000 || numberOfLines > 400) {
    return (
      <pre className="history-sql private-large-sql" aria-label="Saved SQL text" tabIndex={0}>
        {source}
      </pre>
    );
  }
  return (
    <pre className="history-sql private-sql" aria-label="Saved SQL text" tabIndex={0}>
      <code>
        {source.split(/(\r\n|\r|\n)/).map((part, index) =>
          index % 2 ? (
            part
          ) : (
            <span className="history-code-line" data-line={index / 2 + 1} key={index}>
              {highlight(part)}
            </span>
          ),
        )}
      </code>
    </pre>
  );
}
export function DraftDetails({
  document,
  earlier,
  open,
}: {
  document: PrivateDraftDocument;
  earlier: boolean;
  open: boolean;
}) {
  const { summary, source } = document;
  const count = (source.match(/\r\n|\r|\n/g)?.length ?? 0) + 1;
  return (
    <>
      <div className="history-detail-top">
        <span className="history-file">
          <Icon name="file" />
        </span>
        <h2>{summary.title}</h2>
      </div>
      <p className="history-time">
        Last saved {date.format(summary.updatedAtMs)} at {savedTime(summary.updatedAtMs)} ·{" "}
        {earlier ? "Original revision" : "Revision"} {summary.connectionRevision}
      </p>
      <div className="private-source">
        <div className="history-section-title">
          <h3>Saved SQL</h3>
          <small>
            {count} {count === 1 ? "line" : "lines"}
          </small>
        </div>
        <SavedSql source={source} numberOfLines={count} />
      </div>
      <p className="history-privacy">
        <Icon name="shield" />
        Exact editor text, including comments and literals.
      </p>
      <div className="private-resume">
        <Icon name="session" />
        <div>
          <h3>
            {earlier
              ? "Earlier connection settings"
              : open
                ? "Already open in this workspace"
                : "Resume in a fresh editor"}
          </h3>
          <p>
            {earlier
              ? "You can copy this SQL or remove it from this device. This draft belongs to revision " +
                summary.connectionRevision +
                "."
              : open
                ? "Return to the editor with its current text and session."
                : "The SQL opens unsent. Parameter values and results start empty, and the transaction starts idle."}
          </p>
        </div>
      </div>
    </>
  );
}

export function DraftDialog({
  mode,
  document,
  target,
  onClose,
  onRemove,
}: {
  mode: "remove" | "copy";
  document: PrivateDraftDocument;
  target: Target;
  onClose: () => void;
  onRemove: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const cancel = useRef<HTMLButtonElement>(null);
  const text = useRef<HTMLTextAreaElement>(null);
  const title = useId();
  const description = useId();
  useLayoutEffect(() => {
    const element = dialog.current!;
    const previous = window.document.activeElement;
    element.showModal();
    if (mode === "copy") {
      text.current?.focus();
      text.current?.select();
    } else cancel.current?.focus();
    return () => {
      element.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length)
        previous.focus({ preventScroll: true });
    };
  }, [mode]);
  return (
    <dialog
      className="sql-dialog history-dialog private-dialog"
      ref={dialog}
      aria-labelledby={title}
      aria-describedby={description}
      onCancel={event => {
        event.preventDefault();
        onClose();
      }}
    >
      <header>
        <h2 id={title}>{mode === "remove" ? "Remove this private draft?" : "Copy saved SQL"}</h2>
      </header>
      <p id={description}>
        {mode === "remove"
          ? "This deletes the saved SQL for this profile revision. An open editor keeps its current text as a temporary draft."
          : "Use your system Copy command on the selected text."}
      </p>
      <p className="history-scope">
        {document.summary.title} · {target.connectionName} · revision {document.summary.connectionRevision}
      </p>
      {mode === "copy" && (
        <textarea
          ref={text}
          className="private-copy-text"
          aria-label="SQL to copy"
          readOnly
          value={document.source}
          onCopy={event => {
            const field = event.currentTarget;
            if (field.selectionStart === 0 && field.selectionEnd === field.value.length) {
              // A textarea normalizes line endings for editing. A deliberate
              // full-document copy still transfers the original PostgreSQL text.
              event.clipboardData.setData("text/plain", document.source);
              event.preventDefault();
            }
          }}
        />
      )}
      <footer>
        <button className="sql-button" type="button" ref={cancel} onClick={onClose}>
          {mode === "remove" ? "Cancel" : "Done"}
        </button>
        {mode === "remove" && (
          <button className="sql-button history-danger" type="button" onClick={onRemove}>
            Remove draft
          </button>
        )}
      </footer>
    </dialog>
  );
}

export function DraftRow({
  row,
  group,
  open,
  selected,
  tabStop,
  earlier,
  disambiguate,
  onClick,
  onKey,
  refButton,
}: {
  row: PrivateDraftSummary;
  group: string | null;
  open: boolean;
  selected: boolean;
  tabStop: boolean;
  earlier: boolean;
  disambiguate: boolean;
  onClick: () => void;
  onKey: React.KeyboardEventHandler<HTMLButtonElement>;
  refButton: (button: HTMLButtonElement | null) => void;
}) {
  return (
    <Fragment>
      {group && (
        <div className="history-day" aria-hidden="true">
          {group}
        </div>
      )}
      <button
        className="history-row private-row"
        type="button"
        role="option"
        aria-label={[
          row.title,
          dayLabel(row.updatedAtMs),
          savedTime(row.updatedAtMs),
          disambiguate && "ID " + row.id.slice(-8),
          earlier ? "Revision " + row.connectionRevision : open && "Open in editor",
        ]
          .filter(Boolean)
          .join(", ")}
        aria-selected={selected}
        tabIndex={tabStop ? 0 : -1}
        onClick={onClick}
        onKeyDown={onKey}
        ref={refButton}
      >
        <span className="private-file">
          <Icon name="code" />
        </span>
        <span className="private-row-text">
          <strong>{row.title}</strong>
          <span className="private-row-facts">
            <time dateTime={new Date(row.updatedAtMs).toISOString()}>{savedTime(row.updatedAtMs)}</time>
            {disambiguate && <span>ID {row.id.slice(-8)}</span>}
            {earlier ? (
              <span>Revision {row.connectionRevision}</span>
            ) : (
              open && (
                <span className="private-row-open">
                  <Icon name="session" />
                  Open in editor
                </span>
              )
            )}
          </span>
        </span>
      </button>
    </Fragment>
  );
}
