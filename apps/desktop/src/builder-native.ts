import { invoke } from "@tauri-apps/api/core";
import type {
  BuilderEditor,
  BuilderMetadata,
  BuilderPreview,
  BuilderQuery,
  TableDataInfo,
} from "../../../packages/contracts/src/index";
import type { Target } from "./native";
import { editorApi } from "./sql-native";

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

// Retain undelivered requests until native cleanup is acknowledged. No SQL or
// filter values are kept here, and a new window starts with a fresh host session.
type Reclamation = {
  sessionId: string;
  requestId: string;
  adoptedId?: string;
  running: boolean;
  released: boolean;
  attempt: number;
  timer?: ReturnType<typeof setTimeout>;
};
const reclamations = new Map<string, Reclamation>();
const retryDelays = [150, 550, 1300, 3000, 10000, 30000];
const cleanupKey = (sessionId: string, requestId: string) => JSON.stringify([sessionId, requestId]);

export function wakeBuilderCleanup() {
  for (const entry of reclamations.values()) void settle(entry);
}

export function canOpenBuilderEditor() {
  // Refuse another admission before unresolved cleanup could exceed the host's
  // request-history window. Never evict a still-unconfirmed request.
  return reclamations.size < 128;
}

async function acknowledged<T>(work: Promise<T>, milliseconds = 6000): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeout = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error("The native request has not been acknowledged.")), milliseconds);
  });
  try {
    return await Promise.race([work, timeout]);
  } finally {
    clearTimeout(timer);
  }
}

export function handoffReply<T>(work: Promise<T>) {
  return acknowledged(work, 30000);
}

async function closeUndelivered(sessionId: string, editorId: string) {
  const key = { sessionId, editorId };
  try {
    await acknowledged(editorApi.close(key));
    return true;
  } catch (error) {
    if (typeof error === "object" && error !== null && "kind" in error && error.kind === "released")
      return true;
    try {
      return !(await acknowledged(editorApi.attached(key)));
    } catch {
      return false;
    }
  }
}

async function settle(entry: Reclamation) {
  if (entry.running) return;
  clearTimeout(entry.timer);
  entry.running = true;
  const closeId = entry.adoptedId;
  // Request release protects a delivered editor. If adoption may have reached
  // native, the checked but undelivered editor ID needs its own close receipt.
  const [, closed] = await Promise.all([
    entry.released
      ? Promise.resolve()
      : acknowledged(builderNative.release(entry.sessionId, entry.requestId)).then(
          () => {
            entry.released = true;
          },
          () => {},
        ),
    closeId ? closeUndelivered(entry.sessionId, closeId) : Promise.resolve(false),
  ]);
  entry.running = false;
  const finished = entry.adoptedId ? entry.adoptedId === closeId && closed : entry.released;
  if (finished) {
    reclamations.delete(cleanupKey(entry.sessionId, entry.requestId));
    if (!reclamations.size) {
      window.removeEventListener("focus", wakeBuilderCleanup);
      window.removeEventListener("online", wakeBuilderCleanup);
    }
    return;
  }
  const wait = retryDelays[Math.min(entry.attempt++, retryDelays.length - 1)];
  entry.timer = setTimeout(() => {
    void settle(entry);
  }, wait);
}

export function reclaimEditor(sessionId: string, requestId: string, adoptedId?: string) {
  const key = cleanupKey(sessionId, requestId);
  const existing = reclamations.get(key);
  if (existing) {
    if (adoptedId) existing.adoptedId = adoptedId;
    void settle(existing);
    return;
  }
  const entry = { sessionId, requestId, adoptedId, running: false, released: false, attempt: 0 };
  if (!reclamations.size) {
    window.addEventListener("focus", wakeBuilderCleanup);
    window.addEventListener("online", wakeBuilderCleanup);
  }
  reclamations.set(key, entry);
  void settle(entry);
}
