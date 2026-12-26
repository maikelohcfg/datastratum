import { invoke } from "./native";
import { useCallback, useLayoutEffect, useRef, useState } from "react";
import type { KeyBrowserError, KeyEditObservation, KeyGridQuery, KeyInspection, KeyScanPage } from "../../../packages/contracts/src/index";
import { keyFamily, signalReady, type Target } from "./native";
import { boundedBytes, sameBytes } from "./key-bytes";
export function sameKeySource(a: Target, b: Target) {
  return a.connectionId === b.connectionId && a.connectionRevision === b.connectionRevision && a.host === b.host
    && a.port === b.port && a.database === b.database && a.keyUsername === b.keyUsername
    && a.environmentLaunched === b.environmentLaunched && keyFamily(a.engine) === keyFamily(b.engine);
}
let lastGeneration = { session: "", n: 0 };
function nextGeneration(session: string) {
  const key = "datastratum.key.scan-generation." + session;
  let previous = lastGeneration.session === session ? lastGeneration.n : 0;
  try { const n = Number(sessionStorage.getItem(key)); if (Number.isSafeInteger(n)) previous = Math.max(previous, n); }
  catch { /* Native generations still protect this mounted WebView. */ }
  if (previous >= 0xffffffff) throw Error();
  lastGeneration = { session, n: previous + 1 };
  try { sessionStorage.setItem(key, String(lastGeneration.n)); } catch { /* Storage is optional. */ }
  return lastGeneration.n;
}
export function keyFault(value: unknown): KeyBrowserError {
  if (value && typeof value === "object" && "kind" in value && "message" in value && typeof value.message === "string"
    && ["stale", "session_ended", "denied", "read"].includes(String(value.kind))) {
    return { kind: value.kind as KeyBrowserError["kind"], message: value.message, code: "code" in value && typeof value.code === "string" ? value.code : null };
  }
  return { kind: "read", code: null, message: "The native response could not be confirmed." };
}
function validPage(p: KeyScanPage, session: string, gen: number, batch: number, previous?: KeyScanPage | null) {
  if (!p || p.sessionId !== session || p.generation !== gen || p.batch !== batch || !p.pageId || p.pageId === previous?.pageId
    || !["more", "complete", "entry_limit", "key_limit", "byte_limit"].includes(p.end) || !Array.isArray(p.keys) || p.keys.length > 256) return false;
  let total = 0;
  return p.keys.every(k => boundedBytes(k) && (total += k.length) <= 131072);
}
export function validKeyEvidence(r: Pick<KeyInspection, "keyType" | "ttl" | "value">) {
  const type = r.keyType, ttl = r.ttl, value = r.value;
  const validType = type?.kind === "value" ? typeof type.value === "string" && type.value.length > 0 : type?.kind === "error" && !!type.code;
  const validTtl = ttl?.kind === "value" ? typeof ttl.value === "string" && /^(?:-1|-2|0|[1-9]\d{0,18})$/.test(ttl.value)
    && BigInt(ttl.value) <= 9223372036854775807n : ttl?.kind === "error" && !!ttl.code;
  const range = value?.kind === "skipped" || type?.kind === "value" && type.value === "string" &&
    (value?.kind === "error" && !!value.code || value?.kind === "bytes" && boundedBytes(value.bytes) && typeof value.more === "boolean" && (!value.more || value.bytes.length === 4096));
  return validType && validTtl && range;
}
function validInspection(r: KeyInspection, page: KeyScanPage, index: number) {
  return r && r.sessionId === page.sessionId && r.generation === page.generation && r.pageId === page.pageId && r.index === index && validKeyEvidence(r);
}

export const keySearchBatches = 20;
// Bound time between reads too. An in-flight command has its own native timeout.
const keySearchMs = 2_000;
type Scan = { phase: "ready" | "loading" | "page" | "error"; batch: number; page?: KeyScanPage; error?: KeyBrowserError;
  search?: { checked: number; stopping: boolean } };
