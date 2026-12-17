/// <reference types="vite/client" />
import { useLayoutEffect, type RefObject } from "react";
import {completionLookup,pgCompletionScope,type CatalogLookup,type CompletionDialect} from "./pg-completion";
import {catalogText} from "./catalog-identifier";
import type {Column} from "../../../packages/contracts/src/index";
import {originalLines,preserveOriginalLines} from "./sql-original-source";
import * as monaco from "monaco-editor/editor/editor.api.js";
import "monaco-editor/languages/definitions/sql/register.js";
import "monaco-editor/features/tokenization/register.js";
import "monaco-editor/editor/contrib/suggest/browser/suggestController.js";
import "monaco-editor/features/bracketMatching/register.js";
import MonacoWorker from "monaco-editor/editor/editor.worker.js?worker";
import FormatWorker from "./sql-format.worker?worker";
import type { CatalogRead } from "./catalog";
import type { EditorParameterStatement, EditorScope } from "../../../packages/contracts/src/index";
import type { SourceRange } from "./sql-native";

self.MonacoEnvironment = { getWorker: () => new MonacoWorker() };
// Bracket pairs take the punctuation colour rather than Monaco's rainbow.
const brackets = (color: string) => Object.fromEntries([1, 2, 3, 4, 5, 6].map(n => [`editorBracketHighlight.foreground${n}`, color]));
monaco.editor.defineTheme("datastratum", {
  base: "vs", inherit: true,
  rules: [
    { token: "keyword", foreground: "5144A8", fontStyle: "bold" }, { token: "comment", foreground: "52637D", fontStyle: "italic" },
    { token: "number", foreground: "9B4716" }, { token: "string", foreground: "21664A" },
    // The base theme colours these SQL tokens itself (red strings, magenta
    // functions, slate operators). Use Cobalt colours with 4.5:1 instead.
    { token: "string.sql", foreground: "21664A" }, { token: "predefined.sql", foreground: "244EB6" },
    { token: "operator.sql", foreground: "3C4E69" }, { token: "delimiter", foreground: "3C4E69" },
  ],
  colors: { "editor.foreground": "#17223A", "editor.background": "#FFFFFF", "editor.lineHighlightBackground": "#EEF3FF",
    "editor.selectionBackground": "#CDDCFF", "editorLineNumber.foreground": "#56677F", "editorLineNumber.activeForeground": "#244AAB",
    ...brackets("#3C4E69") },
});
monaco.editor.defineTheme("datastratum-dark",{
  base:"vs-dark",inherit:true,
  rules:[{token:"keyword",foreground:"C9B7FF",fontStyle:"bold"},{token:"comment",foreground:"A5B4C9",fontStyle:"italic"},
    {token:"number",foreground:"F5BB8E"},{token:"string",foreground:"9CD7BD"},
    {token:"string.sql",foreground:"9CD7BD"},{token:"predefined.sql",foreground:"AAC5FF"},
    {token:"operator.sql",foreground:"C7D4E7"},{token:"delimiter",foreground:"C7D4E7"}],
  colors:{"editor.foreground":"#E4ECFA","editor.background":"#192538","editor.lineHighlightBackground":"#22324B",
    "editor.selectionBackground":"#334F7B","editorLineNumber.foreground":"#A5B4C9","editorLineNumber.activeForeground":"#B8CFFF",
    ...brackets("#C7D4E7")},
});
const editorTheme=()=>document.documentElement.dataset.appearance==="dark"?"datastratum-dark":"datastratum";
window.addEventListener("datastratum:appearance",()=>monaco.editor.setTheme(editorTheme()));
export type SqlEditor = monaco.editor.IStandaloneCodeEditor;

