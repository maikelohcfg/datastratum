import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { EditorRange, EditorScope, EditorSnapshot } from "../../../packages/contracts/src/index";
import type { CatalogRead } from "./catalog";
import { Icon } from "./icons";
import type { Target } from "./native";
import { blankDraft, createEditor, formatLocally, isSameDraft, Range, readDraft, replaceWithFormat, scopeInput, type Draft } from "./sql-editor";
import { editorApi, nativeMessage, rangeLabel, transactionNames } from "./sql-native";
import { SqlResults, type OutputLayout } from "./sql-results";
import { useEditorRun } from "./use-editor-run";
import "./sql-workspace.css";

export type DocStatus = { snapshot: EditorSnapshot; dirty: boolean; busy: boolean };
type Review = { draft: Draft; ranges: EditorRange[]; error: string };
const mod = /Mac|iPhone|iPad/i.test(navigator.platform) ? "⌘" : "Ctrl";
const maxSourceBytes = 512 * 1024;

export default function SqlWorkspace({ initial, initialSql = "", target, available, checkConnection, closing, checkClosure, name, visible, catalog, layout, update, verify }: {
  initial: EditorSnapshot; initialSql?: string; target: Target; available: boolean; checkConnection: () => void; name: string; visible: boolean; catalog: CatalogRead | null; layout: OutputLayout;
  update: (id: string, status: DocStatus) => void; verify: () => void; closing?: "pending" | "unconfirmed"; checkClosure: () => void;
}) {
  const host = useRef<HTMLDivElement>(null);
  const control = useRef<ReturnType<typeof createEditor> | null>(null);
  const latestCatalog = useRef(catalog);
  latestCatalog.current = catalog;
  const [draft, setDraft] = useState(() => ({ ...blankDraft, source: initialSql }));
  const [review, setReview] = useState<Review | null>(null);
  const [menu, setMenu] = useState<"run" | "transaction" | null>(null);
  const actions = useRef<HTMLDivElement>(null);
  const [formatNote, setFormatNote] = useState("");
  const [formatting, setFormatting] = useState(false);
  const formatJob = useRef<AbortController | null>(null);
  const undo = useRef<ReturnType<typeof replaceWithFormat> | null>(null);
  const run = useEditorRun(target, initial);
  const { snapshot } = run;
  const id = snapshot.editorId;
  const selection = draft.from !== draft.to;
  const scope = selection ? "selection" : "statement";
  const exact = review && isSameDraft(draft, review.draft) ? review : null;
  const busy = run.working || !!snapshot.batch?.active;
  const unknown = snapshot.transaction === "unknown" || snapshot.batch?.statements.some(s => s.state === "outcome_unknown");
  const locked = !available || !!closing || busy || run.uncertain || !!unknown;
  const canRun = !locked && !!draft.source.trim();
  const scopeValid = !!exact?.ranges.length;
  const oversized = useMemo(() => draft.source.length > maxSourceBytes || new TextEncoder().encode(draft.source).byteLength > maxSourceBytes, [draft.source]);
  const active = useRef(visible && available && !closing); active.current = visible && available && !closing;

  useLayoutEffect(() => {
    if (!host.current) return;
    const editor = createEditor(host.current, name, id, initialSql, () => latestCatalog.current, setFormatNote, () => {
      if (control.current) setDraft(readDraft(control.current.view));
    });
    control.current = editor;
    const model = editor.view.getModel()!;
    const history = model.onDidChangeContent(event => {
      const formatted = undo.current;
      if (!formatted) return;
      const version = model.getAlternativeVersionId();
      if (event.isUndoing && version === formatted.beforeVersion) setFormatNote("Formatting undone.");
      if (event.isRedoing && version === formatted.version) setFormatNote(formatted.before.isEmpty() ? "Formatted document." : "Formatted selection.");
    });
    setDraft(readDraft(editor.view));
    return () => { control.current = null; formatJob.current?.abort(); history.dispose(); editor.dispose(); };
  }, [id, name, initialSql]);
  useEffect(() => {
    if (!visible) { setMenu(null); return; }
    const frame = requestAnimationFrame(() => { control.current?.view.layout(); control.current?.view.focus(); });
    return () => cancelAnimationFrame(frame);
  }, [visible]);
  useEffect(() => { update(id, { snapshot, dirty: !!draft.source, busy: busy || run.uncertain }); },
    [update, id, snapshot, !!draft.source, busy, run.uncertain]);

  useEffect(() => {
    if (!visible || !draft.source.trim() || oversized) { setReview(null); return; }
    let current = true;
    const timer = window.setTimeout(() => {
      void editorApi.preview(scopeInput(draft, scope)).then(
        ranges => { if (current) setReview({ draft, ranges, error: "" }); },
        error => { if (current) setReview({ draft, ranges: [], error: nativeMessage(error, "The SQL range could not be parsed.") }); },
      );
    }, 140);
    return () => { current = false; clearTimeout(timer); };
  }, [draft, scope, visible, oversized]);
  useEffect(() => {
    control.current?.decorations.set((exact?.ranges ?? []).map(r => ({
      range: new Range(r.startLine, 1, r.endLine, 1),
      options: { isWholeLine: true, linesDecorationsClassName: "sql-range-mark" },
    })));
  }, [exact]);
  useEffect(() => {
    if (!menu) return;
    const dismiss = (event: PointerEvent) => { if (!actions.current?.contains(event.target as Node)) setMenu(null); };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [menu]);

  function execute(requested: EditorScope | "context") {
    setMenu(null);
    if (!control.current || !canRun || oversized) return;
    const submitted = readDraft(control.current.view);
    const which = requested === "context" ? (submitted.from === submitted.to ? "statement" : "selection") : requested;
    if (which === "selection" && submitted.from === submitted.to) return;
    void run.start(scopeInput(submitted, which), () => !!active.current && !!control.current && isSameDraft(submitted, readDraft(control.current.view)));
  }
  function transaction(sql: "BEGIN" | "COMMIT" | "ROLLBACK") {
    setMenu(null);
    if (locked) return;
    void run.start({ source: sql, scope: "statement", start: 0, end: 0 }, () => active.current);
  }
  async function format() {
    const editor = control.current?.view;
    if (!editor || formatJob.current || !draft.source.trim()) return;
    const original = readDraft(editor);
    if (new TextEncoder().encode(original.source).byteLength > maxSourceBytes) { setFormatNote("SQL is too large to format."); return; }
    const whole = original.from === original.to;
    const piece = whole ? original.source : original.source.slice(original.from, original.to);
    const eol = editor.getModel()!.getEOL();
    const job = new AbortController();
    formatJob.current = job; setFormatting(true); setFormatNote(""); setMenu(null);
    try {
      const candidate = (await formatLocally(piece, job.signal)).replace(/\r\n|\r|\n/g, eol);
      await editorApi.validate(original.source, original.from, original.to, candidate);
      if (job.signal.aborted || !control.current) return;
      if (!active.current || !isSameDraft(original, readDraft(editor))) { setFormatNote("Draft or selection changed. Format again."); return; }
      if (candidate === piece) { setFormatNote("SQL is already formatted."); return; }
      undo.current = replaceWithFormat(editor, candidate);
      setDraft(readDraft(editor));
      setFormatNote(whole ? "Formatted document." : "Formatted selection.");
      editor.focus();
    } catch (error) {
      if (!job.signal.aborted) setFormatNote(nativeMessage(error, "Couldn’t safely format this SQL."));
    } finally {
      if (formatJob.current === job) formatJob.current = null;
      if (control.current) setFormatting(false);
    }
  }
  const canUndo = !!undo.current && control.current?.view.getModel()?.getAlternativeVersionId() === undo.current.version;
  function undoFormat() {
    const editor = control.current?.view;
    if (!editor || !undo.current || editor.getModel()?.getAlternativeVersionId() !== undo.current.version) return;
    const saved = undo.current;
    editor.trigger("format-toolbar", "undo", null);
    editor.setSelection(saved.before); editor.focus();
    setFormatNote("Formatting undone.");
  }
  const shortcuts = useRef({ execute, format });
  shortcuts.current = { execute, format };
  useEffect(() => {
    if (!visible) return;
    function handle(event: globalThis.KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      const current = shortcuts.current;
      if (event.key === "Escape" && actions.current?.contains(event.target as Node)) {
        setMenu(null); control.current?.view.focus(); return;
      }
      if (!(event.target instanceof Node) || !host.current?.closest(".sql-document")?.contains(event.target)) return;
      const modifier = event.ctrlKey || event.metaKey;
      const enter = modifier && event.key === "Enter";
      // Option–Shift–F produces a layout-dependent character in macOS WebKit.
      const pretty = !modifier && event.shiftKey && event.altKey && (event.code === "KeyF" || event.key.toLowerCase() === "f");
      if (!enter && !pretty) return;
      event.preventDefault(); event.stopPropagation();
      if (event.repeat) return;
      if (pretty) void current.format();
      else if (event.altKey && !event.shiftKey) current.execute("statement");
      else if (event.shiftKey && !event.altKey) current.execute("all");
      else if (!event.altKey && !event.shiftKey) current.execute("context");
    }
    window.addEventListener("keydown", handle, true);
    return () => window.removeEventListener("keydown", handle, true);
  }, [visible]);

  let label = selection ? "Selection" : "Current statement";
  if (oversized) label = "SQL exceeds the editor size limit";
  else if (exact?.ranges.length) label += " · " + rangeLabel(exact.ranges[0].startLine, exact.ranges.at(-1)!.endLine);
  else if (exact?.error) label = selection ? "Incomplete statement" : "Statement unavailable";
  else if (draft.source.trim()) label = "Checking scope…";
  return <div className="sql-document" id={`sql-panel-${id}`} role="tabpanel" aria-labelledby={`sql-tab-${id}`} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target">
      <div className="sql-target-line" title={`${target.connectionName} · ${target.host}:${target.port} · ${target.database} / ${target.schema}`}>
        <span className={available ? "target-tag" : "target-tag inactive"}><span className="connection-dot" />{available ? target.environment : "Session unavailable"}</span>
        {target.connectionName !== target.environment && <span className="target-connection">{target.connectionName}</span>}
        <Icon name="database" /><strong className="target-database">{target.database}</strong><span>/</span><span className="target-schema">{target.schema}</span>
      </div>
      <div className="sql-actions" ref={actions}>
        <button className="sql-button sql-format" disabled={formatting || !draft.source.trim()} onClick={() => void format()}
          aria-keyshortcuts="Alt+Shift+F" title="Format selection or document (Shift+Alt+F)"><Icon name="format" />{formatting ? "Formatting…" : "Format SQL"}</button>
        <div className="sql-action-menu"><button className="sql-button" aria-expanded={menu === "transaction"} aria-controls={`txn-${id}`}
          onClick={() => setMenu(menu === "transaction" ? null : "transaction")}><Icon name="transaction" />Transaction · {transactionNames[snapshot.transaction]} <span>⌄</span></button>
          {menu === "transaction" && <div id={`txn-${id}`} className="sql-popover" role="group" aria-label="Transaction actions">
            <button disabled={locked || snapshot.transaction !== "idle"} onClick={() => transaction("BEGIN")}>Begin transaction</button>
            <button disabled={locked || snapshot.transaction !== "active"} onClick={() => transaction("COMMIT")}>Commit transaction</button>
            <button disabled={locked || !["active", "failed"].includes(snapshot.transaction)} onClick={() => transaction("ROLLBACK")}>Roll back transaction</button>
          </div>}</div>
        <button className="sql-button" disabled={!snapshot.batch?.active || snapshot.batch.cancelRequested || run.working}
          onClick={() => void run.cancel()}><Icon name="stop" />Cancel</button>
        <button className="sql-button sql-run-all" disabled={!canRun || oversized} onClick={() => execute("all")}
          aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll" />Run all</button>
        <div className="sql-run-group"><button className="sql-button sql-primary" disabled={!canRun || !scopeValid || oversized}
          onClick={() => execute(scope)} aria-keyshortcuts="Control+Enter Meta+Enter"><Icon name="run" />{selection ? "Run selection" : "Run statement"} <small>{mod} ↵</small></button>
          <button className="sql-more" title="Run options" aria-label="Run options" aria-expanded={menu === "run"} aria-controls={`run-${id}`}
            onClick={() => setMenu(menu === "run" ? null : "run")}>⌄</button>
          {menu === "run" && <div id={`run-${id}`} className="sql-popover" role="group" aria-label="Run options">
            <button disabled={!canRun || oversized} onClick={() => execute("statement")}>Run current statement</button>
            <button disabled={!canRun || !selection || !scopeValid || oversized} onClick={() => execute("selection")}>Run selection</button>
            <button disabled={!canRun || oversized} onClick={() => execute("all")}>Run all statements</button>
          </div>}</div>
      </div>
    </section>
    {closing && <div className="sql-warning" role="status">{closing === "pending" ? "Closing the editor…" : "Editor close remains unconfirmed."}
      {closing === "unconfirmed" && <button className="text-action" onClick={checkClosure}>Check close status</button>}</div>}
    {!available && <div className="sql-warning" role="status">Connection status unavailable. This editor retains its last verified target.
      <button className="text-action" onClick={checkConnection}>Check connection</button></div>}
    <div className="sql-editor-area"><div ref={host} className="sql-editor-host" /></div>
    <div className="sql-meta"><span role="status" title={exact?.error || label}><Icon name="code" />{label}</span>
      {formatNote && <span role="status" className="sql-format-note">{formatNote}</span>}
      {canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}
      <span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
    {(run.notice || unknown || snapshot.transaction === "failed") && <div className="sql-warning" role="status">
      <Icon name="warning" />{unknown ? "Outcome unknown. Verify the expected database state on a fresh session before retrying." :
        run.notice || "Transaction failed. Roll back or restore a savepoint to continue."}
      {run.uncertain && <button className="text-action" disabled={run.working} onClick={() => void run.refresh()}>Check status</button>}
      {available && (unknown || run.uncertain) && <button className="text-action" onClick={verify}>Open verification editor</button>}
      {snapshot.transaction === "failed" && !locked && <button className="text-action" onClick={() => transaction("ROLLBACK")}>Roll back</button>}
    </div>}
    <SqlResults snapshot={snapshot} sessionId={target.sessionId} source={run.runSource} layout={{ ...layout, visible: visible && layout.visible }} />
  </div>;
}
