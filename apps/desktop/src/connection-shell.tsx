import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { WorkspaceList } from "../../../packages/contracts/src/index";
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
  /** Register what must finish before this connection closes, such as saving private drafts. */
  prepareClose: (prepare: (() => Promise<void>) | null) => void;
};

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

/** How long Close waits for a pane's private drafts to be saved before it reports why it stopped. */
const DRAFT_FLUSH_WAIT = 3000;
/** How often a tab whose close is still running asks whether it has finished. */
const CLOSE_FOLLOW = 1500;
// The start of native's answer for a close that is still running after its wait.
const STILL_CLOSING = "The connection did not confirm that it closed within 2 seconds";
const stillClosing = (reason: unknown) => typeof reason === "string" && reason.startsWith(STILL_CLOSING);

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
  // Rust owns the bound; the renderer only mirrors it for the open button.
  const [limit, setLimit] = useState(0);
  // Connections whose close is still running natively, with how they looked when it started.
  // Such a tab is never reused for another connection and leaves when its close finishes.
  const [ending, setEnding] = useState<ReadonlyMap<string, ConnectionSummary>>(new Map());
  const serial = useRef(0);
  const latest = useRef({ keys, summaries, ending });
  latest.current = { keys, summaries, ending };
  // Session-less commands a person starts (connect, pick a file) go to the pane on screen.
  setForegroundWorkspace(solo ? null : active);

  useEffect(() => {
    if (solo) return;
    let live = true;
    invoke<WorkspaceList>("workspaces_list").then(list => {
      if (!live) return;
      const open = list?.keys;
      if (!Array.isArray(open) || !open.length || !open.every(k => typeof k === "string") || !Number.isInteger(list.limit)) { setSolo(true); return; }
      setKeys(open);
      setLimit(list.limit);
      setActive(open[0]);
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
    const { keys: open, summaries: seen, ending: closingNow } = latest.current;
    const idle = open?.find(k => k !== from && !closingNow.has(k) && seen[k] && !seen[k].live && seen[k].state === "Not connected");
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

  const preparers = useRef(new Map<string, () => Promise<void>>());
  const preparing = useRef(new Map<string, (prepare: (() => Promise<void>) | null) => void>());
  const preparer = (key: string) => {
    let register = preparing.current.get(key);
    if (!register) {
      register = prepare => { if (prepare) preparers.current.set(key, prepare); else preparers.current.delete(key); };
      preparing.current.set(key, register);
    }
    return register;
  };

  function drop(key: string, list: string[], index: number) {
    setEnding(old => { if (!old.has(key)) return old; const next = new Map(old); next.delete(key); return next; });
    forgetWorkspace(key);
    reporters.current.delete(key);
    routers.current.delete(key);
    preparers.current.delete(key);
    preparing.current.delete(key);
    setSummaries(({ [key]: _, ...rest }) => rest);
    setRequests(({ [key]: _, ...rest }) => rest);
    setKeys(list);
    setActive(current => current && current !== key && list.includes(current) ? current : list[Math.min(Math.max(index, 0), list.length - 1)] ?? null);
  }

  async function close(key: string) {
    setClosing(null);
    // Save what Disconnect would save before anything is torn down. Saving waits on the
    // connection, so a connection that stopped answering is reported at once, not after
    // its own catalog deadline.
    const prepare = preparers.current.get(key);
    if (prepare) {
      setNotice("Saving private drafts before closing…");
      let late: ReturnType<typeof setTimeout> | undefined;
      const saved = await Promise.race([
        prepare().then(() => "saved" as const, (reason: unknown) => reason),
        new Promise<"late">(resolve => { late = setTimeout(() => resolve("late"), DRAFT_FLUSH_WAIT); }),
      ]);
      clearTimeout(late);
      if (saved === "late") {
        setNotice("Private drafts could not be saved within 3 seconds because the connection is waiting on the database, so it stays open. Try again once it answers, or copy the SQL you want to keep.");
        return;
      }
      if (saved !== "saved") {
        setNotice(nativeMessage(saved, "Private drafts could not be saved, so the connection stays open."));
        return;
      }
      setNotice("");
    }
    const before = latest.current.keys ?? [];
    const index = before.indexOf(key);
    const look = latest.current.ending.get(key) ?? latest.current.summaries[key];
    // Unmount first so each document releases its native editors through its own workspace.
    setKeys(before.filter(k => k !== key));
    await new Promise(resolve => setTimeout(resolve, 0));
    try {
      drop(key, await invoke<string[]>("workspace_close", {}, { workspace: key }), index);
    } catch (reason) {
      let message = nativeMessage(reason, "The connection did not confirm that it closed. Verify outstanding work before retrying.");
      // The registry says whether the workspace is still open. A removed workspace never gets its pane back.
      const open = await invoke<WorkspaceList>("workspaces_list").then(list => list.keys, () => null);
      if (open && !open.includes(key)) {
        // The close finished between the two calls. Its outcome is kept for one more ask.
        if (stillClosing(reason)) message = await outcome(key, look?.label ?? "The connection");
        drop(key, open, index);
      } else {
        // Still open: its close is running, or its state is unknown. Show it again, marked
        // as closing, and wait for the close to finish.
        setKeys(current => open ?? (current?.includes(key) ? current : [...(current ?? []).slice(0, index), key, ...(current ?? []).slice(index)]));
        setActive(key);
        if (look && open) {
          setEnding(old => new Map(old).set(key, look));
          void finish(key);
        }
      }
      setNotice(message);
    }
  }

  // Follow a close that is still running until it finishes, then report how it ended.
  // Only "still closing" asks again; any other answer is the close's outcome.
  async function finish(key: string) {
    for (;;) {
      await new Promise(resolve => setTimeout(resolve, CLOSE_FOLLOW));
      const look = latest.current.ending.get(key);
      // Closed meanwhile by another press of Close.
      if (!look) return;
      const index = (latest.current.keys ?? []).indexOf(key);
      try {
        drop(key, await invoke<string[]>("workspace_close", {}, { workspace: key }), index);
        setNotice(look.label + " finished closing.");
        return;
      } catch (reason) {
        if (stillClosing(reason)) continue;
        const open = await invoke<WorkspaceList>("workspaces_list").then(list => list.keys, () => null);
        // A workspace the registry still lists keeps its pane; ask again later.
        if (open?.includes(key)) continue;
        drop(key, open ?? (latest.current.keys ?? []).filter(k => k !== key), index);
        setNotice(nativeMessage(reason, "The connection closed, but not every session confirmed that it ended. Verify outstanding work before retrying it."));
        return;
      }
    }
  }

  // Read the kept outcome of a close that finished after its call stopped waiting.
  async function outcome(key: string, label: string) {
    try {
      await invoke<string[]>("workspace_close", {}, { workspace: key });
      return label + " finished closing.";
    } catch (reason) {
      return nativeMessage(reason, "The connection closed, but not every session confirmed that it ended. Verify outstanding work before retrying it.");
    }
  }

  // Keep the selected connection's tab in view and say how many tabs the strip hides.
  const strip = useRef<HTMLDivElement>(null);
  const [hidden, setHidden] = useState({ before: 0, after: 0 });
  const measure = useCallback(() => {
    const element = strip.current;
    if (!element) return;
    const box = element.getBoundingClientRect();
    let before = 0, after = 0;
    for (const tab of element.children) {
      const edge = tab.getBoundingClientRect();
      if (edge.left < box.left - 1) before++;
      else if (edge.right > box.right + 1) after++;
    }
    setHidden(old => old.before === before && old.after === after ? old : { before, after });
  }, []);
  // Bring the selection into view when it, the set of connections or the selected tab's own
  // text changes. Status reports from other panes, or an unchanged one from this pane, must
  // not undo a scroll the person made.
  const selectedText = active ? JSON.stringify(summaries[active] ?? null) : "";
  useLayoutEffect(() => {
    if (active) document.getElementById("connection-tab-" + active)?.parentElement?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [active, keys, selectedText]);
  useLayoutEffect(measure, [keys, summaries, measure]);
  useEffect(() => {
    const element = strip.current;
    if (!element || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [measure, keys === null]);
  const reveal = (direction: -1 | 1) => strip.current?.scrollBy({ left: direction * strip.current.clientWidth * 0.8, behavior: "smooth" });

  if (solo) return <>{single}</>;
  if (!keys) return <div className="empty-workspace" role="status">Opening workbench…</div>;
  const closingSummary = closing ? summaries[closing] ?? empty : null;
  return <div className="connection-shell">
    <nav className="connection-strip" aria-label="Connections">
      {hidden.before > 0 && <button className="connection-more" onClick={() => reveal(-1)}
        aria-label={`Show ${hidden.before} more ${hidden.before === 1 ? "connection" : "connections"} to the left`}>
        <span aria-hidden="true">‹ {hidden.before}</span></button>}
      <div ref={strip} className="connection-tabs" role="tablist" aria-label="Open connections" onKeyDown={navigateTabs} onScroll={measure}>
        {keys.map(key => {
          const look = ending.get(key);
          const s = look ? { ...look, state: "Closing" } : summaries[key] ?? { ...empty, label: "Connection", state: "Checking" };
          const selected = key === active;
          // Closing asks first unless the connection is known to hold nothing.
          const review = s.live || s.state === "Checking";
          return <div key={key} role="presentation" className={"connection-tab" + (s.production ? " production" : "") + (s.live ? " live" : "")}>
            <button role="tab" id={"connection-tab-" + key} aria-selected={selected} aria-controls={"connection-pane-" + key}
              tabIndex={selected ? 0 : -1} onClick={() => setActive(key)}>
              {s.engine && <span className="connection-tab-engine">{s.engine}</span>}
              <span className="connection-tab-name">{s.label}</span>
              {s.environment && <span className="connection-tab-environment">{s.environment}</span>}
              <span className="connection-tab-state">{s.state}</span>
            </button>
            <button className="connection-tab-close" aria-label={"Close connection " + s.label} title="Close connection"
              onClick={() => review ? setClosing(key) : void close(key)}><Icon name="close"/></button>
          </div>;
        })}
      </div>
      {hidden.after > 0 && <button className="connection-more" onClick={() => reveal(1)}
        aria-label={`Show ${hidden.after} more ${hidden.after === 1 ? "connection" : "connections"} to the right`}>
        <span aria-hidden="true">{hidden.after} ›</span></button>}
      <button className="connection-new" aria-label="Open another connection" title={keys.length >= limit ? limit + " connections are open, the most one window holds" : "Open another connection"}
        disabled={keys.length >= limit} onClick={() => openWorkspace(null)}><Icon name="plus"/></button>
      {notice && <p className="connection-notice" role="status">{notice}</p>}
    </nav>
    {keys.map(key => <WorkspaceKey.Provider key={key} value={key}>
      <div className="connection-pane" id={"connection-pane-" + key} role="tabpanel" aria-labelledby={"connection-tab-" + key}
        hidden={key !== active} inert={key !== active}>
        {pane({ workspace: key, report: reporter(key), request: requests[key] ?? null, routeProfile: router(key), prepareClose: preparer(key) })}
      </div>
    </WorkspaceKey.Provider>)}
    {closing && closingSummary && <CloseReview title={"Close " + closingSummary.label + "?"} action="Close connection"
      body={closingSummary.state === "Checking" ? "This connection has not confirmed its state, so it may still hold a session or an open transaction. Closing ends what it holds and discards its unsent SQL, results and staged edits. Other connections stay open. Verify any write whose acknowledgement is unavailable."
        : "Closing ends this connection’s sessions and discards its unsent SQL, results and staged edits. DataStratum asks the database to roll back an open transaction and confirms the close only if the database answers for every session; otherwise it tells you what may still be open. Other connections stay open. Verify any write whose acknowledgement is unavailable."}
      dismiss={() => setClosing(null)} apply={() => void close(closing)}/>}
  </div>;
}
