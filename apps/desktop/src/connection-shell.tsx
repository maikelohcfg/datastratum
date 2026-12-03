import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "./icons";
import { navigateTabs } from "./layout";
import { forgetWorkspace, invoke, keyFamily, setForegroundWorkspace, WorkspaceKey, type SessionContext } from "./native";
import { nativeMessage } from "./sql-native";
import { CloseReview } from "./workbench";
import "./connection-shell.css";

/** What the connection strip shows for one workspace. Text carries every state; colour only repeats it. */
export type ConnectionSummary = {
  label: string; engine: string; environment: string; state: string;
  /** A database session or file is open, so closing it ends native work. */
  live: boolean;
  /** The saved profile this workspace holds. A profile is open in at most one workspace. */
  profileId: string | null;
  production: boolean;
};
export type ProfileRequest = { profile: string | null; serial: number };
export type PaneProps = {
  workspace: string;
  report: (summary: ConnectionSummary) => void;
  request: ProfileRequest | null;
  /** Open a profile in another workspace. False keeps it in the asking workspace. */
  routeProfile: (profile: string | null) => boolean;
};

const MAX_WORKSPACES = 16;
const empty: ConnectionSummary = { label: "New connection", engine: "", environment: "", state: "Not connected", live: false, profileId: null, production: false };

function engineName(engine: string) {
  return keyFamily(engine) ?? engine;
}

export function summarize(context: SessionContext): ConnectionSummary {
  switch (context.state) {
    case "connected": {
      const t = context.target;
      return { label: t.connectionName, engine: engineName(t.engine), environment: t.environment,
        state: t.transaction && t.transaction !== "Idle" ? "Connected · " + t.transaction : "Connected", live: true,
        profileId: t.environmentLaunched ? null : t.connectionId, production: /prod/i.test(t.environment) };
    }
    case "sqlite": case "sqlite_closed":
      return { label: context.receipt.name, engine: "SQLite", environment: context.receipt.access === "read_only" ? "Read only" : "Local file",
        state: context.state === "sqlite" ? "Open" : "Closed", live: context.state === "sqlite", profileId: null, production: false };
    case "duckdb": case "duckdb_closed":
      return { label: context.receipt.name, engine: "DuckDB", environment: "Local source",
        state: context.state === "duckdb" ? "Open" : "Closed", live: context.state === "duckdb", profileId: null, production: false };
    case "analytics":
      return { label: "Local analytics", engine: "DuckDB", environment: "Local", state: "Open", live: true, profileId: null, production: false };
    case "loading": return { ...empty, label: "Connection", state: "Checking" };
    case "unavailable": return { ...empty, label: context.engine ? engineName(context.engine) : "Connection", state: "Unavailable", live: true };
    case "profile_closed": return { ...empty, state: context.changed ? "Profile changed" : "Session closed" };
    default: return empty;
  }
}

function same(a: ConnectionSummary | undefined, b: ConnectionSummary) {
  return !!a && (Object.keys(b) as (keyof ConnectionSummary)[]).every(k => a[k] === b[k]);
}

/**
 * Hold several database connections in one window. Each pane keeps its own native
 * workspace, documents, results and transactions; hidden panes stay mounted and inert.
 */
