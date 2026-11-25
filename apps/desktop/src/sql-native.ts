import { invoke } from "@tauri-apps/api/core";
import type { EditorPage, EditorRange, EditorScope, EditorSnapshot } from "../../../packages/contracts/src/index";
import type { Target } from "./native";

export type EditorKey = { sessionId: string; editorId: string };
export type SourceRange = { source: string; start: number; end: number; scope: EditorScope };

export const editorApi = {
  open: (sessionId: string) => invoke<EditorSnapshot>("editor_open", { sessionId }),
  peek: (key: EditorKey) => invoke<EditorSnapshot>("editor_peek", key),
  start: (key: EditorKey, requestId: string, previousRunId: string | null, input: SourceRange) =>
    invoke<EditorSnapshot>("editor_start", { ...key, requestId, previousRunId, ...input }),
  cancel: (key: EditorKey, runId: string) => invoke<EditorSnapshot>("editor_cancel", { ...key, runId }),
  page: (key: EditorKey, runId: string, statement: number, index: number) =>
    invoke<EditorPage>("editor_page", { ...key, runId, statement, index }),
  attached: (key: EditorKey) => invoke<boolean>("editor_attached", key),
  close: (key: EditorKey) => invoke<void>("editor_close", key),
  preview: (input: SourceRange) => invoke<EditorRange[]>("editor_preview", { ...input }),
  validate: (source: string, start: number, end: number, candidate: string) =>
    invoke<void>("editor_validate_format", { source, start, end, candidate }),
};

export function checkEditor(snap: EditorSnapshot, target: Target, expectedId?: string) {
  if (!snap.editorId || snap.connectionId !== target.connectionId || snap.connectionRevision !== target.connectionRevision
    || (expectedId !== undefined && expectedId !== snap.editorId)) throw new Error("Editor target changed.");
  return snap;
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
export function nativeMessage(error: unknown, fallback: string) {
  return typeof error === "string" && error.trim() ? error.slice(0, 512) : fallback;
}
