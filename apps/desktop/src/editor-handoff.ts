import { invoke } from "@tauri-apps/api/core";
import type { DraftTicketKind } from "../../../packages/contracts/src/index";
import { editorApi } from "./sql-native";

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
export async function acknowledged<T>(work: Promise<T>, milliseconds = 6000): Promise<T> {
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

export function issueEditorTicket(sessionId: string, kind: DraftTicketKind) {
  return handoffReply(invoke<string>("editor_draft_ticket", { sessionId, kind }));
}

// Only this definitive native rejection allows an open retry to change IDs.
export function expiredEditorTicket(error: unknown) {
  const message = typeof error === "object" && error !== null && "message" in error ? error.message : error;
  return message === "This SQL draft ticket expired. Request a new ticket.";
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

export function createEditorCleanup(release: (sessionId: string, requestId: string) => Promise<string | null>) {
  const reclamations = new Map<string, Reclamation>();
  const retryDelays = [150, 550, 1300, 3000, 10000, 30000];
  const cleanupKey = (sessionId: string, requestId: string) => JSON.stringify([sessionId, requestId]);

  function wake() {
    for (const entry of reclamations.values()) void settle(entry);
  }

  function available() {
    // Bound outstanding cleanup without evicting a still-unconfirmed request.
    return reclamations.size < 128;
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
        : acknowledged(release(entry.sessionId, entry.requestId)).then(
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
        window.removeEventListener("focus", wake);
        window.removeEventListener("online", wake);
      }
      return;
    }
    const wait = retryDelays[Math.min(entry.attempt++, retryDelays.length - 1)];
    entry.timer = setTimeout(() => {
      void settle(entry);
    }, wait);
  }

  function reclaim(sessionId: string, requestId: string, adoptedId?: string) {
    const key = cleanupKey(sessionId, requestId);
    const existing = reclamations.get(key);
    if (existing) {
      if (adoptedId) existing.adoptedId = adoptedId;
      void settle(existing);
      return;
    }
    const entry = { sessionId, requestId, adoptedId, running: false, released: false, attempt: 0 };
    if (!reclamations.size) {
      window.addEventListener("focus", wake);
      window.addEventListener("online", wake);
    }
    reclamations.set(key, entry);
    void settle(entry);
  }
  return { available, wake, reclaim };
}
