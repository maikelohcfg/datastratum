import { invoke } from "./native";
import type { EditorBinding, EditorPage, EditorParameterStatement, EditorPlanSnapshot, EditorRange, EditorScope, EditorSnapshot } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export type EditorKey = { sessionId: string; editorId: string };
export type SourceRange = { source: string; start: number; end: number; scope: EditorScope };

const maxSourceBytes = 512 * 1024;
function checkSourceSize(input: SourceRange) {
  // A JS code unit contributes at most three UTF-8 bytes. Avoid copying a
  // potentially huge setup draft across IPC before native validation.
  if (input.source.length > maxSourceBytes || (input.source.length * 3 > maxSourceBytes &&
    new TextEncoder().encode(input.source).byteLength > maxSourceBytes)) throw "The SQL draft exceeds 512 KiB.";
}

export const editorApi = {
  open: (sessionId: string,requestId?:string) => invoke<EditorSnapshot>("editor_open", { sessionId,...(requestId ? {requestId} : {}) }),
  peek: (key: EditorKey) => invoke<EditorSnapshot>("editor_peek", key),
  start: (key: EditorKey, requestId: string, previousRunId: string | null, input: SourceRange, bindings?: EditorBinding[], timeLimitSeconds?: number) =>
    invoke<EditorSnapshot>("editor_start", { ...key, requestId, previousRunId, ...input, ...(bindings ? { bindings } : {}),
      ...(timeLimitSeconds !== undefined ? { timeLimitSeconds } : {}) }),
  cancel: (key: EditorKey, runId: string) => invoke<EditorSnapshot>("editor_cancel", { ...key, runId }),
  page: (key: EditorKey, runId: string, statement: number, index: number, pageSize?:number) =>
    invoke<EditorPage>("editor_page", { ...key, runId, statement, index, pageSize }),
  attached: (key: EditorKey, onlyAdopted = false) => invoke<boolean>("editor_attached", onlyAdopted ? { ...key, onlyAdopted } : key),
  close: (key: EditorKey) => invoke<void>("editor_close", key),
  preview: (input: SourceRange) => invoke<EditorRange[]>("editor_preview", { ...input }),
  describeParameters: async (input: SourceRange) => {
    checkSourceSize(input);
    return invoke<EditorParameterStatement[]>("editor_describe_parameters", { ...input });
  },
  describeEstimate: async (input: SourceRange) => {
    checkSourceSize(input);
    return invoke<EditorParameterStatement>("editor_describe_estimate", { ...input });
  },
  estimate: (key: EditorKey, requestId: string, previousEstimateId: string | null, input: SourceRange, bindings?: EditorBinding[]) =>
    invoke<EditorPlanSnapshot>("editor_estimate", { ...key, requestId, previousEstimateId, ...input, ...(bindings ? { bindings } : {}) }),
  estimateStatus: (key: EditorKey) => invoke<EditorPlanSnapshot | null>("editor_estimate_status", key),
  cancelEstimate: (key: EditorKey, estimateId: string) => invoke<EditorPlanSnapshot>("editor_cancel_estimate", { ...key, estimateId }),
  validate: (source: string, start: number, end: number, candidate: string) =>
    invoke<void>("editor_validate_format", { source, start, end, candidate }),
};

export function checkEditor<T extends Pick<EditorSnapshot, "editorId" | "connectionId" | "connectionRevision">>(snap: T, target: Target, expectedId?: string): T {
  if (!snap.editorId || snap.connectionId !== target.connectionId || snap.connectionRevision !== target.connectionRevision
    || (expectedId !== undefined && expectedId !== snap.editorId)) throw new Error("Editor target changed.");
  return snap;
}

export function editorOwner(target: Target, editorId: string) {
  return JSON.stringify([editorId, target.sessionId, target.connectionId, target.connectionRevision,
    target.engine, target.database, target.schema, target.host, target.port]);
}

export const transactionNames = { idle: "Idle", active: "Active", failed: "Failed", unknown: "Unknown" };
export const stateNames = {
  queued: "Queued", running: "Running", streaming: "Streaming", cancelling: "Cancelling", completed: "Completed",
  failed: "Failed", cancelled: "Cancelled", outcome_unknown: "Outcome unknown", not_run: "Not run",
};
export const scopeNames = { statement: "Run statement", all: "Run all", selection: "Run selection" };
export function rangeLabel(first: number, last: number) {
  return first === last ? `line ${first}` : `lines ${first}–${last}`;
}
// The native command's public errors contain bounded diagnostic messages only.
export function nativeMessage(error: unknown, fallback: string, maxLength = 512) {
  return typeof error === "string" && error.trim() ? error.slice(0, maxLength) : fallback;
}
