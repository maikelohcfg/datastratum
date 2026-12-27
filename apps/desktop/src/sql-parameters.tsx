import { useId, useLayoutEffect, useRef, type ClipboardEvent, type KeyboardEvent } from "react";
import type { EditorParameterStatement, EditorScope } from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { Icon } from "./icons";
import { rangeLabel } from "./sql-native";
import type { SqlParameterController } from "./use-sql-parameters";
import "./sql-parameters.css";

type Field = SqlParameterController["fields"][number];
type ValueKind = Field["kind"];

const scopeOptions: { value: EditorScope; label: string }[] = [
  { value: "statement", label: "Current statement" },
  { value: "selection", label: "Selected statements" },
  { value: "all", label: "Entire tab" },
];
const kindOptions: { value: ValueKind; label: string }[] = [
  { value: "unset", label: "Not supplied" },
  { value: "text", label: "Text value" },
  { value: "empty", label: "Empty text" },
  { value: "null", label: "SQL NULL" },
];

// Browsers expose textarea positions using LF, even when a pasted binding uses CRLF.
const visibleText = (raw: string) => raw.replace(/\r\n?/g, "\n");

function rawOffset(raw: string, visibleOffset: number) {
  let offset = 0;
  for (let i = 0; i < visibleOffset && offset < raw.length; i++, offset++) {
    if (raw[offset] === "\r" && raw[offset + 1] === "\n") offset++;
  }
  return offset;
}

function preserveLineEndings(previous: string, edited: string, caret: number) {
  if (!previous.includes("\r")) return edited;
  const before = visibleText(previous);
  // The caret after the edit disambiguates insertion/deletion among repeated lines.
  let prefix = 0;
  while (prefix < caret && before[prefix] === edited[prefix]) prefix++;
  let endBefore = before.length,
    endEdited = edited.length;
  while (endBefore > prefix && endEdited > caret && before[endBefore - 1] === edited[endEdited - 1]) {
    endBefore--;
    endEdited--;
  }
  return (
    previous.slice(0, rawOffset(previous, prefix)) +
    edited.slice(prefix, endEdited) +
    previous.slice(rawOffset(previous, endBefore))
  );
}

function BindingField({
  field,
  setKind,
  setText,
}: {
  field: Field;
  setKind: SqlParameterController["setKind"];
  setText: SqlParameterController["setText"];
}) {
  const id = useId();
  const input = useRef<HTMLTextAreaElement>(null);
  const focusAfterChoice = useRef(false);
  const editable = field.kind === "unset" || field.kind === "text";
  const displayed =
    field.kind === "empty" ? "Zero characters" : field.kind === "null" ? "SQL NULL" : visibleText(field.text);
  const uses =
    field.statements.length === 1
      ? "Statement " + field.statements[0]
      : "Statements " + field.statements.join(", ");

  useLayoutEffect(() => {
    if (focusAfterChoice.current && field.kind === "text") input.current?.focus();
    focusAfterChoice.current = false;
  }, [field.kind]);

  function choose(kind: ValueKind) {
    focusAfterChoice.current = kind === "text";
    setKind(field.key, kind);
  }
  function paste(event: ClipboardEvent<HTMLTextAreaElement>) {
    const pasted = event.clipboardData.getData("text/plain");
    if (!pasted.includes("\r")) return;
    event.preventDefault();
    const area = event.currentTarget;
    const start = area.selectionStart,
      end = area.selectionEnd;
    const next =
      field.text.slice(0, rawOffset(field.text, start)) + pasted + field.text.slice(rawOffset(field.text, end));
    area.setRangeText(visibleText(pasted), start, end, "end");
    setText(field.key, next);
  }

  return (
    <div className="sql-param-field" data-error={!!field.error}>
      <div className="sql-param-field-title">
        <label htmlFor={id}>{field.key}</label>
        <small>{uses}</small>
      </div>
      <div className="sql-param-controls">
        <select
          aria-label={`Value kind for ${field.key}`}
          value={field.kind}
          aria-describedby={id + "-hint"}
          onChange={event => choose(event.currentTarget.value as ValueKind)}
        >
          {kindOptions.map(option => (
            <option key={option.value} value={option.value}>
              {option.label}
            </option>
          ))}
        </select>
        <textarea
          ref={input}
          id={id}
          aria-label={`Value for ${field.key}`}
          disabled={!editable}
          aria-invalid={!!field.error}
          aria-describedby={id + "-hint" + (field.error ? " " + id + "-error" : "")}
          aria-description="Press Shift+Enter to insert a line break."
          title="Shift+Enter inserts a line break"
          placeholder="Enter a value"
          autoCapitalize="off"
          autoCorrect="off"
          autoComplete="off"
          spellCheck={false}
          rows={Math.min(4, displayed.split("\n", 4).length)}
          value={displayed}
          onPaste={paste}
          onKeyDown={event => {
            if (!event.nativeEvent.isComposing && event.key === "Enter" && !event.shiftKey)
              event.preventDefault();
          }}
          onChange={event =>
            setText(
              field.key,
              preserveLineEndings(field.text, event.currentTarget.value, event.currentTarget.selectionStart),
            )
          }
        />
      </div>
      <div id={id + "-hint"} className="sql-param-hint">
        {field.casts.length ? (
          <>
            Cast in SQL · <code>{field.casts.map(cast => "::" + cast).join(", ")}</code>
          </>
        ) : (
          "Type from PostgreSQL context"
        )}
      </div>
      {field.error && (
        <p id={id + "-error"} className="sql-param-field-error">
          {field.error}
        </p>
      )}
    </div>
  );
}