type Detail = { index: number; reading: boolean; evidence?: KeyInspection; error?: KeyBrowserError };
const initial: Scan = { phase: "ready", batch: 0 };
export function useKeyRead(target: Target, adopt: (next: Target) => void) {
  const [owner, setOwner] = useState(target), [closed, setClosed] = useState(false), [opening, setOpening] = useState(false);
  const [openError, setOpenError] = useState(""), [scan, setScan] = useState<Scan>(initial);
  const [endedCode, setEndedCode] = useState<string | null>(null);
  const [detail, setDetail] = useState<Detail | null>(null);
  const [query, setQuery] = useState<KeyGridQuery>({ pattern: null, exact: null });
  const scanOp = useRef<{ stop: boolean } | null>(null), readOp = useRef<object | null>(null), openOp = useRef<object | null>(null);
  const ended = closed || owner.sessionId !== target.sessionId || !sameKeySource(owner, target);
  // The owning workbench can be replaced while the WebView is waiting for a native reply.
  useLayoutEffect(() => {
    if (ended) { setScan(initial); setDetail(null); setClosed(true); }
    return () => { scanOp.current = null; readOp.current = null; openOp.current = null; };
  }, [ended, owner.sessionId]);
  useLayoutEffect(() => {
    if (ended) return;
    if (scan.page) signalReady(owner.sessionId, scan.page.pageId);
    else if (scan.phase === "ready") signalReady(owner.sessionId, "ready-to-scan");
  }, [owner.sessionId, scan.page, scan.phase, ended]);
  function stop(error: KeyBrowserError) {
    scanOp.current = null; readOp.current = null; setDetail(null);
    if (error.kind === "session_ended") { setClosed(true); setEndedCode(error.code); setScan(initial); }
    else setScan({ phase: "error", batch: 0, error });
  }
  const stopSearch = useCallback(() => {
    const op = scanOp.current;
    if (!op || op.stop) return;
    op.stop = true;
    setScan(s => s.phase === "loading" && s.search ? { ...s, search: { ...s.search, stopping: true } } : s);
  }, []);
  useLayoutEffect(() => {
    window.addEventListener("blur", stopSearch);
    return () => window.removeEventListener("blur", stopSearch);
  }, [stopSearch]);
  async function request(next: boolean, override?: KeyGridQuery) {
    if (ended || scanOp.current || next && scan.page?.end !== "more") return;
    let previous = next ? scan.page : null;
    const op = { stop: false }, requested = override ?? query;
    const searching = requested.pattern != null && requested.exact == null;
    const deadline = performance.now() + keySearchMs;
    if (!next && override) setQuery(override);
    scanOp.current = op; readOp.current = null; setDetail(null);
    try {
      let generation: number;
      try { generation = previous?.generation ?? nextGeneration(owner.sessionId); }
      catch { throw { kind: "session_ended", message: "Open a new session to start another scan.", code: null }; }
      const args = { sessionId: owner.sessionId, generation };
      // A filtered SCAN can return many empty pages before the first match.
      // Preserve the native page and index of every returned key. Never merge pages.
      for (let checked = 1; ; checked++) {
        const batch: number = previous ? previous.batch + 1 : 1;
        const search = searching ? { checked, stopping: false } : undefined;
        setScan({ phase: "loading", batch, search });
        const p: KeyScanPage = previous ? await invoke<KeyScanPage>("key_scan_next", { ...args, pageId: previous.pageId })
          : await invoke<KeyScanPage>("key_scan_start", requested.pattern != null || requested.exact != null ? { ...args, query: requested } : args);
        if (scanOp.current !== op) return;
        if (!validPage(p, owner.sessionId, generation, batch, previous)) throw { kind: "read", code: null, message: "The native reply does not match the requested key scan." };
        if (!search || p.keys.length || p.end !== "more" || checked >= keySearchBatches ||
          op.stop || document.hidden || performance.now() >= deadline) {
          setScan({ phase: "page", page: p, batch, search });
          scanOp.current = null;
          return;
        }
        previous = p;
      }
    } catch (e) { if (scanOp.current === op) stop(keyFault(e)); }
  }
  async function inspect(index: number) {
    const page = scan.page;
    if (!page || ended || scanOp.current || !Number.isInteger(index) || index < 0 || index >= page.keys.length) return;
    const op = {}; readOp.current = op; setDetail({ index, reading: true });
    try {
      const r = await invoke<KeyInspection>("key_inspect", { sessionId: owner.sessionId, generation: page.generation, pageId: page.pageId, index });
      if (readOp.current !== op) return;
      if (!validInspection(r, page, index)) throw { kind: "read", code: null, message: "The native inspection does not match the selected key." };
      setDetail({ index, reading: false, evidence: r });
    } catch (e) {
      if (readOp.current !== op) return;
      const error = keyFault(e);
      if (error.kind === "stale" || error.kind === "session_ended") stop(error);
      else setDetail({ index, reading: false, error });
    } finally { if (readOp.current === op) readOp.current = null; }
  }
  function restoreString(row: KeyInspection, fresh: KeyEditObservation) {
    const page = scan.page;
    if (ended || scanOp.current || readOp.current || !page || detail?.evidence !== row
      || !validInspection(row, page, detail.index) || fresh.sessionId !== page.sessionId || !page.keys[detail.index]
      || !sameBytes(page.keys[detail.index], fresh.key) || !fresh.captureId || row.editDenied) return false;
    // Retain only the row identity. The replacement value, expiry and next
    // edit capture all come from the user's explicit, server-checked refresh.
    const { keyType, ttl, value } = fresh;
    setDetail({ index:detail.index, reading:false, evidence:{
      sessionId:page.sessionId, pageId:page.pageId, generation:page.generation, index:detail.index,
      keyType, ttl, value, captureId:fresh.captureId, editDenied:false,
    } });
    return true;
  }
  async function reopen() {
    if (!ended || openOp.current) return;
    const op = {}; openOp.current = op; setOpening(true); setOpenError("");
    try {
      const next = target.sessionId !== owner.sessionId && sameKeySource(target, owner) ? target :
        await invoke<Target>("key_reopen", { sessionId: owner.sessionId });
      if (openOp.current !== op) return;
      if (!next?.sessionId || next.sessionId === owner.sessionId || !sameKeySource(next, owner)) {
        throw { kind: "read", code: null, message: "The new session does not match the original key browser target." };
      }
      setOwner(next); setClosed(false); setEndedCode(null); setScan(initial); setDetail(null); adopt(next);
      return next;
    } catch (e) { if (openOp.current === op) setOpenError(keyFault(e).message); }
    finally { if (openOp.current === op) { setOpening(false); openOp.current = null; } }
  }
  function endSession(code: string | null = null) { stop({ kind:"session_ended", code, message:"The key session ended." }); }
  return { owner, ended, endedCode, opening, openError, reopen, endSession, scan: ended ? initial : scan, detail: ended ? null : detail, inspect, restoreString, request, query, stopSearch };
}
export type KeyRead = ReturnType<typeof useKeyRead>;
