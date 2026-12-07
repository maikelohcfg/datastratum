import { invoke } from "./native";
import { useCallback, useEffect, useRef, useState } from "react";
import type { MongoDesktopError, MongoDesktopPage, MongoEqualityFilter, MongoGridQuery, MongoSlot } from "../../../packages/contracts/src/index";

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

type Owner = { sessionId: string; slot: MongoSlot; generation: number; limit: number; advancing: boolean; page: MongoDesktopPage | null };
type Read = { page: MongoDesktopPage | null; number: number; before: number; busy: boolean; error: MongoDesktopError | null };
const initial: Read = { page: null, number: 0, before: 0, busy: false, error: null };
const count = (page: MongoDesktopPage) => page.data.kind === "catalog" ? page.data.collections.length : page.data.documents.length;

export function hasNext(page: MongoDesktopPage | null) {
  return !!page && (page.data.kind === "catalog" ? page.data.hasMore : page.data.end === "more");
}

function matches(page: MongoDesktopPage, owner: Owner) {
  if (!page || page.sessionId !== owner.sessionId || page.generation !== owner.generation
    || typeof page.pageId !== "string" || !page.pageId || page.pageId === owner.page?.pageId) return false;
  const data = page.data;
  if (owner.slot === "catalog") {
    return data?.kind === "catalog" && Array.isArray(data.collections) && data.collections.length <= owner.limit
      && data.collections.every(name => typeof name === "string" && name.length > 0)
      && typeof data.hasMore === "boolean" && (!data.hasMore || data.collections.length > 0);
  }
  return data?.kind === "documents" && Array.isArray(data.documents) && data.documents.length <= owner.limit
    && data.documents.every(doc => typeof doc?.id === "string" && typeof doc.preview === "string")
    && ["more", "exhausted", "document_too_large", "unrepresentable"].includes(data.end)
    && (data.end !== "more" || data.documents.length > 0);
}

function close(owner: Owner) {
  // The native slot compares this exact generation. A late cleanup cannot retire a newer read.
  const { sessionId, slot, generation } = owner;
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
    setRead({ ...initial, busy: true });
    try {
      const page = await invoke<MongoDesktopPage>("mongo_open", {
        sessionId, slot, generation, limit, collection: collection ?? null, filter: filter ?? null,
        ...(query?.sort || query?.comparison ? { query } : {}),
      });
      if (active.current !== owner) { close(owner); return; }
      if (!matches(page, owner)) throw { kind: "read", message: "The native page does not match this collection read." };
      owner.page = page;
      setRead({ page, number: 1, before: 0, busy: false, error: null });
      return { page };
    } catch (reason) {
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
      setRead(current => ({ page, number: current.number + 1, before: current.before + count(previous), busy: false, error: null }));
    } catch (reason) {
      if (active.current !== owner) return;
      active.current = null;
      close(owner);
      setRead({ ...initial, error: readError(reason) });
    } finally { owner.advancing = false; }
  }, []);
  return { ...read, open, next, reset };
}
