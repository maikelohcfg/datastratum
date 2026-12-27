import { showGuide } from "./context-help";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { lazy, Suspense, useEffect, useRef, useState, type ReactNode } from "react";
import type { MovementHistory, MovementMode } from "../../../packages/contracts/src/index";
import { RailBrand } from "./brand";
import { catalogText } from "./catalog-identifier";
import { movement } from "./data-movement-native";
import { Icon } from "./icons";
import type { Command } from "./layout";
import { SideHeading } from "./catalog";
import { activePhase, useExportJobs } from "./use-export-jobs";
import { ShortcutPreferences } from "./workbench-shortcuts";
import type { SessionContext } from "./native";
import { keyFamily, workbenchWindowLabel } from "./native";
import "./workbench-navigation.css";

const ExportHistory = lazy(() => import("./export-jobs").then(module => ({ default: module.ExportHistory })));
const ExportDetails = lazy(() => import("./export-jobs").then(module => ({ default: module.ExportDetails })));

export function mergeCommands(local: Command[], global?: Command[]) {
  // Standalone engine windows have no shared shell to supply the guide.
  if (!global) return [...local, { label: "Workbench guide", run: () => requestAnimationFrame(showGuide) }];
  // Each engine names its own editor and libraries. Keep their local action
  // and avoid showing two indistinguishable commands for the same task.
  const key = (label: string) => {
    if (label === "New SQL editor" || label === "New query") return "New SQL";
    if (label === "Open private drafts") return "Private drafts";
    if (label === "Open query history") return "Query history";
    if (label === "Toggle results panel") return "Results";
    return label;
  };
  const existing = new Set(local.map(command => key(command.label)));
  return [...local, ...global.filter(command => !existing.has(key(command.label)))];
}

export type NavigationArea = "Explorer" | "SQL" | "Activity";
export type SqlTarget = { key: string; label: string; sessionId: string };
type SqlEditor = { id: string; name: string; group: string; selected: boolean };

export function sqlTarget(key: string, context: SessionContext | undefined): SqlTarget | null {
  if (context?.state === "connected" && context.target.database && !/^MongoDB(?:$|[ .·])/i.test(context.target.engine) && !keyFamily(context.target.engine)) {
    const { connectionName, database, sessionId } = context.target;
    return { key, label: [connectionName, database].filter(Boolean).map(value => catalogText(value).text).join(" / "), sessionId };
  }
  if (context?.state === "sqlite" || context?.state === "duckdb" && !context.receipt.writable) {
    return { key, label: catalogText(context.receipt.name).text, sessionId: context.receipt.sessionId };
  }
  return null;
}

export function NavigationRail({ area, open, choose, count = 0, assistants, home, tools }: {
  area: NavigationArea; open: boolean; choose: (area: NavigationArea) => void; count?: number; assistants?: ReactNode; home?: () => void; tools?: () => void;
}) {
  return <nav className="rail window-rail" aria-label="Workbench areas">
    {home ? <button className="rail-button window-home" title="Home" onClick={home}>
      <span aria-hidden="true" className="brand-mark"/>Home
    </button> : <RailBrand/>}
    <button className="rail-button" aria-pressed={open && area === "Explorer"} onClick={() => choose("Explorer")}><Icon name="database"/>Explorer</button>
    <button className="rail-button" aria-pressed={open && area === "SQL"} onClick={() => choose("SQL")}><Icon name="code"/>SQL</button>
    <button className="rail-button" aria-label="Activity" aria-description={count > 0 ? count + " running jobs" : undefined}
      aria-pressed={open && area === "Activity"} onClick={() => choose("Activity")}>
      <Icon name="activity"/>Activity{count > 0 && <span className="window-job-count" aria-hidden="true">{count > 99 ? "99+" : count}</span>}
    </button>
    {tools && <button className="rail-button" aria-haspopup="dialog" onClick={tools}><Icon name="tools"/>Tools</button>}
    {assistants}<ShortcutPreferences/>
  </nav>;
}

function useSqlEditors(tabs: HTMLElement | null) {
  const [editors, setEditors] = useState<SqlEditor[]>([]);
  useEffect(() => {
    if (!tabs) { setEditors([]); return; }
    function update() {
      const next = Array.from(tabs!.querySelectorAll<HTMLButtonElement>("button[data-sql-editor][id]")).map(tab => ({
        id: tab.id, name: tab.dataset.sqlEditor ?? "", group: tab.dataset.sqlTarget ?? "",
        selected: tab.getAttribute("aria-selected") === "true",
      }));
      setEditors(next);
    }
    const observer = new MutationObserver(update);
    observer.observe(tabs, { childList: true, subtree: true, attributes: true, attributeFilter: ["id", "aria-selected", "data-sql-editor", "data-sql-target"] });
    update();
    return () => observer.disconnect();
  }, [tabs]);
  return editors;
}

