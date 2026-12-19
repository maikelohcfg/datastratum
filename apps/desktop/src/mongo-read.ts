import { invoke } from "./native";
import { useCallback, useEffect, useRef, useState } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoEqualityFilter, MongoGridQuery, MongoSlot, MongoTurn } from "../../../packages/contracts/src/index";

export function readError(value: unknown): MongoDesktopError {
  if (value && typeof value === "object" && "kind" in value && "message" in value
    && typeof value.message === "string") {
    const kind = value.kind;
    if (kind === "stale" || kind === "permission_denied" || kind === "unavailable"
      || kind === "timeout" || kind === "invalid_filter" || kind === "read") {
      return { kind, code: "code" in value && typeof value.code === "number" ? value.code : null, message: value.message };
    }
  }
  return { kind: "read", code: null, message: "The native collection read could not be completed." };
}

const issued = new Map<string, number>();

function nextGeneration(sessionId: string, slot: MongoSlot) {
  const key = "datastratum.mongo.generation." + sessionId + "." + slot;
  let previous = issued.get(key) ?? 0;
  try {
    const stored = Number(sessionStorage.getItem(key));
    if (Number.isSafeInteger(stored)) previous = Math.max(previous, stored);
  } catch { /* In-memory generations still protect this WebView. */ }
  if (previous >= 0xffffffff) throw new Error("Reopen the native session to start another read.");
  const next = previous + 1;
  issued.set(key, next);
  try { sessionStorage.setItem(key, String(next)); } catch { /* Storage can be disabled. */ }
  return next;
}

type Owner = { sessionId: string; slot: MongoSlot; generation: number; limit: number; advancing: boolean; page: MongoDesktopPage | null;
  reading?: string; cancelled?: string };
/** A collection read or count that is running, so the screen can offer Keep waiting and Cancel. */
export type MongoReading = { token: string; startedAt: number; label: string };
type Read = { page: MongoDesktopPage | null; number: number | null; before: number; busy: boolean; error: MongoDesktopError | null;
  reading: MongoReading | null; problem: string };
const initial: Read = { page: null, number: 0, before: 0, busy: false, error: null, reading: null, problem: "" };
const count = (page: MongoDesktopPage) => page.data.kind === "catalog" ? page.data.collections.length : page.data.documents.length;

export function hasNext(page: MongoDesktopPage | null) {
  return !!page && (page.data.kind === "catalog" ? page.data.hasMore : page.data.end === "more");
}

const optional = (value: unknown, type: "boolean" | "string" | "number") => value === undefined || value === null || typeof value === type;

/** Where a keyed page sits: its row number from the server when known, else none. */
export function rowStart(page: MongoDesktopPage | null) {
  return page?.data.kind === "documents" && typeof page.data.rowStart === "number" ? page.data.rowStart : null;
}

/** Why the automatic count of a small collection failed, or nothing. */
const countProblem = (page: MongoDesktopPage) =>
  page.data.kind === "documents" && page.data.countProblem ? "The documents could not be counted: " + page.data.countProblem : "";

function matches(page: MongoDesktopPage, owner: Owner, same = false) {
  if (!page || page.sessionId !== owner.sessionId || page.generation !== owner.generation
    || typeof page.pageId !== "string" || !page.pageId || page.pageId === owner.page?.pageId && !same) return false;
  const data = page.data;
  if (owner.slot === "catalog") {
    return data?.kind === "catalog" && Array.isArray(data.collections) && data.collections.length <= owner.limit
      && data.collections.every(name => typeof name === "string" && name.length > 0)
      && typeof data.hasMore === "boolean" && (!data.hasMore || data.collections.length > 0);
  }
  return data?.kind === "documents" && Array.isArray(data.documents) && data.documents.length <= owner.limit
    && data.documents.every(doc => typeof doc?.id === "string" && typeof doc.preview === "string")
    && ["more", "exhausted", "document_too_large", "unrepresentable"].includes(data.end)
    && (data.end !== "more" || data.documents.length > 0)
    && optional(data.hasPrevious, "boolean") && optional(data.fromEnd, "boolean") && optional(data.rowStart, "number")
    && optional(data.countProblem, "string")
    && [data.rowCount, data.estimate].every(value => optional(value, "string") && (typeof value !== "string" || /^\d+$/.test(value)));
}

function close(owner: Owner) {
  // The native slot compares this exact generation. A late cleanup cannot retire a newer read.
  const { sessionId, slot, generation } = owner;
  // A read still running is stopped on the server before the slot is retired.
  if (owner.reading) void invoke("mongo_cancel", { sessionId, token: owner.reading }).catch(() => {});
  void invoke("mongo_close", { sessionId, slot, generation }).catch(() => {});
}