export function ConnectionShell({ pane, single }: { pane: (props: PaneProps) => ReactNode; single: ReactNode }) {
  const [solo, setSolo] = useState(() => !isTauri());
  const [keys, setKeys] = useState<string[] | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const [summaries, setSummaries] = useState<Record<string, ConnectionSummary>>({});
  const [requests, setRequests] = useState<Record<string, ProfileRequest>>({});
  const [closing, setClosing] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const serial = useRef(0);
  const latest = useRef({ keys, summaries });
  latest.current = { keys, summaries };
  // Session-less commands a person starts (connect, pick a file) go to the pane on screen.
  setForegroundWorkspace(solo ? null : active);

  useEffect(() => {
    if (solo) return;
    let live = true;
    invoke<string[]>("workspaces_list").then(list => {
      if (!live) return;
      if (!Array.isArray(list) || !list.length || !list.every(k => typeof k === "string")) { setSolo(true); return; }
      setKeys(list);
      setActive(list[0]);
    }, () => { if (live) setSolo(true); });
    return () => { live = false; };
  }, [solo]);

  const reporters = useRef(new Map<string, (summary: ConnectionSummary) => void>());
  const reporter = (key: string) => {
    let report = reporters.current.get(key);
    if (!report) {
      report = summary => setSummaries(old => same(old[key], summary) ? old : { ...old, [key]: summary });
      reporters.current.set(key, report);
    }
    return report;
  };

  const place = useCallback((key: string, profile?: string | null) => {
    setKeys(old => old && !old.includes(key) ? [...old, key] : old);
    if (profile !== undefined) setRequests(old => ({ ...old, [key]: { profile, serial: ++serial.current } }));
    setActive(key);
    setNotice("");
  }, []);

  const openWorkspace = useCallback((from: string | null, profile?: string | null) => {
    const { keys: open, summaries: seen } = latest.current;
    const idle = open?.find(k => k !== from && seen[k] && !seen[k].live && seen[k].state === "Not connected");
    if (idle) { place(idle, profile); return; }
    invoke<string>("workspace_open").then(key => place(key, profile),
      reason => setNotice(nativeMessage(reason, "Another connection could not be opened.")));
  }, [place]);

  const routers = useRef(new Map<string, (profile: string | null) => boolean>());
  const router = (key: string) => {
    let route = routers.current.get(key);
    if (!route) {
      route = profile => {
        const { keys: open, summaries: seen } = latest.current;
        if (!open) return false;
        const holder = profile ? open.find(k => seen[k]?.profileId === profile) : undefined;
        if (holder === key) return false;
        if (holder) { setActive(holder); return true; }
        openWorkspace(key, profile);
        return true;
      };
      routers.current.set(key, route);
    }
    return route;
  };

  async function close(key: string) {
    setClosing(null);
    const before = latest.current.keys ?? [];
    const index = before.indexOf(key);
    // Unmount first so each document releases its native editors through its own workspace.
    setKeys(before.filter(k => k !== key));
    await new Promise(resolve => setTimeout(resolve, 0));
    try {
      const list = await invoke<string[]>("workspace_close", {}, { workspace: key });
      forgetWorkspace(key);
      reporters.current.delete(key);
      routers.current.delete(key);
      setSummaries(({ [key]: _, ...rest }) => rest);
      setRequests(({ [key]: _, ...rest }) => rest);
      setKeys(list);
      setActive(current => current && current !== key && list.includes(current) ? current : list[Math.min(Math.max(index, 0), list.length - 1)] ?? null);
    } catch (reason) {
      setKeys(before);
      setNotice(nativeMessage(reason, "The connection did not confirm that it closed. Verify outstanding work before retrying."));
    }
  }

  if (solo) return <>{single}</>;
  if (!keys) return <div className="empty-workspace" role="status">Opening workbench…</div>;
  const closingSummary = closing ? summaries[closing] ?? empty : null;
  return <div className="connection-shell">
    <nav className="connection-strip" aria-label="Connections">
      <div className="connection-tabs" role="tablist" aria-label="Open connections" onKeyDown={navigateTabs}>
        {keys.map(key => {
          const s = summaries[key] ?? { ...empty, label: "Connection", state: "Checking" };
          const selected = key === active;
          return <div key={key} role="presentation" className={"connection-tab" + (s.production ? " production" : "") + (s.live ? " live" : "")}>
            <button role="tab" id={"connection-tab-" + key} aria-selected={selected} aria-controls={"connection-pane-" + key}
              tabIndex={selected ? 0 : -1} onClick={() => setActive(key)}>
              {s.engine && <span className="connection-tab-engine">{s.engine}</span>}
              <span className="connection-tab-name">{s.label}</span>
              {s.environment && <span className="connection-tab-environment">{s.environment}</span>}
              <span className="connection-tab-state">{s.state}</span>
            </button>
            <button className="connection-tab-close" aria-label={"Close connection " + s.label} title="Close connection"
              onClick={() => s.live ? setClosing(key) : void close(key)}><Icon name="close"/></button>
          </div>;
        })}
      </div>
      <button className="connection-new" aria-label="Open another connection" title="Open another connection"
        disabled={keys.length >= MAX_WORKSPACES} onClick={() => openWorkspace(null)}><Icon name="plus"/></button>
      {notice && <p className="connection-notice" role="status">{notice}</p>}
    </nav>
    {keys.map(key => <WorkspaceKey.Provider key={key} value={key}>
      <div className="connection-pane" id={"connection-pane-" + key} role="tabpanel" aria-labelledby={"connection-tab-" + key}
        hidden={key !== active} inert={key !== active}>
        {pane({ workspace: key, report: reporter(key), request: requests[key] ?? null, routeProfile: router(key) })}
      </div>
    </WorkspaceKey.Provider>)}
    {closing && closingSummary && <CloseReview title={"Close " + closingSummary.label + "?"} action="Close connection"
      body={"Closing ends this connection’s sessions and discards its unsent SQL, results and staged edits. An open transaction rolls back. Other connections stay open. Verify any write whose acknowledgement is unavailable."}
      dismiss={() => setClosing(null)} apply={() => void close(closing)}/>}
  </div>;
}