export function SqlNavigation({ tabs, targets, current, create, history, drafts, connect, unavailable, pick = false }: {
  tabs: HTMLElement | null; targets: SqlTarget[]; current?: string | null; create: (target: SqlTarget) => void;
  history?: () => void; drafts?: () => void; connect?: () => void; unavailable?: string; pick?: boolean;
}) {
  const editors = useSqlEditors(tabs);
  const [selectTarget, setSelectTarget] = useState(pick);
  useEffect(() => { if (pick) setSelectTarget(true); }, [pick]);
  const groups = new Map<string, SqlEditor[]>();
  for (const editor of editors) {
    const group = groups.get(editor.group) ?? [];
    group.push(editor);
    groups.set(editor.group, group);
  }
  const suggested = targets.find(target => target.key === current);
  return <><SideHeading name="SQL"/>
    <div className="window-nav-actions">
      <button className="sql-button sql-primary" onClick={() => {
        if (!suggested) setSelectTarget(true); else create(suggested);
      }} disabled={!targets.length && !connect}><Icon name="plus"/>New SQL</button>
      {suggested && targets.length > 1 && <button className="text-action" onClick={() => setSelectTarget(value => !value)}>Choose target</button>}
    </div>
    {selectTarget && <section aria-label="Choose SQL target">
      <h2 className="side-section">Choose SQL target</h2>
      {targets.map(target => <button key={target.key} className="tree-item" onClick={() => { setSelectTarget(false); create(target); }}><Icon name="database"/>{target.label}</button>)}
      {!targets.length && <p className="side-note">{unavailable ?? "Connect to a database that supports SQL."}</p>}
      {connect && <button className="text-action side-retry" onClick={connect}>Choose a saved connection</button>}
    </section>}
    {(history || drafts) && <section aria-label="Current connection">
      <h2 className="side-section">Current connection</h2>
      {history && <button className="tree-item" onClick={history}><Icon name="history"/>Query history</button>}
      {drafts && <button className="tree-item" onClick={drafts}><Icon name="code"/>Private drafts</button>}
    </section>}
    <h2 className="side-section">Open editors</h2>
    {!editors.length && <p className="side-note">No SQL editors open.</p>}
    {[...groups].map(([group, entries]) => <section key={group} className="window-sql-group" aria-label={group || "Open editors"}>
      {group && <h3>{group}</h3>}
      {entries.map(editor => <button key={editor.id} className="tree-item" aria-current={editor.selected ? "page" : undefined}
        onClick={() => document.getElementById(editor.id)?.click()}><Icon name="code"/>{editor.name}</button>)}
    </section>)}
  </>;
}

const movementModes: MovementMode[] = ["copy", "migrate"];
const movementLabels: Record<MovementHistory["receipt"]["phase"], string> = {
  running: "Running", verified: "Verified", failed: "Failed", partial: "Partial", stopped: "Stopped", outcome_unknown: "Outcome unconfirmed",
};

export function useWindowActivity(enabled: boolean, visible: boolean) {
  const exports = useExportJobs(enabled);
  const [receipts, setReceipts] = useState<MovementHistory[]>([]);
  const [error, setError] = useState(false);
  const running = receipts.filter(row => row.receipt.phase === "running").length;
  const refreshExports = exports.refresh;
  useEffect(() => { if (visible) void refreshExports(); }, [visible, refreshExports]);
  useEffect(() => {
    if (!enabled || !isTauri()) return;
    let live = true, loading = false;
    async function refresh() {
      if (loading || document.visibilityState === "hidden") return;
      loading = true;
      void refreshExports();
      try {
        const result = await Promise.all(movementModes.map(mode => movement.history(mode)));
        if (live) {
          setReceipts(result.flat().sort((a, b) =>
            Number(b.receipt.phase === "running") - Number(a.receipt.phase === "running")
            || (b.startedAtMs ?? 0) - (a.startedAtMs ?? 0)));
          setError(false);
        }
      } catch { if (live) setError(true); }
      finally { loading = false; }
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), visible || running ? 1500 : 10000);
    window.addEventListener("focus", refresh);
    return () => { live = false; window.clearInterval(timer); window.removeEventListener("focus", refresh); };
  }, [enabled, visible, !!running, refreshExports]);
  return { exports, receipts, error, count: running + exports.jobs.filter(job => activePhase(job.phase)).length };
}

export function ActivityNavigation({ activity, openMovement, children, attention }: {
  activity: ReturnType<typeof useWindowActivity>; openMovement?: (mode: MovementMode) => void; children?: ReactNode;
  attention?: { count: number; open: () => void };
}) {
  return <><SideHeading name="Activity"/>
    {!!attention?.count && <button className="tree-item" aria-description={`${attention.count} awaiting review`} onClick={attention.open}>
      <Icon name="activity"/>Review assistant requests</button>}
    {activity.count > 0 && <p className="side-note" role="status">{activity.count} running {activity.count === 1 ? "job" : "jobs"}</p>}
    <Suspense fallback={<p className="side-note" role="status">Opening export history…</p>}>
      <ExportHistory store={activity.exports} detailsOnSelect/>
      {activity.exports.detailsId && <ExportDetails store={activity.exports}/>}
    </Suspense>
    <section data-guide-panel="activity" aria-label="Transfer receipts">
      <h2 className="side-section">Transfer receipts</h2>
      {activity.error && <p className="side-note" role="status">Couldn’t refresh transfer receipts.</p>}
      {!activity.error && !activity.receipts.length && <p className="side-note">No transfers recorded.</p>}
      <ul className="window-receipts">{activity.receipts.slice(0, 12).map(({ mode, source, destination, receipt, startedAtMs }) => <li key={mode + receipt.id}>
        <strong>{catalogText(source).text} → {catalogText(destination).text}</strong>
        <small>{mode === "copy" ? "Transfer" : "Migration"} · {movementLabels[receipt.phase]}
          {startedAtMs ? " · " + new Date(startedAtMs).toLocaleString() : ""}</small>
      </li>)}</ul>
      {openMovement && <div className="window-nav-actions">
        <button className="text-action" onClick={() => openMovement("copy")}>Open Transfer receipts</button>
        <button className="text-action" onClick={() => openMovement("migrate")}>Open Migration receipts</button>
      </div>}
    </section>{children}</>;
}