export function useMongoRead(sessionId: string, slot: MongoSlot) {
  const active = useRef<Owner | null>(null);
  const [read, setRead] = useState<Read>(initial);

  const reset = useCallback(() => {
    const old = active.current;
    active.current = null;
    if (old) close(old);
    setRead(initial);
  }, []);

  useEffect(() => () => {
    const owner = active.current;
    if (owner?.sessionId === sessionId && owner.slot === slot) {
      active.current = null;
      close(owner);
    }
  }, [sessionId, slot]);

  const open = useCallback(async (limit: number, collection?: string, filter?: MongoEqualityFilter | null, query?: MongoGridQuery | null) => {
    const old = active.current;
    if (old) close(old);
    active.current = null;
    let generation: number;
    try { generation = nextGeneration(sessionId, slot); }
    catch {
      const error = { kind: "read" as const, code: null, message: "Reopen the native session to start another read." };
      setRead({ ...initial, error });
      return { error };
    }
    const owner: Owner = { sessionId, slot, generation, advancing: false, page: null, limit };
    active.current = owner;
    // A collection's first page and automatic count have no time limit, so they carry a token
    // that Cancel and Close stop. The catalog keeps its time limits.
    const token = slot === "collection" ? crypto.randomUUID() : undefined;
    owner.reading = token;
    setRead({ ...initial, busy: true, reading: token ? { token, startedAt: Date.now(), label: "Opening the collection" } : null });
    try {
      const page = await invoke<MongoDesktopPage>("mongo_open", {
        sessionId, slot, generation, limit, collection: collection ?? null, filter: filter ?? null,
        ...(query?.sort || query?.comparison ? { query } : {}), ...(token ? { token } : {}),
      });
      if (owner.reading === token) owner.reading = undefined;
      if (active.current !== owner) { close(owner); return; }
      if (!matches(page, owner)) throw { kind: "read", message: "The native page does not match this collection read." };
      owner.page = page;
      setRead({ ...initial, page, number: 1, problem: countProblem(page) });
      return { page };
    } catch (reason) {
      if (owner.reading === token) owner.reading = undefined;
      if (active.current !== owner) return;
      active.current = null;
      close(owner);
      const error = readError(reason);
      setRead({ ...initial, error });
      return { error };
    }
  }, [sessionId, slot]);

  const next = useCallback(async () => {
    const owner = active.current;
    const previous = owner?.page;
    if (!owner || !previous || owner.advancing || !hasNext(previous)) return;
    owner.advancing = true;
    setRead(current => ({ ...current, busy: true }));
    try {
      const page = await invoke<MongoDesktopPage>("mongo_next", {
        sessionId: owner.sessionId, slot: owner.slot, generation: owner.generation, pageId: previous.pageId,
      });
      if (active.current !== owner || owner.page !== previous) return;
      if (!matches(page, owner)) throw { kind: "read", message: "The native page does not continue this collection read." };
      owner.page = page;
      setRead(current => ({ ...current, page, number: (current.number ?? 0) + 1, before: current.before + count(previous), busy: false, error: null }));
    } catch (reason) {
      if (active.current !== owner) return;
      active.current = null;
      close(owner);
      setRead({ ...initial, error: readError(reason) });
    } finally { owner.advancing = false; }
  }, []);

  /** One keyed step through the collection. A failure keeps the current page and reports a problem. */
  const turn = useCallback(async (turn: MongoTurn) => {
    const owner = active.current;
    const previous = owner?.page;
    if (!owner || !previous || owner.advancing || owner.slot !== "collection") return;
    owner.advancing = true;
    const token = crypto.randomUUID();
    owner.reading = token;
    const label = turn === "count" ? "Counting documents" : "Reading documents";
    setRead(current => ({ ...current, busy: true, problem: "", reading: { token, startedAt: Date.now(), label } }));
    try {
      const page = await invoke<MongoDesktopPage>("mongo_turn", {
        sessionId: owner.sessionId, generation: owner.generation, pageId: previous.pageId, turn, token,
      });
      if (active.current !== owner || owner.page !== previous) return;
      if (!matches(page, owner, true)) throw { kind: "read", message: "The native page does not continue this collection read." };
      owner.page = page;
      // A cancel that lands after the read finished leaves the new page, and says nothing.
      // The host returns the same page when it stops a read, and no count when it stops one.
      const stopped = owner.cancelled === token && (turn === "count"
        ? page.data.kind === "documents" && page.data.rowCount == null
        : page.pageId === previous.pageId);
      const start = rowStart(page);
      setRead(current => ({ ...current, page, busy: false, error: null, reading: null,
        number: start === null ? null : Math.floor(start / owner.limit) + 1, before: start ?? 0,
        problem: !stopped ? countProblem(page) : turn === "count" ? "The count was cancelled." : "The read was cancelled. The previous page is still shown." }));
    } catch (reason) {
      if (active.current !== owner) return;
      const error = readError(reason);
      if (error.kind === "stale") {
        active.current = null;
        close(owner);
        setRead({ ...initial, error });
      } else {
        setRead(current => ({ ...current, busy: false, reading: null,
          problem: error.message + (error.code === null ? "" : " · Server code " + error.code) }));
      }
    } finally {
      owner.advancing = false;
      if (owner.reading === token) owner.reading = undefined;
    }
  }, []);

  /** Stops the running collection read or count on the server. */
  const cancel = useCallback(() => {
    const owner = active.current;
    if (!owner?.reading) return;
    owner.cancelled = owner.reading;
    void invoke("mongo_cancel", { sessionId: owner.sessionId, token: owner.reading })
      .catch(reason => setRead(current => ({ ...current, problem: readError(reason).message })));
  }, []);

  return { ...read, open, next, reset, turn, cancel };
}
