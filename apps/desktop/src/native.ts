import { invoke, isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import type { MetadataColumns, MetadataPage, WorkbenchContext } from "../../../packages/contracts/src/index";

export type Target = Extract<WorkbenchContext, { state: "connected" }>["target"];
export function keyFamily(label: string) { return /^(Redis|Valkey)(?:\s|$)/.exec(label)?.[1]; }
export type SessionContext = WorkbenchContext | { state: "loading" } | { state: "unavailable"; sqlstate?: string; engine?: "mongodb" | "redis" | "valkey"; message?: string };
export const pageLimit = 100;
export const sqliteSessionChecks = new EventTarget();

export function closedProfileMessage(changed: boolean) {
  return changed ? "Profile changed. Reopen it to reconnect." : "Session closed. Reopen the saved profile to reconnect.";
}

export function nativeSqlstate(error: unknown): string | undefined {
  return typeof error === "string" ? /\bSQLSTATE ([0-9A-Z]{5})\b/.exec(error)?.[1] : undefined;
}

export function useWorkbenchContext() {
  const native = isTauri();
  const [context, setContext] = useState<SessionContext>({ state: native ? "loading" : "disconnected" });
  const [attempt, setAttempt] = useState(0);
  const request = useRef(0);
  const refresh = useCallback(() => setAttempt(n => n + 1), []);

  const read = useCallback((retry: boolean, showLoading: boolean) => {
    if (!native) return;
    const issued = ++request.current;
    if (showLoading) setContext({ state: "loading" });
    return invoke<WorkbenchContext>("workbench_context", { retry }).then(
      next => {
        if (issued !== request.current) return;
        setContext(previous => {
          if (previous.state === "connected" && next.state === "connected"
            && (Object.keys(next.target) as (keyof Target)[]).every(key => previous.target[key] === next.target[key])) return previous;
          return next;
        });
      },
      (error: unknown) => {
        if (issued !== request.current) return;
        if (error && typeof error === "object" && "engine" in error && (error.engine === "mongodb" || error.engine === "redis" || error.engine === "valkey")) {
          const message = "message" in error && typeof error.message === "string" ? error.message
            : error.engine === "mongodb" ? "MongoDB could not open the session." : "The native connection could not open the session.";
          setContext({ state: "unavailable", engine: error.engine, message });
        } else setContext({ state: "unavailable", sqlstate: nativeSqlstate(error) });
      },
    );
  }, [native]);
  useEffect(() => {
    read(attempt > 0, true);
    return () => { request.current++; };
  }, [read, attempt]);

  const checkCurrent = useCallback(() => read(false, false), [read]);
  useEffect(() => {
    if (context.state !== "connected" && context.state !== "sqlite") return;
    function checkVisible() {
      if (document.visibilityState !== "visible") return;
      if (context.state === "sqlite") sqliteSessionChecks.dispatchEvent(new Event("check"));
      checkCurrent();
    }
    window.addEventListener("focus", checkVisible);
    document.addEventListener("visibilitychange", checkVisible);
    // MySQL and MariaDB also ping the existing session. Polling never opens a new saved connection.
    const timer = window.setInterval(checkVisible, 30_000);
    return () => {
      window.removeEventListener("focus", checkVisible);
      document.removeEventListener("visibilitychange", checkVisible);
      window.clearInterval(timer);
    };
  }, [context.state, checkCurrent]);

  const accept = useCallback((next: WorkbenchContext) => { request.current++; setContext(next); }, []);
  return { context, refresh, checkCurrent, accept };
}

export function signalReady(sessionId?: string, firstObject?: string) {
  if (isTauri()) {
    const args = sessionId !== undefined && firstObject !== undefined ? { sessionId, firstObject } : {};
    void invoke("shell_ready", args).catch(() => console.error("Could not signal native shell readiness"));
  }
}

export async function schemaObjects(target: Target, after: string | null): Promise<MetadataPage> {
  const page = await invoke<MetadataPage>("schema_objects", {
    sessionId: target.sessionId, schema: target.schema, after, limit: pageLimit,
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