export function useNativeWorkbenchMenu(enabled: boolean, dispatch: (command: string) => void) {
  const dispatchRef = useRef(dispatch);
  dispatchRef.current = dispatch;
  useEffect(() => {
    if (!enabled || !isTauri()) return;
    let live = true;
    let remove: (() => void) | undefined;
    void listen<string>("workbench-menu", ({ payload }) => {
      if (!live || typeof payload !== "string") return;
      if (payload === "tool-guide") showGuide();
      else if (!document.querySelector("dialog[open]")) dispatchRef.current(payload);
    }, { target: workbenchWindowLabel() }).then(unlisten => {
      if (live) remove = unlisten; else unlisten();
    }).catch(() => {});
    return () => { live = false; remove?.(); };
  }, [enabled]);
}

export function visibleCommand(panel: ParentNode | null | undefined, selector: string) {
  return Array.from(panel?.querySelectorAll<HTMLButtonElement>(selector) ?? []).find(button =>
    !button.disabled && !button.closest("[hidden], [inert]") && button.getClientRects().length > 0
  );
}

export function currentCloseButton(tabs: HTMLElement | null) {
  const tab = tabs?.querySelector<HTMLElement>('button[role="tab"][aria-selected="true"]');
  // A document strip keeps close buttons in their own group, described by their tab.
  return visibleCommand(tab?.parentElement, ':scope > button[aria-label^="Close "]')
    ?? (tab?.id ? visibleCommand(tabs, `button[aria-label^="Close "][aria-describedby="${CSS.escape(tab.id)}"]`) : undefined);
}

export function useLocalNavigation(enabled: boolean, open: boolean, setOpen: (open: boolean) => void, options: {
  rootNotice?: (message: string) => void;
  label?: string;
  newSql?: () => void;
  unavailable?: string;
  palette?: () => void;
  transfer?: (mode: MovementMode) => void;
} = {}) {
  const [area, setArea] = useState<NavigationArea>("Explorer");
  const [notice, localNotice] = useState("");
  const setNotice = options.rootNotice ?? localNotice;
  const root = useRef<HTMLDivElement>(null);
  const [tabs, setTabs] = useState<HTMLElement | null>(null);
  useEffect(() => {
    if (!enabled || area !== "SQL") return;
    setTabs(root.current?.querySelector<HTMLElement>(".editor-tabs") ?? null);
  }, [enabled, area]);
  const activity = useWindowActivity(enabled, open && area === "Activity");
  function choose(next: NavigationArea, toggle = false) {
    setArea(next);
    setOpen(!toggle || next !== area || !open);
  }
  useNativeWorkbenchMenu(enabled, command => {
    switch (command) {
      case "explorer": choose("Explorer"); return;
      case "sql": choose("SQL"); return;
      case "activity": choose("Activity"); return;
      case "commands": options.palette?.(); return;
      case "close-tab": {
        const button = currentCloseButton(root.current?.querySelector(".editor-tabs") ?? null);
        if (button) button.click();
        else setNotice("Select a document with a Close tab action.");
        return;
      }
      case "transfer": if (options.transfer) { options.transfer("copy"); return; } break;
      case "results": case "import": case "export": {
        const button = visibleCommand(root.current, command === "results" ? "#toggle-results" :
          command === "import" ? '[id^="table-import-"]' : '[id^="table-export-"], .query-export-trigger');
        if (button) { button.click(); return; }
        break;
      }
    }
    setNotice("This command is unavailable in the current workspace.");
  });
  return {
    root,
    rail: enabled && <NavigationRail area={area} open={open} count={activity.count} choose={next => choose(next, true)}/>,
    panel: enabled && area !== "Explorer" && (area === "SQL" ? <SqlNavigation tabs={tabs}
      targets={options.newSql ? [{ key: "local", label: options.label ?? "Current connection", sessionId: "" }] : []}
      current="local" create={() => options.newSql?.()} unavailable={options.unavailable}/> :
      <ActivityNavigation activity={activity} openMovement={options.transfer}/>),
    notice: notice && <p className="side-note" role="status">{notice} <button className="text-action" onClick={() => setNotice("")}>Dismiss</button></p>,
  };
}