function StatementBindings({ source, statements }: { source: string; statements: EditorParameterStatement[] }) {
  return (
    <section className="sql-param-usage" aria-label="Statement bindings">
      <h3>Statement bindings</h3>
      <ol>
        {statements.map(({ range, keys }, i) => {
          const first = source
            .slice(range.from, Math.min(range.to, range.from + 96))
            .trimStart()
            .match(/^[a-z]+/i);
          return (
            <li key={range.from}>
              <span className="sql-param-ordinal" aria-label={`Statement ${i + 1} in this scope`}>
                {String(i + 1).padStart(2, "0")}
              </span>
              <div>
                <div className="sql-param-usage-title">
                  <strong>{first?.[0].toUpperCase() ?? "SQL"}</strong>
                  <small>{rangeLabel(range.startLine, range.endLine)}</small>
                </div>
                <p>{keys.length ? keys.join("  ·  ") : "No parameters"}</p>
              </div>
            </li>
          );
        })}
      </ol>
    </section>
  );
}

export function SqlParameters({
  controller,
  name,
  target,
  editorId,
  documentId,
  hasSelection,
  onClose,
}: {
  controller: SqlParameterController;
  name: string;
  target: Target;
  editorId: string|null;
  documentId:string;
  hasSelection: boolean;
  onClose: () => void;
}) {
  const {
    mode,
    scope,
    loading,
    reason,
    error,
    source,
    statements,
    fields,
    supplied,
    totalError,
    canConfirm,
    focusRequest,
  } = controller;
  const panel = useRef<HTMLElement>(null);
  const selectScope = useRef<HTMLSelectElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const lastFocus = useRef<number | null>(null);
  const heading = useId();
  const pending = mode === "pending",
    stale = mode === "stale",
    missing = fields.length - supplied;
  const first = statements[0]?.range,
    last = statements.at(-1)?.range;
  const lines = first && last ? rangeLabel(first.startLine, last.endLine) : "";
  const estimating = controller.purpose === "estimate";
  const exporting = controller.purpose === "export";
  const scopeLabel = estimating ? "Estimate scope" : exporting ? "Export scope" : "Execution scope";
  const finalLabel = estimating ? "Estimate statement" : exporting ? "Review export" : statements.length > 1 ? `Run ${statements.length} statements` : "Run statement";

  useLayoutEffect(() => {
    const area = panel.current;
    if (!area || !area.getClientRects().length || loading || lastFocus.current === focusRequest) return;
    lastFocus.current = focusRequest;
    // A source edit or tab change can expire a review while the user is typing elsewhere.
    if (mode === "stale") return;
    const invalid = area.querySelector<HTMLTextAreaElement>(
      '.sql-param-field[data-error="true"] textarea:enabled',
    );
    const firstInput = area.querySelector<HTMLTextAreaElement>("textarea:enabled");
    const fallback = selectScope.current?.disabled ? firstInput : selectScope.current;
    const next = invalid || (mode === "setup" ? firstInput : null) ||
      (confirm.current?.disabled ? fallback : confirm.current);
    next?.focus({ preventScroll: true });
    next?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [focusRequest, loading, mode]);

  function keyDown(event: KeyboardEvent<HTMLElement>) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onClose();
    } else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
      event.preventDefault();
      event.stopPropagation();
    }
  }

  const noticeTitle = stale
    ? "Review expired"
    : error
      ? "Scope unavailable"
      : totalError
        ? "Binding limit exceeded"
        : pending && missing
          ? "Values required"
          : "";
  const noticeDetail = stale
    ? [reason, error === reason ? "" : error].filter(Boolean).join(" ")
    : error || totalError || (estimating
      ? "Supply each missing value, then choose Estimate statement."
      : exporting ? "Supply each missing value, then review the export." : "Supply each missing value, then run explicitly.");
  const targetLabel =
    target.connectionName === target.environment
      ? target.environment
      : `${target.connectionName} · ${target.environment}`;

  return (
    <aside
      data-guide-panel="parameters" className="sql-parameter-panel"
      id={`sql-parameters-${documentId}`}
      ref={panel}
      aria-labelledby={heading}
      onKeyDown={keyDown}
    >
      <header className="sql-param-header">
        <span className="sql-param-icon">
          <Icon name="sliders" />
        </span>
        <div>
          <h2 id={heading}>Parameters</h2>
          <p>{estimating ? "Plan the statement without running it." : "Values for this editor session"}</p>
        </div>
        <button
          type="button"
          className="icon-button"
          onClick={onClose}
          aria-label="Close Parameters"
          title="Close Parameters (Esc)"
        >
          <Icon name="close" />
        </button>
      </header>
      <div className="sql-param-scroll" aria-busy={loading}>
        <section className="sql-param-scope" aria-label={scopeLabel}>
          <div className="sql-param-scope-top">
            <label htmlFor={heading + "-scope"}>{scopeLabel}</label>
            <small>
              {loading
                ? "Checking…"
                : first
                  ? `${statements.length} ${statements.length === 1 ? "statement" : "statements"}`
                  : ""}
            </small>
          </div>
          <div className="sql-param-scope-select">
            <Icon name="code" />
            <select
              id={heading + "-scope"}
              ref={selectScope}
              value={scope}
              disabled={estimating || exporting}
              onChange={event => controller.setScope(event.currentTarget.value as EditorScope)}
            >
              {scopeOptions.map(option => (
                <option
                  value={option.value}
                  key={option.value}
                  disabled={(option.value === "selection" && !hasSelection) || (estimating && option.value === "all")}
                >
                  {estimating && option.value === "selection" ? "Selected statement" : option.label}
                </option>
              ))}
            </select>
          </div>
          <p>
            {name}
            {lines && " · " + lines}
          </p>
        </section>
        {noticeTitle && (
          <div className="sql-param-notice" role="status">
            <strong>{noticeTitle}</strong>
            <p>{noticeDetail}</p>
          </div>
        )}
        <section className="sql-param-fields" aria-label="Binding values">
          <div className="sql-param-section-title">
            <h3>Binding values</h3>
            {fields.length > 0 && (
              <span role="status">
                {supplied} of {fields.length} supplied
              </span>
            )}
          </div>
          {fields.map(field => (
            <BindingField
              key={field.key}
              field={field}
              setKind={controller.setKind}
              setText={controller.setText}
            />
          ))}
          {!fields.length && (
            <p className="sql-param-empty">
              {loading
                ? "Checking parameters…"
                : stale
                  ? "Review the current scope to see its bindings."
                  : error
                    ? "Choose a valid execution scope."
                    : "This scope has no parameters."}
            </p>
          )}
          {fields.length > 0 && (
            <p className="sql-param-type-note">
              <Icon name="info" />
              <span>
                {estimating ? "PostgreSQL resolves parameter types while preparing the statement." :
                  "PostgreSQL resolves types at run time. Add a cast when SQL gives it too little context."}
              </span>
            </p>
          )}
        </section>
        {statements.length > 0 && <StatementBindings source={source} statements={statements} />}
      </div>
      <footer className="sql-param-footer">
        <div className="sql-param-session">
          <Icon name="session" />
          <span className="sql-param-session-id" title={editorId ?? undefined}>
            {editorId ? "Editor "+editorId : "Unsent editor"}
          </span>
          <span aria-hidden="true">·</span>
          <span title={targetLabel + " / " + target.database}>
            {targetLabel} / {target.database}
          </span>
        </div>
        <div className="sql-param-footer-actions">
          <button type="button" className="sql-button" onClick={onClose}>
            {pending ? "Keep editing" : "Close"}
          </button>
          <button
            type="button"
            className="sql-button sql-param-primary"
            ref={confirm}
            disabled={pending ? !canConfirm : loading || (!stale && !error && !statements.length)}
            onClick={pending ? controller.confirm : controller.reviewAgain}
          >
            <Icon name={estimating ? "plan" : pending ? "run" : "code"} />
            {pending ? finalLabel : stale || error ? "Review again" : "Review run"}
          </button>
        </div>
      </footer>
    </aside>
  );
}
