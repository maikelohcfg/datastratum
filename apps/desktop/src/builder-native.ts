import { invoke } from "@tauri-apps/api/core";
import type {
  BuilderEditor,
  BuilderMetadata,
  BuilderPreview,
  BuilderQuery,
  TableDataInfo,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { acknowledged, createEditorCleanup } from "./editor-handoff";
export { handoffReply } from "./editor-handoff";

export type BuilderSource = { sessionId: string; tabId: string };

export const builderNative = {
  metadata: (source: BuilderSource, foreignKey: number | null, refresh = false) =>
    acknowledged(invoke<BuilderMetadata>("builder_metadata", { ...source, foreignKey, refresh }), 30000),
  preview: (source: BuilderSource, catalogId: string, query: BuilderQuery) =>
    acknowledged(invoke<BuilderPreview>("builder_preview", { ...source, catalogId, query }), 30000),
  open: (source: BuilderSource, requestId: string, catalogId: string, query: BuilderQuery) =>
    invoke<BuilderEditor>("builder_open_editor", { ...source, requestId, catalogId, query }),
  adopt: (sessionId: string, requestId: string, editorId: string) =>
    invoke<void>("builder_adopt_editor", { sessionId, requestId, editorId }),
  release: (sessionId: string, requestId: string) =>
    invoke<string | null>("builder_release_editor", { sessionId, requestId }),
};

export function checkedMetadata(
  information: BuilderMetadata,
  target: Target,
  table: TableDataInfo,
  foreignKey: number | null,
) {
  if (
    !information?.catalogId ||
    information.sourceTabId !== table.tabId ||
    information.connectionId !== target.connectionId ||
    information.connectionRevision !== target.connectionRevision ||
    information.database !== target.database ||
    information.role !== table.role ||
    information.source?.schema !== table.schema ||
    information.source?.name !== table.name ||
    information.foreignKey !== foreignKey ||
    !Array.isArray(information.source.columns) ||
    !Array.isArray(information.relationships)
  ) {
    throw new Error("The native catalog belongs to a different source. Reopen the original Data tab.");
  }
  const relation = information.relationships.find(r => r.id === foreignKey);
  if (
    foreignKey === null
      ? information.target !== null
      : !relation ||
        !information.target ||
        !Array.isArray(information.target.columns) ||
        information.target.schema !== relation.targetSchema ||
        information.target.name !== relation.targetTable
  ) {
    throw new Error("The native relationship changed. Reload its fields and relationships.");
  }
  return information;
}

export function builderMessage(error: unknown, fallback: string) {
  if (typeof error === "string" && error.trim()) return error.slice(0, 512);
  if (error instanceof Error && error.message) return error.message.slice(0, 512);
  if (typeof error === "object" && error && "message" in error && typeof error.message === "string") {
    return error.message.slice(0, 512);
  }
  return fallback;
}

// A Data tab has one native operation slot. Edits queue only the most recent
// preview, including when independent builder panels share the same Data tab.
const tableLanes = new Map<string, Promise<void>>();
const delay = (milliseconds: number) => new Promise<void>(resolve => setTimeout(resolve, milliseconds));

export function inTableLane<T>(source: BuilderSource, current: () => boolean, work: () => Promise<T>) {
  const key = JSON.stringify([source.sessionId, source.tabId]);
  const next = (tableLanes.get(key) ?? Promise.resolve()).then(async () => {
    for (const wait of [0, 90, 210, 400]) {
      if (wait) await delay(wait);
      if (!current()) return undefined;
      try {
        return await work();
      } catch (error) {
        if (wait === 400 || !/another table operation is active/i.test(builderMessage(error, ""))) throw error;
      }
    }
  });
  const complete = next.then(
    () => {},
    () => {},
  );
  tableLanes.set(key, complete);
  void complete.then(() => {
    if (tableLanes.get(key) === complete) tableLanes.delete(key);
  });
  return next;
}

const cleanup = createEditorCleanup(builderNative.release);
export const canOpenBuilderEditor = cleanup.available;
export const wakeBuilderCleanup = cleanup.wake;
export const reclaimEditor = cleanup.reclaim;
