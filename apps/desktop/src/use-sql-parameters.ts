import { useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  MAX_EDITOR_BINDING_BYTES,
  MAX_EDITOR_BINDINGS,
  MAX_EDITOR_BINDINGS_BYTES,
  type EditorBinding,
  type EditorParameterStatement,
  type EditorScope,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { isSameDraft, scopeInput, type Draft } from "./sql-editor";
import { editorApi, nativeMessage, type SourceRange } from "./sql-native";

export type ParameterKind = "unset" | "text" | "empty" | "null";
type Mode = "setup" | "pending" | "stale";
type Intent = "setup" | "review" | "run";
type Options = {
  target: Target;
  editorId: string;
  draft: Draft;
  readCurrent: () => Draft | null;
  active: boolean;
  runnable: boolean;
  onRun: (input: SourceRange, stillCurrent: () => boolean, bindings?: EditorBinding[]) => Promise<void>;
};

type Value = { kind: ParameterKind; text: string; bytes: number; error: string };
export type ParameterField = {
  key: string;
  kind: ParameterKind;
  text: string;
  error: string;
  statements: number[];
  casts: string[];
};
type Capture = { owner: string; draft: Draft; input: SourceRange; intent: Intent };
type Panel = {
  owner: string;
  open: boolean;
  mode: Mode;
  scope: EditorScope;
  loading: boolean;
  error: string;
  reason: string;
  source: string;
  statements: EditorParameterStatement[];
  focusRequest: number;
};

const encoder = new TextEncoder();
const unset: Value = { kind: "unset", text: "", bytes: 0, error: "" };
const sameSource = (a: Draft, b: Draft) => isSameDraft(a, b) && a.source === b.source;
const emptyPanel = (owner: string, scope: EditorScope, focusRequest: number): Panel => ({
  owner,
  open: false,
  mode: "setup",
  scope,
  loading: false,
  error: "",
  reason: "",
  source: "",
  statements: [],
  focusRequest,
});

function valueFor(kind: ParameterKind, text: string): Value {
  if (kind !== "text") return { kind, text: "", bytes: 0, error: "" };
  // A large paste remains editable. Its exact byte count is unnecessary once
  // its UTF-16 length alone exceeds both native limits.
  const bytes =
    text.length > MAX_EDITOR_BINDINGS_BYTES ? MAX_EDITOR_BINDINGS_BYTES + 1 : encoder.encode(text).length;
  let error = "";
  if (bytes > MAX_EDITOR_BINDING_BYTES) error = "This value exceeds 64 KiB of UTF-8 text.";
  else if (text.includes("\0")) error = "PostgreSQL text cannot contain a NUL character.";
  else {
    for (const character of text) {
      const unit = character.charCodeAt(0);
      if (character.length === 1 && unit >= 0xd800 && unit <= 0xdfff) {
        error = "Enter valid Unicode text.";
        break;
      }
    }
  }
  return { kind, text, bytes, error };
}

function fieldState(statements: EditorParameterStatement[], values: Map<string, Value>, mode: Mode) {
  const byKey = new Map<string, ParameterField>();
  let total = 0;
  let supplied = 0;
  for (const [index, statement] of statements.entries()) {
    for (const key of statement.keys) {
      let field = byKey.get(key);
      if (!field) {
        const value = values.get(key) ?? unset;
        const missing = value.kind === "unset" || (value.kind === "text" && !value.text.length);
        field = {
          key,
          kind: value.kind,
          text: value.text,
          statements: [],
          casts: [],
          error: value.error || (missing && mode === "pending" ? "Supply a value." : ""),
        };
        byKey.set(key, field);
        total += encoder.encode(key).length + value.bytes;
        if (!missing) supplied++;
      }
      field.statements.push(index + 1);
    }
    for (const occurrence of statement.occurrences) {
      const field = byKey.get(statement.keys[occurrence.keyIndex]);
      if (field && occurrence.cast && !field.casts.includes(occurrence.cast)) field.casts.push(occurrence.cast);
    }
  }
  const fields = [...byKey.values()];
  const totalError =
    fields.length > MAX_EDITOR_BINDINGS
      ? "A run can use up to 128 distinct keys."
      : total > MAX_EDITOR_BINDINGS_BYTES
        ? "Parameter keys and values exceed 256 KiB of UTF-8 text."
        : "";
  return {
    fields,
    supplied,
    totalError,
    valid: !totalError && supplied === fields.length && fields.every(field => !field.error),
  };
}

export function useSqlParameters(options: Options) {
  const { target, editorId, draft, active, runnable } = options;
  const owner = JSON.stringify([
    editorId,
    target.sessionId,
    target.connectionId,
    target.connectionRevision,
    target.engine,
    target.database,
    target.schema,
    target.host,
    target.port,
  ]);
  const latest = useRef({ owner, options });
  latest.current = { owner, options };
  const values = useMemo(() => new Map<string, Value>(), [owner]);
  const [edits, setEdits] = useState(0);
  const mounted = useRef(true);
  const capture = useRef<Capture | null>(null);
  const timer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const focus = useRef(0);
  const [state, setState] = useState<Panel>(() => emptyPanel(owner, "statement", 0));
  const panel = useRef(state);

  function show(next: Panel) {
    panel.current = next;
    if (mounted.current) setState(next);
  }
  function invalidate() {
    clearTimeout(timer.current);
    capture.current = null;
  }
  function close() {
    invalidate();
    show(emptyPanel(latest.current.owner, panel.current.scope, focus.current));
  }
  function expire(scope: EditorScope, reason: string) {
    invalidate();
    show({ ...emptyPanel(latest.current.owner, scope, focus.current), open: true, mode: "stale", reason });
  }
  function matches(wanted: Capture) {
    const current = latest.current;
    if (
      !mounted.current ||
      capture.current !== wanted ||
      wanted.owner !== current.owner ||
      !current.options.active
    )
      return false;
    const live = current.options.readCurrent();
    return !!live && sameSource(wanted.draft, live);
  }
  function submit(wanted: Capture, bindings?: EditorBinding[]) {
    if (!matches(wanted) || !latest.current.options.runnable) return;
    // Consuming the visible review prevents a second click. The capture remains
    // cancellable during the native preflight, including by an explicit Close.
    show(emptyPanel(wanted.owner, wanted.input.scope, focus.current));
    void latest.current.options
      .onRun({ ...wanted.input }, () => matches(wanted), bindings)
      .finally(() => {
        if (capture.current === wanted) capture.current = null;
      });
  }
  function describe(scope: EditorScope, intent: Intent, debounce = false) {
    const current = latest.current;
    const observed = current.options.readCurrent();
    if (
      !mounted.current ||
      !current.options.active ||
      !observed ||
      (intent === "run" && !current.options.runnable)
    )
      return;
    invalidate();
    const wanted = { owner: current.owner, draft: { ...observed }, input: scopeInput(observed, scope), intent };
    capture.current = wanted;
    const mode = intent === "setup" ? "setup" : "pending";
    const base = { ...emptyPanel(current.owner, scope, focus.current), mode } as Panel;
    show({ ...base, loading: true, open: intent !== "run" || panel.current.open });
    const check = async () => {
      if (!matches(wanted)) return;
      try {
        if (scope === "selection" && wanted.input.start === wanted.input.end)
          throw "Select complete SQL statements.";
        const statements = await editorApi.describeParameters(wanted.input);
        if (!matches(wanted)) return;
        if (!statements.length) throw "There is no statement in this scope.";
        if (intent === "run" && statements.every(statement => !statement.keys.length)) {
          submit(wanted);
          return;
        }
        show({
          ...base,
          open: true,
          statements,
          source: wanted.input.source,
          focusRequest: debounce ? focus.current : ++focus.current,
        });
      } catch (error) {
        if (matches(wanted))
          show({
            ...base,
            open: true,
            mode: "setup",
            error: nativeMessage(error, "This SQL range could not be described."),
            focusRequest: debounce ? focus.current : ++focus.current,
          });
      }
    };
    if (debounce) timer.current = setTimeout(() => void check(), 140);
    else void check();
  }

  useLayoutEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      invalidate();
    };
  }, []);
  useLayoutEffect(() => () => values.clear(), [values]);
  useLayoutEffect(() => {
    const before = panel.current;
    if (before.owner !== owner) {
      if (before.open)
        expire(before.scope, "The editor session changed. Supply values for the new session and review again.");
      else close();
      return;
    }
    const wanted = capture.current;
    if (wanted && (!active || !sameSource(wanted.draft, draft))) {
      if (wanted.intent === "setup") {
        if (active) describe(before.scope, "setup", true);
        else {
          invalidate();
          show({ ...emptyPanel(owner, before.scope, focus.current), open: before.open });
        }
      } else if (before.open) {
        expire(
          before.scope,
          !active
            ? "The active editor changed. Review this scope again before running."
            : wanted.draft.source !== draft.source || wanted.draft.version !== draft.version
              ? "The SQL source changed. Review the current bindings before running."
              : "The execution range changed. Review this scope again before running.",
        );
      } else {
        // The first description of an ordinary Run may still be pending while
        // the user resumes typing. Leave focus and the narrow editor intact.
        close();
      }
    } else if (!wanted && active && before.open && before.mode === "setup") {
      describe(before.scope, "setup", true);
    }
  }, [owner, active, draft.source, draft.version, draft.from, draft.to, draft.caret]);

  function setScope(scope: EditorScope) {
    if (scope === panel.current.scope || !panel.current.open) return;
    if (panel.current.mode === "setup") describe(scope, "setup");
    else expire(scope, "The execution scope changed. Review the new range before running.");
  }
  function change(key: string, kind: ParameterKind, text: string) {
    const before = panel.current;
    if (
      !before.open ||
      before.owner !== owner ||
      !capture.current ||
      !matches(capture.current) ||
      !before.statements.some(statement => statement.keys.includes(key))
    )
      return;
    if (kind === "unset") values.delete(key);
    else values.set(key, valueFor(kind, text));
    setEdits(value => value + 1);
  }
  function confirm() {
    const wanted = capture.current;
    const before = panel.current;
    if (
      !wanted ||
      !before.open ||
      before.mode !== "pending" ||
      before.loading ||
      before.error ||
      !before.statements.length ||
      !matches(wanted) ||
      !latest.current.options.runnable
    )
      return;
    const result = fieldState(before.statements, values, "pending");
    if (!result.valid) {
      show({ ...before, focusRequest: ++focus.current });
      return;
    }
    const bindings = result.fields.map(({ key, kind, text }) => ({
      key,
      value: kind === "null" ? null : text,
    }));
    submit(wanted, bindings.length ? bindings : undefined);
  }
  const display = state.owner === owner ? state : emptyPanel(owner, "statement", focus.current);
  const result = useMemo(
    () => fieldState(display.statements, values, display.mode),
    [display.statements, display.mode, values, edits],
  );
  return {
    ...display,
    fields: result.fields,
    supplied: result.supplied,
    totalError: result.totalError,
    canConfirm:
      active &&
      runnable &&
      display.open &&
      display.mode === "pending" &&
      !display.loading &&
      !display.error &&
      !!display.statements.length &&
      result.valid,
    openSetup: (scope?: EditorScope) => {
      const observed = latest.current.options.readCurrent();
      if (observed) describe(scope ?? (observed.from === observed.to ? "statement" : "selection"), "setup");
    },
    requestRun: (scope: EditorScope) => describe(scope, "run"),
    reviewAgain: () => {
      if (panel.current.open) describe(panel.current.scope, "review");
    },
    setScope,
    confirm,
    close,
    setKind: (key: string, kind: ParameterKind) =>
      change(key, kind, kind === "text" && values.get(key)?.kind === "text" ? values.get(key)!.text : ""),
    setText: (key: string, text: string) => change(key, text.length ? "text" : "unset", text),
  };
}

export type SqlParameterController = ReturnType<typeof useSqlParameters>;
