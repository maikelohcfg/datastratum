import { SqlExecutionTarget } from "./sql-execution-target";
import { RunElapsed, TimeLimitControl, editorTimeLimit } from "./editor-time-limit";
import { useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import type { EditorParameterStatement, EditorScope, EditorSnapshot, ExportJob, QueryExportRequest } from "../../../packages/contracts/src/index";
import type { CatalogRead } from "./catalog";
import { Icon } from "./icons";
import {schemaColumns,schemaObjects,useOnScreen,type Target} from "./native";
import { blankDraft, createEditor, createSqlModel, formatLocally, isSameDraft, markEditorScope, readDraft, replaceWithFormat, scopeInput, useSqlEditorActivation, type CatalogCompletion, type Draft } from "./sql-editor";
import {readEditorFile} from "./sql-original-source";
import { editorApi, nativeMessage, rangeLabel, transactionNames } from "./sql-native";
import { SqlParameters } from "./sql-parameters";
import { SqlResults, type OutputLayout } from "./sql-results";
import { useEditorRun } from "./use-editor-run";
import { useSqlEstimate } from "./use-sql-estimate";
import { useSqlParameters } from "./use-sql-parameters";
import { PrivateDraftStrip } from "./private-draft-strip";
import type { PrivateDraftSession } from "./private-draft-session";
import { QueryExportDialog, QueryExportProgress } from "./query-export";
import { activePhase } from "./use-export-jobs";
import { useDocumentTabId } from "./workspace-documents";
import "./sql-workspace.css";

export type DocStatus = { snapshot: EditorSnapshot; dirty: boolean; busy: boolean; draftId?: string; draftTitle?: string };
type Review = { draft: Draft; statements: EditorParameterStatement[]; error: string };
const noStatements: EditorParameterStatement[] = [];
const mod = /Mac|iPhone|iPad/i.test(navigator.platform) ? "⌘" : "Ctrl";
const maxSourceBytes = 512 * 1024;

export default function SqlWorkspace({ openPlugins,initial, initialSql = "", preserveSource=false, handoffId, confirmHandoff, handoffUnknown, checkHandoff, storage, target, available, checkConnection, closing, checkClosure, name, visible, catalog, layout, revealResults, update, verify }: {
  openPlugins:()=>void;handoffUnknown?:boolean;checkHandoff?:()=>void;handoffId?:string;confirmHandoff?:(id:string,readVisible:()=>string|null)=>void;
  storage: PrivateDraftSession;
  initial: EditorSnapshot; initialSql?: string; preserveSource?:boolean; target: Target; available: boolean; checkConnection: () => void; name: string; visible: boolean; catalog: CatalogRead | null; layout: OutputLayout;
  revealResults: () => void; update: (id: string, status: DocStatus) => void; verify: () => void; closing?: "pending" | "unconfirmed"; checkClosure: () => void;
}) {
  const handoffLocked=!!handoffId || !!handoffUnknown;
  const host = useRef<HTMLDivElement>(null);
  const control = useRef<ReturnType<typeof createEditor> | null>(null);
  const retained=useRef<ReturnType<typeof createSqlModel>|null>(null);
  const viewState=useRef<ReturnType<ReturnType<typeof createEditor>["view"]["saveViewState"]>>(null);
  const latestCatalog = useRef(catalog);
  latestCatalog.current = available && catalog?.sessionId===target.sessionId && catalog.revision===target.connectionRevision ? catalog : null;
  const [draft, setDraft] = useState(() => ({ ...blankDraft, source: initialSql }));
  const device = useSyncExternalStore(storage.subscribe, storage.snapshot);
  const [review, setReview] = useState<Review | null>(null);
  const [settled, setSettled] = useState<{scope:EditorScope;label:string;count:number}|null>(null);
  const [menu, setMenu] = useState<"run" | "transaction" | null>(null);
  const actions = useRef<HTMLDivElement>(null);
  const parameterOrigin = useRef<HTMLButtonElement | null>(null);
  const runOptions = useRef<HTMLButtonElement>(null);
  const [formatNote, setFormatNote] = useState("");
  const [formatting, setFormatting] = useState(false);
  const formatJob = useRef<AbortController | null>(null);
  const undo = useRef<ReturnType<typeof replaceWithFormat> | null>(null);
  const [exportReview, setExportReview] = useState<{request:Extract<QueryExportRequest,{kind:"run"}>;again:boolean}|null>(null);
  const exportRequest = exportReview?.request;
  const [exportJob, setExportJob] = useState<ExportJob|null>(null);
  const [exportIssue, setExportIssue] = useState("");
  const exporting = !!exportJob && activePhase(exportJob.phase);
  const run = useEditorRun(target, initial,storage.deferred,exporting);
  const id = initial.editorId;
  const editorTabId = useDocumentTabId()("sql-tab-" + id);
  const selection = draft.from !== draft.to;
  const scope = selection ? "selection" : "statement";
  const exact = review && isSameDraft(draft, review.draft) ? review : null;
  const scopeRejected = !!exact && !exact.statements.length;
  const oversized = useMemo(() => draft.source.length > maxSourceBytes || new TextEncoder().encode(draft.source).byteLength > maxSourceBytes, [draft.source]);
  const active = useRef(visible && available && !closing); active.current = visible && available && !closing && !handoffLocked;
  const onScreen = useOnScreen();
  const completionCatalog=useMemo<CatalogCompletion>(()=>({dialect:"postgresql",schema:target.schema,lookup:async(scope,prefix)=>{
    if (!scope.schema) return [];
    const current={...target,schema:scope.schema};
    if (scope.kind==="columns") return (await schemaColumns(current,scope.schema,scope.table)).filter(column=>column.name.toLowerCase().startsWith(prefix.toLowerCase()));
    const page=await schemaObjects(current,null,prefix);
    return page.objects.map(object=>({name:object.name,nativeType:object.kind,namespace:scope.schema!}));
  }}),[target]);
  const completion=useRef<CatalogCompletion|null>(null);
  completion.current=active.current && onScreen ? completionCatalog : null;
  const runBusy = run.working || exporting || !!run.snapshot.batch?.active;
  const sqlOutcomeUnknown = run.snapshot.batch?.statements.some(s => s.state === "outcome_unknown") ?? false;
  const runLocked = !available || !!closing || handoffLocked || runBusy || run.uncertain || sqlOutcomeUnknown || run.snapshot.transaction === "unknown";
  const estimateEnabled = !runLocked && run.snapshot.transaction !== "failed" && !oversized && !!draft.source.trim();
  const estimate = useSqlEstimate({ target, editorId: id, deferred:storage.deferred, draft, active: active.current, enabled: estimateEnabled, onTransaction: run.refresh });
  const estimateLost = estimate.snapshot?.transaction === "unknown";
  const snapshot = useMemo<EditorSnapshot>(() => estimateLost && run.snapshot.transaction !== "unknown"
    ? { ...run.snapshot, transaction: "unknown" } : run.snapshot, [estimateLost, run.snapshot]);
  const unknown = snapshot.transaction === "unknown" || sqlOutcomeUnknown;
  const busy = runBusy || estimate.busy;
  const locked = runLocked || estimate.busy || estimateLost;
  const canRun = !locked && !!draft.source.trim();
  const canEstimate = estimateEnabled && !estimate.busy && !estimateLost;
  const earlierReason = !available || unknown ? "The editor connection is unavailable." : estimate.earlierReason;
  const parameters = useSqlParameters({ target, editorId: id, draft, active: active.current, runnable: canRun && !oversized,
    estimable: canEstimate, onEstimate: estimate.start, onEstimateError: estimate.rejectScope,
    readCurrent: () => control.current ? readDraft(control.current.view) : null, onRun: run.start,
    onExport: async (input,stillCurrent,bindings) => {
      try {
        const attached=await storage.deferred?.ensure();
        if(!stillCurrent())return;
        setExportReview({again:false,request:{kind:"run",source:{engine:"postgres",sessionId:target.sessionId,editorId:attached?.editorId??id,
          previousRunId:run.snapshot.batch?.id??null,sql:input.source,start:input.start,end:input.end,bindings:bindings??[],sequence:null}}});
      } catch(error) {
        if(stillCurrent())setExportIssue(nativeMessage(error,"The export session could not be opened."));
      }
    } });
  const marked = parameters.open ? parameters.statements : exact?.statements ?? noStatements;
  const markedCount = useMemo(() => new Set(marked.flatMap(s => s.keys)).size, [marked]);
  const count = !parameters.open && !exact && settled?.scope===scope ? settled.count : markedCount;
  const markedLabel=marked.length ? rangeLabel(marked[0].range.startLine, marked.at(-1)!.range.endLine) : "";
  const hasText=!!draft.source.trim();

  useEffect(()=>()=>{retained.current?.dispose();retained.current=null;viewState.current=null;},[id]);
  useLayoutEffect(() => {
    if (!visible || !host.current) return;
    const document=retained.current ??= createSqlModel(name,id,initialSql,"sql",preserveSource);
    const editor = createEditor(host.current, name, id, initialSql, () => latestCatalog.current, setFormatNote, () => {
      if (control.current) setDraft(readDraft(control.current.view));
    },"sql",preserveSource,document,(schema,table)=>schemaColumns(target,schema,table),()=>completion.current);
    control.current = editor;
    editor.view.restoreViewState(viewState.current);
    const model = editor.view.getModel()!;
    const history = model.onDidChangeContent(event => {
      storage.edit(readEditorFile(model));
      const formatted = undo.current;
      if (!formatted) return;
      const version = model.getAlternativeVersionId();
      if (event.isUndoing && version === formatted.beforeVersion) setFormatNote("Formatting undone.");
      if (event.isRedoing && version === formatted.version) setFormatNote(formatted.before.isEmpty() ? "Formatted document." : "Formatted selection.");
    });
    setDraft(readDraft(editor.view));
    return () => { viewState.current=editor.view.saveViewState();control.current=null;formatJob.current?.abort();history.dispose();editor.dispose(); };
  }, [id, name, initialSql, storage,preserveSource,visible]);
  useLayoutEffect(() => {
    control.current?.view.updateOptions({ readOnly: !!closing || handoffLocked });
  }, [closing,handoffLocked,visible]);
  useSqlEditorActivation(visible, control);
  useEffect(() => { if (!visible) setMenu(null); }, [visible]);
  useEffect(()=>{
    if(!handoffId || !confirmHandoff || !visible || !available || closing)return;
    const readVisible=()=>{
      const view=control.current?.view, panel=host.current?.closest("[role=tabpanel]");
      if(!view?.hasTextFocus() || !panel?.isConnected || panel.closest("[hidden]") || !panel.getClientRects().length ||
          document.visibilityState!=="visible" || !document.getElementById(editorTabId)?.matches('[role="tab"][aria-selected="true"]') ||
          document.querySelector("dialog[open]") || run.snapshot.transaction!=="idle" || run.snapshot.batch || parameters.open)return null;
      const model=view.getModel();return model ? readEditorFile(model) : null;
    };
    const frame=requestAnimationFrame(()=>confirmHandoff(handoffId,readVisible));
    return ()=>cancelAnimationFrame(frame);
  },[handoffId,confirmHandoff,editorTabId,visible,available,closing,run.snapshot,parameters.open]);
  const dirty = device.phase === "temporary" ? !!draft.source : device.phase !== "saved";
  useEffect(() => { update(id, { snapshot, dirty, busy: busy || run.uncertain, draftId: device.saved?.id, draftTitle: device.saved?.title }); },
    [update, id, snapshot, dirty, busy, run.uncertain, device.saved?.id, device.saved?.title]);

  useEffect(() => {
    if (!visible || !draft.source.trim() || oversized) { setReview(null); return; }
    let current = true;
    const timer = window.setTimeout(() => {
      void editorApi.describeParameters(scopeInput(draft, scope)).then(
        statements => { if (current) setReview({ draft, statements, error: "" }); },
        error => { if (current) setReview({ draft, statements: [], error: nativeMessage(error, "The SQL range could not be parsed.") }); },
      );
    }, 140);
    return () => { current = false; clearTimeout(timer); };
  }, [draft, scope, visible, oversized]);
  useLayoutEffect(() => {
    const editor=control.current;
    if(!editor) return;
    const markers=editor.decorations.getRanges();
    if (parameters.open) {
      markEditorScope(editor,marked);
      setSettled(null);
    } else if(!visible || !available || !hasText || oversized || exact && !markedLabel) {
      if(markers.length) editor.decorations.clear();
      setSettled(null);
    } else if(exact && markedLabel) {
      markEditorScope(editor,marked);
      setSettled(previous=>previous?.scope===scope && previous.label===markedLabel && previous.count===markedCount
        ? previous : {scope,label:markedLabel,count:markedCount});
    } else if(settled && (settled.scope!==scope || !markers.some(mark=>draft.line>=mark.startLineNumber && draft.line<=mark.endLineNumber))) {
      editor.decorations.clear();
      setSettled(null);
    }
  }, [marked,markedLabel,markedCount,parameters.open,visible,available,hasText,oversized,exact,scope,draft.line,settled]);
  useEffect(() => {
    if (!menu) return;
    const dismiss = (event: PointerEvent) => { if (!actions.current?.contains(event.target as Node)) setMenu(null); };
    document.addEventListener("pointerdown", dismiss);
    return () => document.removeEventListener("pointerdown", dismiss);
  }, [menu]);

  function closeParameters() {
    parameters.close();
    const origin = parameterOrigin.current;
    requestAnimationFrame(() => {
      if (!active.current) return;
      if (origin?.isConnected && !origin.disabled) origin.focus();
      else control.current?.view.focus();
    });
  }
  function execute(requested: EditorScope | "context", origin: HTMLButtonElement | null = null) {
    setMenu(null);
    if (!control.current || !canRun || oversized) return;
    const submitted = readDraft(control.current.view);
    const which = requested === "context" ? (submitted.from === submitted.to ? "statement" : "selection") : requested;
    if (which === "selection" && submitted.from === submitted.to) return;
    parameterOrigin.current = origin;
    void parameters.requestRun(which);
  }
  function requestEstimate(origin: HTMLButtonElement | null) {
    setMenu(null);
    if (!control.current || !canEstimate) return;
    const current = readDraft(control.current.view);
    parameterOrigin.current = origin;
    void parameters.requestEstimate(current.from === current.to ? "statement" : "selection");
  }
  function requestExport() {
    setMenu(null);setExportIssue("");
    if (!control.current || !canRun || oversized) return;
    const current = readDraft(control.current.view);
    parameterOrigin.current = runOptions.current;
    parameters.requestExport(current.from===current.to ? "statement" : "selection");
  }
  function transaction(sql: "BEGIN" | "COMMIT" | "ROLLBACK") {
    setMenu(null);
    if (locked) return;
    parameters.close();
    void run.start({ source: sql, scope: "statement", start: 0, end: 0 }, () => active.current);
  }
  async function format() {
    const editor = control.current?.view;
    if (!editor || !active.current || formatJob.current || estimate.busy || !draft.source.trim()) return;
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
      setFormatting(false);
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
  const shortcuts = useRef({ execute, format, closeParameters, panelOpen: parameters.open, menu });
  shortcuts.current = { execute, format, closeParameters, panelOpen: parameters.open, menu };
  useEffect(() => {
    if (!visible || !onScreen) return;
    function handle(event: globalThis.KeyboardEvent) {
      if (event.defaultPrevented || event.isComposing || document.querySelector("dialog[open]")) return;
      const current = shortcuts.current;
      if (!(event.target instanceof Element) || !host.current?.closest(".sql-document")?.contains(event.target)) return;
      if (event.key === "Escape" && current.menu && actions.current?.contains(event.target)) {
        setMenu(null); control.current?.view.focus(); return;
      }
      if (event.key === "Escape" && current.panelOpen) {
        event.preventDefault(); event.stopPropagation(); current.closeParameters(); return;
      }
      if (event.target.closest(".sql-parameter-panel")) return;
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
  }, [visible, onScreen]);

  const visibleScope = parameters.open ? parameters.scope : scope;
  const scopeError = parameters.open ? parameters.error : exact?.error;
  let label = { all: "Entire tab", selection: "Selection", statement: "Current statement" }[visibleScope];
  if (oversized) label = "SQL exceeds the editor size limit";
  else if (parameters.open && parameters.mode === "stale") label = "Review expired";
  else if (markedLabel) label += " · " + markedLabel;
  else if (!parameters.open && !exact && settled?.scope===scope) label += " · " + settled.label;
  else if (scopeError) label = visibleScope === "selection" ? "Incomplete statement" : "Statement unavailable";
  return <div className="sql-document" id={`sql-panel-${id}`} role="tabpanel" aria-labelledby={editorTabId} hidden={!visible}>
    <section className="target-bar sql-toolbar" aria-label="Execution target">
      <SqlExecutionTarget name={target.connectionName} database={target.database} schema={target.schema}
        environment={target.environment} available={available} detail={target.host + ":" + target.port}/>
      <div className="sql-actions" ref={actions}>
        <button className="sql-button sql-format" disabled={handoffLocked || formatting || estimate.busy || !draft.source.trim()} onClick={() => void format()}
          aria-keyshortcuts="Alt+Shift+F" title="Format selection or document (Shift+Alt+F)"><Icon name="format" />{formatting ? "Formatting…" : "Format SQL"}</button>
        <button className="sql-button sql-parameters-trigger" aria-controls={`sql-parameters-${id}`} aria-expanded={parameters.open}
          disabled={handoffLocked || !available || !!closing} onClick={event => {
            setMenu(null);
            if (parameters.open) closeParameters();
            else { parameterOrigin.current = event.currentTarget; void parameters.openSetup(); }
          }}><Icon name="sliders" />Parameters{count > 0 && <span className="sql-parameters-count">{count}</span>}</button>
        <button className="sql-button sql-estimate-trigger" disabled={!canEstimate} onClick={event => requestEstimate(event.currentTarget)}
          title="Estimate the current statement or one complete selection"><Icon name="plan" />Estimate</button>
        <div className="sql-action-menu"><button className="sql-button" aria-expanded={menu === "transaction"} aria-controls={`txn-${id}`}
          aria-label={`Transaction · ${transactionNames[snapshot.transaction]}`} title={`Transaction · ${transactionNames[snapshot.transaction]}`}
          onClick={() => setMenu(menu === "transaction" ? null : "transaction")}><Icon name="transaction" /><span><span className="sql-transaction-prefix">Transaction · </span>{transactionNames[snapshot.transaction]}</span> <span aria-hidden="true">⌄</span></button>
          {menu === "transaction" && <div id={`txn-${id}`} className="sql-popover" role="group" aria-label="Transaction actions">
            <button disabled={locked || snapshot.transaction !== "idle"} onClick={() => transaction("BEGIN")}>Begin transaction</button>
            <button disabled={locked || snapshot.transaction !== "active"} onClick={() => transaction("COMMIT")}>Commit transaction</button>
            <button disabled={locked || !["active", "failed"].includes(snapshot.transaction)} onClick={() => transaction("ROLLBACK")}>Roll back transaction</button>
          </div>}</div>
        <TimeLimitControl connection={target.connectionId} production={target.environment === "Production"}/>
        <RunElapsed active={!!snapshot.batch?.active} run={snapshot.batch?.id}
          limit={editorTimeLimit(target.connectionId, target.environment === "Production")}/>
        <button className="sql-button sql-cancel" disabled={estimate.busy ? !estimate.canCancel : !snapshot.batch?.active || snapshot.batch.cancelRequested || run.working}
          aria-label="Cancel" title={estimate.busy ? "Cancel estimate" : "Cancel running query"}
          onClick={() => void (estimate.busy ? estimate.cancel() : run.cancel())}><Icon name="stop" /><span>Cancel</span></button>
        <button className="sql-button sql-run-all" title="Run all statements in this editor" disabled={!canRun || oversized} onClick={event => execute("all", event.currentTarget)}
          aria-keyshortcuts="Control+Shift+Enter Meta+Shift+Enter"><Icon name="runAll" />Run all</button>
        <div className="sql-run-group"><button className="sql-button sql-primary" disabled={!canRun || scopeRejected || oversized}
          onClick={event => execute(scope, event.currentTarget)} aria-label={selection ? "Run selection" : "Run statement"} aria-keyshortcuts="Control+Enter Meta+Enter"><Icon name="run" />{selection ? "Run selection" : "Run statement"} <small aria-hidden="true">{mod} ↵</small></button>
          <button ref={runOptions} className="sql-more" title="Run options" aria-label="Run options" aria-expanded={menu === "run"} aria-controls={`run-${id}`}
            onClick={() => setMenu(menu === "run" ? null : "run")}>⌄</button>
          {menu === "run" && <div id={`run-${id}`} className="sql-popover" role="group" aria-label="Run options">
            <button disabled={!canRun || oversized} onClick={() => execute("statement", runOptions.current)}>Run current statement</button>
            <button disabled={!canRun || !selection || scopeRejected || oversized} onClick={() => execute("selection", runOptions.current)}>Run selection</button>
            <button disabled={!canRun || oversized} onClick={() => execute("all", runOptions.current)}>Run all statements</button>
            <button disabled={!canRun || scopeRejected || oversized} onClick={requestExport}>Run and export…</button>
          </div>}</div>
      </div>
        {exportIssue && <p role="status" className="sql-warning">{exportIssue}</p>}
        {exportJob && <QueryExportProgress initial={exportJob} onSettled={job=>{void run.refresh().finally(()=>setExportJob(job));}}/>}
    </section>
    {handoffUnknown && <div className="sql-warning" role="status">Editor handoff unconfirmed. This draft is read-only.
      <button className="text-action" onClick={checkHandoff}>Check handoff status</button></div>}
    {closing && <div className="sql-warning" role="status">{closing === "pending" ? "Closing the editor…" : "Editor close remains unconfirmed."}
      {closing === "unconfirmed" && <button className="text-action" onClick={checkClosure}>Check close status</button>}</div>}
    {!available && <div className="sql-warning" role="status">Connection status unavailable. This editor retains its last verified target.
      <button className="text-action" onClick={checkConnection}>Check connection</button></div>}
    <div className="sql-parameter-layout">
      <div className="sql-parameter-document">
        <PrivateDraftStrip session={storage} available={available && !closing && !handoffLocked} visible={visible} />
        <div className="sql-editor-area"><div ref={host} className="sql-editor-host" /></div>
        <div className="sql-meta"><span role="status" title={scopeError || label}><Icon name="code" />{label}</span>
          {formatNote && <span role="status" className="sql-format-note">{formatNote}</span>}
          {canUndo && <button className="text-action" onClick={undoFormat}>Undo formatting</button>}
          <span className="sql-caret">Ln {draft.line}, Col {draft.column}</span></div>
        {(run.notice || unknown || snapshot.transaction === "failed") && <div className="sql-warning" role="status">
          <Icon name="warning" />{estimateLost && !sqlOutcomeUnknown ? "The estimate’s session is unavailable. Open a fresh editor to verify the transaction state." :
            unknown ? "Outcome unknown. Verify the expected database state on a fresh session before retrying." :
            run.notice || "Transaction failed. Roll back or restore a savepoint to continue."}
          {run.uncertain && <button className="text-action" disabled={run.working} onClick={() => void run.refresh()}>Check status</button>}
          {available && (unknown || run.uncertain) && <button className="text-action" onClick={verify}>Open verification editor</button>}
          {snapshot.transaction === "failed" && !locked && <button className="text-action" onClick={() => transaction("ROLLBACK")}>Roll back</button>}
        </div>}
        {snapshot.batch?.historyWarning && <div className="sql-warning" role="status"><Icon name="warning" />{snapshot.batch.historyWarning}</div>}
        <SqlResults documentId={id} openPlugins={openPlugins} snapshot={snapshot} sessionId={target.sessionId} source={run.runSource} parameterized={run.parameterizedRun} bindings={run.runBindings}
          canRunExport={!locked && snapshot.transaction!=="failed"} reviewExport={request=>setExportReview({request,again:true})}
          planRequest={estimate.viewRequest} plan={{ snapshot: estimate.snapshot, originalSql: estimate.capture?.text ?? null, name, target, editorId:storage.editorId,
            staleReason: earlierReason, notice: estimate.notice, issue: estimate.issue, uncertain: estimate.uncertain, working: estimate.working, cancelling: estimate.cancelling,
            transaction: snapshot.transaction, canEstimate, canCancel: estimate.canCancel, reviewingParameters: parameters.open && parameters.purpose === "estimate",
            onEstimate: () => requestEstimate(document.activeElement instanceof HTMLButtonElement ? document.activeElement : null),
            onCancel: () => void estimate.cancel(), onCheck: () => void estimate.refresh(), onEdit: () => control.current?.view.focus() }}
          active={visible} reveal={revealResults} layout={{ ...layout, visible: visible && layout.visible }} />
      </div>
      {parameters.open && <SqlParameters controller={parameters} name={name} target={target} documentId={id} editorId={storage.deferred && !storage.deferred.opened ? null : storage.editorId} hasSelection={selection} onClose={closeParameters} />}
    </div>
    {visible && exportRequest && <QueryExportDialog request={exportRequest} again={exportReview?.again} close={()=>setExportReview(null)} accepted={job=>{
      run.trackExport(job.id,exportRequest.source.sql,exportRequest.source.bindings);
      setExportJob(job);setExportReview(null);revealResults();
    }}/>}
  </div>;
}