export function useSqlEditorActivation(visible: boolean, editor: RefObject<{ view: SqlEditor } | null>) {
  useLayoutEffect(() => {
    if (!visible) return;
    const previous = document.activeElement;
    const editingOtherField = previous instanceof HTMLElement &&
      (previous.matches("input, textarea, select") || previous.isContentEditable);
    const frame = requestAnimationFrame(() => {
      const view = editor.current?.view;
      if (!view) return;
      const host = view.getDomNode();
      if (!host?.getClientRects().length || host.closest("[inert]")) return;
      view.layout();
      const active = document.activeElement;
      const paneLostFocus = active === document.body && previous instanceof HTMLElement &&
        (!previous.isConnected || !previous.getClientRects().length || !!previous.closest("[inert]"));
      if ((paneLostFocus || !editingOtherField && active === previous) && !document.querySelector("dialog[open]")) view.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [visible, editor]);
}

export type Draft = { source: string; from: number; to: number; caret: number; line: number; column: number; version: number };
export const blankDraft: Draft = { source: "", from: 0, to: 0, caret: 0, line: 1, column: 1, version: 0 };
const modelSources = new WeakMap<monaco.editor.ITextModel, Pick<Draft, "source" | "version">>();
export function readDraft(view: SqlEditor): Draft {
  const model = view.getModel()!;
  const selection = view.getSelection()!;
  const pos = selection.getPosition();
  const original=originalLines(model);
  const offset=(p:monaco.IPosition)=>original ? original.offset(p)-original.bomLength : model.getOffsetAt(p);
  const version = model.getVersionId();
  let source = modelSources.get(model);
  if (source?.version !== version) {
    source = { source: original ? original.source.slice(original.bomLength) : model.getValue(), version };
    modelSources.set(model, source);
  }
  return { ...source, from: offset(selection.getStartPosition()), to: offset(selection.getEndPosition()),
    caret: offset(pos), line: pos.lineNumber, column: pos.column };
}
export function scopeInput(draft: Draft, scope: EditorScope): SourceRange {
  return { source: draft.source, scope, start: scope === "statement" ? draft.caret : draft.from, end: scope === "statement" ? draft.caret : draft.to };
}
export function isSameDraft(a: Draft, b: Draft) {
  return a.version === b.version && a.from === b.from && a.to === b.to && a.caret === b.caret;
}

export function markEditorScope(editor: ReturnType<typeof createEditor>, statements: EditorParameterStatement[]) {
  const model = editor.view.getModel();
  if (!model) return;
  const marks: monaco.editor.IModelDeltaDecoration[] = [];
  const original=originalLines(model);
  const position=(n:number)=>original ? original.position(n+original.bomLength,model) : model.getPositionAt(n);
  for (const { range, occurrences } of statements) {
    marks.push({ range: new monaco.Range(original ? position(range.from).lineNumber : range.startLine, 1, original ? position(range.to).lineNumber : range.endLine, 1),
      options: { isWholeLine: true, linesDecorationsClassName: "sql-range-mark" } });
    for (const { from, to } of occurrences) {
      marks.push({ range: monaco.Range.fromPositions(position(from), position(to)),
        options: { inlineClassName: "sql-parameter-mark" } });
    }
  }
  editor.decorations.set(marks);
}

type EditorLanguage="sql" | "mysql" | "sqlite" | "duckdb";
export type CatalogCompletion = { dialect:CompletionDialect; schema:string|null; mode?:string;
  lookup:(scope:CatalogLookup,prefix:string)=>Promise<(Column & {namespace?:string})[]> };
export function createSqlModel(name:string,id:string,source:string,language:EditorLanguage="sql",preserveSource=false){
  const model=monaco.editor.createModel(source,language==="mysql"?"mysql":"sql",monaco.Uri.from({scheme:"inmemory",path:`/${id}/${name}`}));
  const sourceChanges=preserveSource ? preserveOriginalLines(model,source) : undefined;
  return {model,dispose:()=>{sourceChanges?.dispose();model.dispose();}};
}
export function createEditor(host: HTMLElement, name: string, id: string, initialSql: string, catalog: () => CatalogRead | null, inform: (note: string) => void,
  changed: () => void, language:EditorLanguage = "sql", preserveSource=false, retained?:ReturnType<typeof createSqlModel>,
  readColumns?:(schema:string,table:string)=>Promise<Column[]>, completion?:()=>CatalogCompletion|null) {
  const document=retained ?? createSqlModel(name,id,initialSql,language,preserveSource);
  const model=document.model;
  const view = monaco.editor.create(host, {
    model, theme: editorTheme(), ariaLabel: `SQL editor ${name}`, automaticLayout: true, minimap: { enabled: false },
    fontFamily: '"IBM Plex Mono", SFMono-Regular, Menlo, Consolas, monospace', fontSize: 14, lineHeight: 24,
    lineNumbersMinChars: 3, lineDecorationsWidth: 12, padding: { top: 14, bottom: 12 }, scrollBeyondLastLine: false,
    tabSize: 2, tabFocusMode: true, wordWrap: "off", renderLineHighlight: "all", folding: false,
    ...(language !== "sql" ? {autoIndentOnPaste:false,formatOnPaste:false} : {}),
    glyphMargin: false, overviewRulerLanes: 0, fixedOverflowWidgets: true, contextmenu: false,
    editContext: false, wordBasedSuggestions: "off", links: false, stickyScroll: { enabled: false },
  });
  const complete = monaco.languages.registerCompletionItemProvider(model.getLanguageId(), {
    triggerCharacters: ["."],
    async provideCompletionItems(candidate, position, _context, token) {
      if(candidate!==model || model.getValueLength()>128*1024)return {suggestions:[]};
      const word=model.getWordUntilPosition(position);
      const range=new monaco.Range(position.lineNumber,word.startColumn,position.lineNumber,word.endColumn);
      const caret=model.getOffsetAt(position), start=caret-(position.column-word.startColumn);
      const native=completion?.();
      if (native) {
        const scope=completionLookup(readDraft(view).source,start,caret,native.dialect,native.schema,native.mode);
        if (!scope || token.isCancellationRequested) return {suggestions:[]};
        const version=model.getVersionId();
        try {
          const prefix=word.word.toLowerCase();
          const columns: (Column & {namespace?:string})[]=scope.kind==="local" ? scope.columns.filter(name=>name.toLowerCase().startsWith(prefix))
            .map(name=>({name,nativeType:"CTE · "+scope.table})) : await native.lookup(scope,word.word);
          if (token.isCancellationRequested || model.isDisposed() || model.getVersionId()!==version || completion?.()!==native) return {suggestions:[]};
          const quote=(name:string)=>native.dialect==="mysql" ? "`"+name.replaceAll("`","``")+"`"
            : native.dialect==="sqlserver" ? "["+name.replaceAll("]","]]")+"]" : '"'+name.replaceAll('"','""')+'"';
          return {suggestions:columns.slice(0,50).map(column=>({
            label:catalogText(column.name).text, filterText:column.name, detail:catalogText(column.nativeType).text,
            kind:scope.kind==="tables" ? monaco.languages.CompletionItemKind.Struct : monaco.languages.CompletionItemKind.Field,
            range, insertText:(column.namespace && scope.kind==="tables" && !scope.qualified ? quote(column.namespace)+"." : "")+quote(column.name),
          }))};
        } catch {return {suggestions:[]};}
      }
      if (completion) return {suggestions:[]};
      const page=catalog();
      if(!page)return {suggestions:[]};
      const scope=pgCompletionScope(model.getValue(),start,caret,page.schema);
      if(!scope)return {suggestions:[]};
      const quote=(s:string)=>'"'+s.replaceAll('"','""')+'"';
      if(scope.kind==="tables")return {suggestions:page.objects.map(object=>({
        label:catalogText(object.name).text, filterText:object.name, detail:catalogText(page.schema).text+" · "+object.kind,
        kind:monaco.languages.CompletionItemKind.Struct,range,insertText:scope.qualified?quote(object.name):quote(page.schema)+"."+quote(object.name),
      }))};
      if(!readColumns)return {suggestions:[]};
      const version=model.getVersionId();
      try{
        const columns=await readColumns(scope.schema,scope.table);
        if(token.isCancellationRequested || model.isDisposed() || model.getVersionId()!==version || catalog()!==page)return {suggestions:[]};
        return {suggestions:columns.map(column=>({
          label:catalogText(column.name).text, filterText:column.name,
          detail:catalogText(scope.schema).text+"."+catalogText(scope.table).text+" · "+catalogText(column.nativeType).text,
          kind:monaco.languages.CompletionItemKind.Field,range,insertText:quote(column.name),
        }))};
      }catch{return {suggestions:[]};}
    },
  });
  function paste(event: ClipboardEvent) {
    const text = event.clipboardData?.getData("text/plain");
    if (!text || !/[\r\n]/.test(text)) return;
    const range = view.getSelection();
    const replacing = range && range.equalsRange(model.getFullModelRange());
    const containsCrlf = text.includes("\r\n");
    const crlf = containsCrlf && !/[\r\n]/.test(text.replaceAll("\r\n", ""));
    const lf = !text.includes("\r");
    if (replacing && (crlf || lf)) {
      const eol = crlf ? "\r\n" : "\n";
      if (model.getEOL() !== eol) model.pushEOL(crlf ? monaco.editor.EndOfLineSequence.CRLF : monaco.editor.EndOfLineSequence.LF);
    } else if ((!lf && !crlf) || (containsCrlf !== (model.getEOL() === "\r\n"))) {
      // Monaco applies this paste after our capture handler. Publish the notice
      // after the edit clears feedback from the previous draft.
      const ending = model.getEOL() === "\r\n" ? "CRLF" : "LF";
      queueMicrotask(() => {
        if (!disposed) inform(`Pasted text uses the document’s ${ending} line endings.`);
      });
    }
  }
  const owner = host.ownerDocument;
  function applyMenuHistory(event: Event, command: "undo" | "redo") {
    const focused = owner.activeElement;
    if (!event.cancelable || event.defaultPrevented || !(focused instanceof HTMLTextAreaElement)
      || !host.contains(focused) || !view.hasTextFocus() || host.closest("[hidden]") || owner.querySelector("dialog[open]")) return;
    event.preventDefault();
    view.trigger("native-edit-menu", command, null);
  }
  const menuUndo = (event: Event) => applyMenuHistory(event, "undo");
  const menuRedo = (event: Event) => applyMenuHistory(event, "redo");
  function nativeHistory(event: InputEvent) {
    if (!event.isTrusted || event.target !== owner.activeElement) return;
    if (event.inputType === "historyUndo") menuUndo(event);
    if (event.inputType === "historyRedo") menuRedo(event);
  }
  // Chromium forwards native editing commands as beforeinput. AppKit's
  // Edit menu asks the focused WebView whether Monaco consumed its command.
  host.addEventListener("beforeinput", nativeHistory, true);
  owner.addEventListener("datastratum:editor-undo", menuUndo);
  owner.addEventListener("datastratum:editor-redo", menuRedo);
  host.addEventListener("paste", paste, true);
  let pending = false, disposed = false;
  function notifyChange() {
    if (pending) return;
    pending = true;
    queueMicrotask(() => {
      pending = false;
      if (!disposed) changed();
    });
  }
  const selection = view.onDidChangeCursorSelection(notifyChange);
  const content = model.onDidChangeContent(() => {
    // Selection changes leave feedback in place. A real edit retires it.
    // The format/undo handlers can still report the new version afterwards.
    inform("");
    notifyChange();
  });
  const decorations = view.createDecorationsCollection();
  function dispose() {
    disposed = true;
    host.removeEventListener("beforeinput", nativeHistory, true);
    host.removeEventListener("paste", paste, true);
    owner.removeEventListener("datastratum:editor-undo", menuUndo);
    owner.removeEventListener("datastratum:editor-redo", menuRedo);
    complete.dispose(); selection.dispose(); content.dispose(); decorations.clear();view.dispose();if(!retained)document.dispose();
  }
  return { view, decorations, dispose };
}

export function formatLocally(text: string, signal: AbortSignal, dialect: "postgresql" | "mysql" | "mariadb" = "postgresql"): Promise<string> {
  if (signal.aborted) return Promise.reject(new Error("Formatting stopped."));
  return new Promise((resolve, reject) => {
    const worker = new FormatWorker();
    const finish = () => { clearTimeout(timer); signal.removeEventListener("abort", abort); worker.terminate(); };
    const abort = () => { finish(); reject(new Error("Formatting stopped.")); };
    const timer = window.setTimeout(abort, 10000);
    signal.addEventListener("abort", abort, { once: true });
    worker.onerror = () => { finish(); reject(new Error("Formatting unavailable.")); };
    worker.onmessage = (event: MessageEvent<{ candidate?: string }>) => {
      finish();
      if (typeof event.data.candidate === "string") resolve(event.data.candidate);
      else reject(new Error("This SQL could not be formatted."));
    };
    worker.postMessage({ text, dialect });
  });
}

export function replaceWithFormat(view: SqlEditor, text: string) {
  const model = view.getModel()!;
  const before = view.getSelection()!;
  const beforeVersion = model.getAlternativeVersionId();
  const range = before.isEmpty() ? model.getFullModelRange() : before;
  const start = model.getOffsetAt(range.getStartPosition());
  const cursorOffset = model.getOffsetAt(before.getPosition());
  view.pushUndoStop();
  view.executeEdits("format-sql", [{ range, text }], () => {
    if (before.isEmpty()) {
      const p = model.getPositionAt(Math.min(cursorOffset, model.getValueLength()));
      return [monaco.Selection.fromPositions(p, p)];
    }
    const first = model.getPositionAt(start);
    const last = model.getPositionAt(start + text.length);
    return [before.getDirection() === monaco.SelectionDirection.LTR ? monaco.Selection.fromPositions(first, last) : monaco.Selection.fromPositions(last, first)];
  });
  view.pushUndoStop();
  return { version: model.getAlternativeVersionId(), beforeVersion, before };
}
