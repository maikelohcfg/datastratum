import { invoke as nativeInvoke, isTauri, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { createContext, useCallback, useContext, useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { MetadataColumns, MetadataPage, WorkbenchContext } from "../../../packages/contracts/src/index";

// Each open connection lives in its own native workspace. Every command names
// exactly one through this header; Rust refuses a missing or closed workspace.
export const workspaceHeader = "datastratum-workspace";

export function workbenchWindowLabel() {
  // Browser previews use the primary shell and have no native window metadata.
  try { return getCurrentWindow().label; } catch { return "main"; }
}
let foreground: string | null = null;
const owners = new Map<string, string>();
// Route cleanup to its original owner even if native has already closed that workspace.
const retiredOwners = new Map<string, string>();
const held = new Map<string, string[]>();
/** The workspace key of the connection pane a component renders in, or null in a single-connection shell. */
export const WorkspaceKey = createContext<string | null>(null);

const foregroundListeners = new Set<() => void>();
export function setForegroundWorkspace(key: string | null) {
  if (foreground === key) return;
  foreground = key;
  // Called while the shell renders; tell subscribers afterwards.
  queueMicrotask(() => { for (const listener of foregroundListeners) listener(); });
}
function subscribeForeground(listener: () => void) {
  foregroundListeners.add(listener);
  return () => { foregroundListeners.delete(listener); };
}
/** Global native events (MCP hand-offs) are taken only by the connection on screen. */
export function isForegroundWorkspace(key: string | null) { return key === null || key === foreground; }
/**
 * Whether the connection pane this component renders in is on screen. Window-level
 * shortcuts and polling timers act only then; a hidden pane stays mounted but idle.
 * Always true in a single-connection shell.
 */
export function useOnScreen() {
  const key = useContext(WorkspaceKey);
  return useSyncExternalStore(subscribeForeground, () => isForegroundWorkspace(key));
}
/** Record which session and analytics ids a workspace has confirmed, replacing its earlier ones. */
export function bindWorkspace(key: string, ids: string[]) {
  for (const id of held.get(key) ?? []) {
    if (ids.includes(id) || owners.get(id) !== key) continue;
    owners.delete(id);
    retiredOwners.set(id, key);
  }
  const oldest = retiredOwners.keys().next().value;
  if (retiredOwners.size > 2048 && oldest !== undefined) retiredOwners.delete(oldest);
  if (ids.length) held.set(key, ids); else held.delete(key);
  for (const id of ids) { retiredOwners.delete(id); owners.set(id, key); }
}
export function forgetWorkspace(key: string) { bindWorkspace(key, []); }

function boundId(args: InvokeArgs | undefined): string | undefined {
  if (!args || typeof args !== "object" || Array.isArray(args) || args instanceof ArrayBuffer || ArrayBuffer.isView(args)) return;
  const record = args as Record<string, unknown>;
  for (const name of ["sessionId", "workspaceId"]) if (typeof record[name] === "string") return record[name] as string;
  for (const value of Object.values(record)) {
    if (value && typeof value === "object" && !Array.isArray(value) && typeof (value as { sessionId?: unknown }).sessionId === "string") {
      return (value as { sessionId: string }).sessionId;
    }
  }
}

/**
 * Invoke a native command in one connection workspace: the explicit `workspace`,
 * else the workspace that confirmed the session named in the arguments, else the
 * connection on screen (user-initiated commands that open a session).
 */
export function invoke<T>(command: string, args?: InvokeArgs, options?: Partial<InvokeOptions> & { workspace?: string | null }): Promise<T> {
  const { workspace, headers: given } = options ?? {};
  const id = boundId(args);
  const key = workspace ?? (id === undefined ? undefined : (owners.get(id) ?? retiredOwners.get(id))) ?? foreground;
  // Browser previews have no native host and no page number.
  if (!isTauri()) {
    if (!key) return nativeInvoke<T>(command, args, given ? { headers: given } : undefined);
    const headers = new Headers(given);
    headers.set(workspaceHeader, key);
    return nativeInvoke<T>(command, args, { headers: Object.fromEntries(headers) });
  }
  return startPage().then(page => {
    const headers = new Headers(given);
    if (key) headers.set(workspaceHeader, key);
    headers.set(pageHeader, page);
    return nativeInvoke<T>(command, args, { headers: Object.fromEntries(headers) }).catch(reason => {
      // The host refused this page's own number: it no longer takes this page for the
      // window's. Say so, rather than let every later command fail on its own.
      if (gateRefusal(command, reason)) failPage();
      throw reason;
    });
  });
}

// A reload keeps the window and its connections, so the host tells this page from the
// one it replaced by a number it gives each page once. Every command carries it; the host
// refuses one from a replaced page. This is not a security boundary: it only keeps a late
// request of an old page from acting on the connections this page shows.
export const pageHeader = "datastratum-page";
const pageWait = 10_000;
let page: Promise<string> | null = null;
let pageFailure: string | null = null;
const pageListeners = new Set<() => void>();
const pageNotConfirmed = "DataStratum could not confirm this window’s page, so it sends nothing to your connections from it.";

function failPage() {
  if (pageFailure) return;
  pageFailure = pageNotConfirmed;
  for (const listener of pageListeners) listener();
}

/** The host's page gate refusal of `command`, as `page.rs` words it. */
function gateRefusal(command: string, reason: unknown) {
  return typeof reason === "string" && reason.startsWith(`${command} was refused for window `)
    && reason.endsWith(": it did not come from the page the window shows now.");
}

/** Ask the host for this page's number, once. Every command waits for it. */
export function startPage(): Promise<string> {
  page ??= new Promise<string>((resolve, reject) => {
    let late = false;
    const timer = window.setTimeout(() => { late = true; reject(new Error("no answer")); }, pageWait);
    nativeInvoke<unknown>("workbench_page").then(number => {
      window.clearTimeout(timer);
      if (!(typeof number === "number" && Number.isSafeInteger(number) && number > 0)) reject(new Error("invalid page number"));
      else if (!late) resolve(String(number));
      else {
        // A slow start: the host gave this page its number after all. Commands from now
        // on carry it, and the window leaves the failure screen.
        page = Promise.resolve(String(number));
        pageFailure = null;
        for (const listener of pageListeners) listener();
      }
    }, reason => { window.clearTimeout(timer); reject(reason); });
  }).catch(() => {
    failPage();
    throw pageNotConfirmed;
  });
  return page;
}

/** Why this page could not start, or null while it is starting or has started. */
export function usePageFailure() {
  return useSyncExternalStore(listener => { pageListeners.add(listener); return () => { pageListeners.delete(listener); }; }, () => pageFailure);
}

/** Session and analytics ids a confirmed context owns. */
export function contextIds(context: WorkbenchContext): string[] {
  switch (context.state) {
    case "connected": return [context.target.sessionId];
    case "sqlite": case "sqlite_closed": case "duckdb": case "duckdb_closed": return [context.receipt.sessionId];
    case "analytics": return [context.workspaceId];
    default: return [];
  }
}

export type Target = Extract<WorkbenchContext, { state: "connected" }>["target"];
export function keyFamily(label: string) { return /^(Redis|Valkey)(?:\s|$)/.exec(label)?.[1]; }
export type SessionContext = WorkbenchContext | { state: "loading" } | { state: "unavailable"; sqlstate?: string; engine?: "mongodb" | "redis" | "valkey"; message?: string };
export const pageLimit = 100;

// Each file has its own 30-second session check. Wake only the subscribers
// for that session, even if several workspaces display the same file name.
const sqliteSessionChecks = new EventTarget();
export function onSqliteSessionCheck(sessionId: string, check: () => void) {
  sqliteSessionChecks.addEventListener(sessionId, check);
  return () => sqliteSessionChecks.removeEventListener(sessionId, check);
}

export function closedProfileMessage(changed: boolean) {
  return changed ? "Profile changed. Reopen it to reconnect." : "Session closed. Reopen the saved profile to reconnect.";
}

export function nativeSqlstate(error: unknown): string | undefined {
  return typeof error === "string" ? /\bSQLSTATE ([0-9A-Z]{5})\b/.exec(error)?.[1] : undefined;
}

export function useWorkbenchContext(workspace: string | null = null, initial?: WorkbenchContext) {
  const native = isTauri();
  const [context, setContext] = useState<SessionContext>(initial ?? { state: native ? "loading" : "disconnected" });
  const [attempt, setAttempt] = useState(0);
  const request = useRef(0);
  const refresh = useCallback(() => setAttempt(n => n + 1), []);

  const read = useCallback((retry: boolean, showLoading: boolean) => {
    if (!native) return;
    const issued = ++request.current;
    if (showLoading) setContext({ state: "loading" });
    return invoke<WorkbenchContext>("workbench_context", { retry }, workspace ? { workspace } : undefined).then(
      next => {
        if (issued !== request.current) return;
        setContext(previous => {
          // File health probes return fresh objects even when all receipt fields
          // are unchanged. Preserve identity only for an exact match.
          if (previous.state === "sqlite" && next.state === "sqlite") {
            const keys = Object.keys(next.receipt) as (keyof typeof next.receipt)[];
            if (keys.length === Object.keys(previous.receipt).length &&
                keys.every(key => Object.hasOwn(previous.receipt, key) && previous.receipt[key] === next.receipt[key])) return previous;
          }
          if (previous.state === "connected" && next.state === "connected"
            && (Object.keys(next.target) as (keyof Target)[]).every(key => previous.target[key] === next.target[key])) return previous;
          return next;
        });
        return next;
      },
      (error: unknown): undefined => {
        if (issued !== request.current) return;
        if (error && typeof error === "object" && "engine" in error && (error.engine === "mongodb" || error.engine === "redis" || error.engine === "valkey")) {
          const message = "message" in error && typeof error.message === "string" ? error.message
            : error.engine === "mongodb" ? "MongoDB could not open the session." : "The native connection could not open the session.";
          setContext({ state: "unavailable", engine: error.engine, message });
        } else setContext({ state: "unavailable", sqlstate: nativeSqlstate(error) });
      },
    );
  }, [native, workspace]);
  useEffect(() => {
    read(attempt > 0, attempt > 0 || !initial);
    return () => { request.current++; };
  // Reused, previously idle workspaces can receive a new native sample after mount.
  // Reconfirm the host's current state instead of installing a cached receipt.
  }, [read, attempt, initial]);

  const checkCurrent = useCallback(async () => read(false, false), [read]);
  const sqliteSession = context.state === "sqlite" ? context.receipt.sessionId : null;
  useEffect(() => {
    if (context.state !== "connected" && context.state !== "sqlite") return;
    function checkVisible() {
      if (document.visibilityState !== "visible") return;
      if (sqliteSession !== null) sqliteSessionChecks.dispatchEvent(new Event(sqliteSession));
      checkCurrent();
    }
    window.addEventListener("focus", checkVisible);
    document.addEventListener("visibilitychange", checkVisible);
    // MySQL, MariaDB and SQL Server also ping the existing session. Polling never opens a new saved connection.
    const timer = window.setInterval(checkVisible, 30_000);
    return () => {
      window.removeEventListener("focus", checkVisible);
      document.removeEventListener("visibilitychange", checkVisible);
      window.clearInterval(timer);
    };
  }, [context.state, sqliteSession, checkCurrent]);

  const accept = useCallback((next: WorkbenchContext) => { request.current++; setContext(next); }, []);
  // Bind during render so the children's first effects already route to this workspace.
  // Transient states keep the last confirmed sessions, as the documents do.
  if (workspace && context.state !== "loading" && context.state !== "unavailable") bindWorkspace(workspace, contextIds(context));
  return { context, refresh, checkCurrent, accept };
}

export function signalReady(sessionId?: string, firstObject?: string) {
  if (isTauri()) {
    const args = sessionId !== undefined && firstObject !== undefined ? { sessionId, firstObject } : {};
    void invoke("shell_ready", args).catch(() => console.error("Could not signal native shell readiness"));
  }
}

export async function schemaObjects(target: Target, after: string | null, search = ""): Promise<MetadataPage> {
  const page = await invoke<MetadataPage>("schema_objects", {
    sessionId: target.sessionId, schema: target.schema, after, limit: pageLimit, ...(search && {search}),
  });
  if (page.context.sessionId !== target.sessionId || page.context.connectionId !== target.connectionId
    || page.context.connectionRevision !== target.connectionRevision || page.schema !== target.schema
    || page.objects.length > pageLimit) {
    throw new Error("The catalog response does not match the requested target.");
  }
  return page;
}

export async function schemaColumns(target:Target,schema:string,table:string){
  const page=await invoke<MetadataColumns>("schema_columns",{sessionId:target.sessionId,schema,table});
  if(page.sessionId!==target.sessionId || page.connectionRevision!==target.connectionRevision || page.schema!==schema || page.table!==table ||
    typeof page.truncated!=="boolean" || !Array.isArray(page.columns) || page.columns.length>256 || new Set(page.columns.map(c=>c.name)).size!==page.columns.length ||
    page.columns.some(c=>typeof c.name!=="string" || !c.name || typeof c.nativeType!=="string" || !c.nativeType))throw Error("Column metadata does not match the selected relation.");
  return page.columns;
}
