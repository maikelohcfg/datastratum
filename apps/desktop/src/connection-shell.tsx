import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { DiagramObjectRef, MovementMode, WorkbenchContext, WorkspaceList } from "../../../packages/contracts/src/index";
import { Explorer, type DatabaseSource, type Source } from "./explorer";
import { openDatabase } from "./explorer-native";
import { Icon } from "./icons";
import { forgetWorkspace, invoke, keyFamily, setForegroundWorkspace, WorkspaceKey, type SessionContext } from "./native";
import { useProfileList, type ExplorerProfiles } from "./profiles";
import { nativeMessage } from "./sql-native";
import { mysqlFamily } from "./mysql-profile";
import { isSqlServer } from "./sqlserver-native";
import { CloseReview } from "./workbench";
import { WorkspacePresentation, type ExplorerAction } from "./workspace-documents";
import { explorerObjectKey, ownsExplorerObject, type ExplorerObject, type ExplorerReveal, type ScopedExplorerObject } from "./explorer-identity";
import { clamp, navigateTabs, Splitter } from "./layout";
import { RailBrand, WorkbenchOpening } from "./brand";
import { useMovementDocument } from "./movement-document";
import "./connection-shell.css";

type ProfileRequest = { profile: string | null; serial: number };
type DocumentRequest = { action: ExplorerAction; serial: number };
export type PaneProps = {
  workspace: string;
  initial?: WorkbenchContext;
  report: (context: SessionContext) => void;
  request: ProfileRequest | null;
  profiles: ExplorerProfiles;
  prepareClose: (prepare: (() => Promise<void>) | null) => void;
};

const STILL_CLOSING = "The connection did not confirm that it closed within 2 seconds";
const stillClosing = (reason: unknown) => typeof reason === "string" && reason.startsWith(STILL_CLOSING);
const explorerWidthKey = "datastratum.explorer.width.v1";
const explorerMin = 180;
const explorerWidthLimit = 400;

function readExplorerWidth() {
  try {
    const width = Number(localStorage.getItem(explorerWidthKey));
    return Number.isFinite(width) && width > 0 ? clamp(width, explorerMin, explorerWidthLimit) : null;
  } catch { return null; }
}

function currentSession(context: SessionContext | undefined) {
  if (context?.state === "connected") return context.target.sessionId;
  if (context?.state === "sqlite" || context?.state === "duckdb") return context.receipt.sessionId;
  return null;
}

function connectedProfile(context: SessionContext | undefined) {
  return context?.state === "connected" && !context.target.environmentLaunched ? context.target.connectionId : null;
}

function description(context: SessionContext | undefined, targetOnly = false) {
  if (context?.state === "connected") return [
    context.target.connectionName, targetOnly ? context.target.database : "",
  ].filter(Boolean).join(" / ");
  if (context?.state === "duckdb" || context?.state === "duckdb_closed" || context?.state === "sqlite" || context?.state === "sqlite_closed") return context.receipt.name;
  return context?.state === "analytics" ? "Local analytics" : "Local workspace";
}

export function ConnectionShell({ pane, single }: { pane: (props: PaneProps) => ReactNode; single: ReactNode }) {
  const [solo, setSolo] = useState(() => !isTauri());
  const [keys, setKeys] = useState<string[] | null>(null);
  const [active, setActive] = useState<string | null>(null);
  const [contexts, setContexts] = useState<Record<string, SessionContext>>({});
  const [initial, setInitial] = useState<Record<string, WorkbenchContext>>({});
  const [requests, setRequests] = useState<Record<string, ProfileRequest>>({});
  const [work, setWork] = useState<Record<string, DocumentRequest>>({});
  const [tabHost, setTabHost] = useState<HTMLDivElement | null>(null);
  const [explorerOpen, setExplorerOpen] = useState(true);
  const [windowWidth, setWindowWidth] = useState(() => window.innerWidth);
  const [savedExplorerWidth, setSavedExplorerWidth] = useState(readExplorerWidth);
  const [explorerObjects, setExplorerObjects] = useState<Record<string, ExplorerObject>>({});
  const [reveal, setReveal] = useState<ExplorerReveal | null>(null);
  const [closing, setClosing] = useState<string | null>(null);
  const [notice, setNotice] = useState("");
  const [limit, setLimit] = useState(0);
  const ending = useRef(new Set<string>());
  const busy = useRef(new Set<string>());
  const windowTools = useRef(new Set<string>());
  const analyticsScope = useRef<string | null>(null);
  const pendingProfiles = useRef(new Set<string | null>());
  const children = useRef(new Map<string, string>());
  const serial = useRef(0);
  const confirmed = useRef(new Map<string, WorkbenchContext>());
  const reporters = useRef(new Map<string, PaneProps["report"]>());
  const preparers = useRef(new Map<string, () => Promise<void>>());
  const preparing = useRef(new Map<string, PaneProps["prepareClose"]>());
  const profileList = useProfileList(!solo && keys !== null);
  const latest = useRef({ keys, contexts, active, tabHost });
  latest.current = { keys, contexts, active, tabHost };
  const movement = useMovementDocument(source => !!source.workspaceId && sessionAvailable(source.workspaceId, source.sessionId), setNotice);
  const movementActive = movement.active;
  setForegroundWorkspace(solo || movementActive ? null : active);

  useEffect(() => {
    if (solo) return;
    const resize = () => setWindowWidth(window.innerWidth);
    resize();
    window.addEventListener("resize", resize);
    return () => window.removeEventListener("resize", resize);
  }, [solo]);

  useEffect(() => {
    if (savedExplorerWidth === null) return;
    try { localStorage.setItem(explorerWidthKey, String(savedExplorerWidth)); } catch { /* Storage may be unavailable. */ }
  }, [savedExplorerWidth]);

  useEffect(() => {
    if (solo) return;
    let mounted = true;
    void invoke<WorkspaceList>("workspaces_list").then(list => {
      if (!mounted) return;
      const open = list?.keys;
      if (!Array.isArray(open) || !open.length || !open.every(k => typeof k === "string") || !Number.isInteger(list.limit)) { setSolo(true); return; }
      children.current = new Map(Object.entries(list.databaseParents ?? {}));
      setKeys(open);
      setLimit(list.limit);
      setActive(open[0]);
      void invoke<[string, unknown] | null>("workbench_window_start").then(start => {
        if (!mounted || !Array.isArray(start) || typeof start[0] !== "string" || !start[0]) return;
        const [profile, reason] = start;
        setNotice(nativeMessage(reason, "The saved connection needs attention before it can open."));
        setRequests(old => ({ ...old, [open[0]]: { profile, serial: ++serial.current } }));
      }).catch(() => {});
    }, () => { if (mounted) setSolo(true); });
    return () => { mounted = false; };
  }, [solo]);

  const setExplorerObject = useCallback((key: string, object: ExplorerObject | null) => {
    setExplorerObjects(previous => {
      const current = previous[key];
      if (object) return current && explorerObjectKey(current) === explorerObjectKey(object) ? previous : { ...previous, [key]: object };
      if (!current) return previous;
      const { [key]: _, ...rest } = previous;
      return rest;
    });
  }, []);
  const revealExplorerObject = useCallback((selection: ScopedExplorerObject) => {
    if (!ownsExplorerObject(latest.current.contexts[selection.workspace], selection.object)) {
      setNotice("The Explorer connection for this object is unavailable.");
      return;
    }
    setExplorerOpen(true);
    setReveal({ ...selection, serial: ++serial.current });
    setNotice("");
  }, []);

  function reportFor(key: string) {
    let report = reporters.current.get(key);
    if (!report) {
      report = context => {
        const previous = confirmed.current.get(key);
        if (context.state !== "loading" && context.state !== "unavailable") confirmed.current.set(key, context);
        setContexts(old => old[key] === context ? old : { ...old, [key]: context });
        if (previous?.state === "connected" && (context.state === "disconnected" || context.state === "profile_closed") &&
          [...children.current.values()].includes(key) && !ending.current.has(key)) {
          void invoke<WorkspaceList>("workspaces_list").then(list => reconcile(list.keys, list.databaseParents), () => {});
        }
      };
      reporters.current.set(key, report);
    }
    return report;
  }
  function prepareFor(key: string) {
    let register = preparing.current.get(key);
    if (!register) {
      register = prepare => { if (prepare) preparers.current.set(key, prepare); else preparers.current.delete(key); };
      preparing.current.set(key, register);
    }
    return register;
  }

  const place = useCallback((key: string) => setKeys(old => old && !old.includes(key) ? [...old, key] : old), []);
  function canReuse(key: string, context: SessionContext | undefined, forUtility = false) {
    return !busy.current.has(key) && !ending.current.has(key) && !children.current.has(key) &&
      ![...children.current.values()].includes(key) && key !== analyticsScope.current &&
      (forUtility || !windowTools.current.has(key)) &&
      (context?.state === "disconnected" || context?.state === "profile_closed");
  }

  async function allocate(forUtility = false) {
    const now = latest.current;
    const vacant = now.keys?.find(key => canReuse(key, now.contexts[key], forUtility));
    if (vacant) { busy.current.add(vacant); return vacant; }
    const key = await invoke<string>("workspace_open");
    busy.current.add(key);
    place(key);
    return key;
  }

  async function openProfile(profile: string | null) {
    if (pendingProfiles.current.has(profile)) return;
    pendingProfiles.current.add(profile);
    let key: string | undefined;
    try {
      key = profile ? latest.current.keys?.find(candidate => !children.current.has(candidate)
        && connectedProfile(latest.current.contexts[candidate]) === profile) : undefined;
      if (!key && profile) key = [...children.current].find(([child]) =>
        connectedProfile(latest.current.contexts[child]) === profile)?.[1];
      if (!key) key = await allocate();
      const scope = key;
      setRequests(old => ({ ...old, [scope]: { profile, serial: ++serial.current } }));
      setNotice("");
    } catch (reason) {
      setNotice(nativeMessage(reason, "The connection setup could not be opened."));
    } finally {
      if (key) busy.current.delete(key);
      pendingProfiles.current.delete(profile);
    }
  }

  async function database(server: DatabaseSource, name: string): Promise<DatabaseSource> {
    if (name === server.target.database) return server;
    const response = await openDatabase(server.workspace, server.target, name);
    const current = latest.current.contexts[server.workspace];
    if (ending.current.has(server.workspace) || current?.state !== "connected" || current.target.sessionId !== server.target.sessionId) {
      throw new Error("The server session changed while the database was opening.");
    }
    if (response.workspace !== server.workspace) {
      children.current.set(response.workspace, server.workspace);
      setInitial(old => ({ ...old, [response.workspace]: response.context }));
      setContexts(old => ({ ...old, [response.workspace]: response.context }));
      place(response.workspace);
    }
    return { workspace: response.workspace, target: response.target };
  }

  function sessionAvailable(workspace: string, sessionId: string) {
    const { keys, contexts } = latest.current;
    const parent = children.current.get(workspace);
    return !!keys?.includes(workspace) && !ending.current.has(workspace) && (!parent || !ending.current.has(parent))
      && currentSession(contexts[workspace]) === sessionId;
  }

  function openScopedMovement(key: string, mode: MovementMode, sessionId: string, object?: DiagramObjectRef) {
    movement.open({ mode, initialSource: { workspaceId: key, sessionId, schema: object?.schema, object: object?.name } });
  }

  function dispatch(key: string, action: ExplorerAction) {
    if (ending.current.has(key)) return;
    if (action.kind === "query" && !sessionAvailable(key, action.sessionId)) return;
    if (action.kind === "transfer-object" || action.kind === "transfer-database" || action.kind === "migrate-database") {
      const sessionId = action.kind === "transfer-object" ? action.object.sessionId : action.sessionId;
      openScopedMovement(key, action.kind === "migrate-database" ? "migrate" : "copy",
        sessionId, action.kind === "transfer-object" ? action.object : undefined);
      return;
    }
    setWork(old => ({ ...old, [key]: { action, serial: ++serial.current } }));
    movement.deactivate();
    setActive(key);
    setNotice("");
  }

  async function utility(action: ExplorerAction) {
    const now = latest.current;
    const previous = now.keys?.find(key => now.contexts[key]?.state === "analytics" || key === analyticsScope.current);
    const current = now.active ? now.contexts[now.active] : null;
    const pg = current?.state === "connected" && current.target.engine !== "MongoDB"
      && !mysqlFamily(current.target.engine) && !keyFamily(current.target.engine) && !isSqlServer(current.target.engine);
    const available = now.active && now.active !== analyticsScope.current && ![...children.current.values()].includes(now.active) &&
      (current?.state === "disconnected" || current?.state === "profile_closed");
    const usable = available || pg ? now.active ?? undefined : undefined;
    let key: string | undefined;
    try {
      key = (action.kind === "analytics" ? previous : usable) ?? await allocate(action.kind !== "analytics");
      if (action.kind === "analytics") analyticsScope.current = key; else windowTools.current.add(key);
      dispatch(key, action);
    } catch (reason) {
      setNotice(nativeMessage(reason, "The workspace tool could not be opened."));
    } finally { if (key) busy.current.delete(key); }
  }

  function anotherDocument(keys: string[]) {
    const tabs = latest.current.tabHost?.querySelectorAll<HTMLElement>("[data-workspace-selection]");
    return Array.from(tabs ?? []).reverse().map(tab => tab.dataset.workspaceSelection).find(key => key && keys.includes(key)) ?? null;
  }

  function reconcile(list: string[], parents?: Record<string, string>) {
    if (parents) children.current = new Map(Object.entries(parents));
    const removed = (latest.current.keys ?? []).filter(key => !list.includes(key));
    for (const key of removed) {
      children.current.delete(key);
      reporters.current.delete(key);
      confirmed.current.delete(key);
      windowTools.current.delete(key);
      if (analyticsScope.current === key) analyticsScope.current = null;
      preparing.current.delete(key);
      preparers.current.delete(key);
      forgetWorkspace(key);
    }
    const keep = <T,>(entries: Record<string, T>) => Object.fromEntries(Object.entries(entries).filter(([key]) => list.includes(key)));
    setContexts(keep);
    setInitial(keep);
    setRequests(keep);
    setWork(keep);
    setExplorerObjects(keep);
    setReveal(old => old && list.includes(old.workspace) ? old : null);
    setKeys(list);
    setActive(old => old && list.includes(old) ? old : anotherDocument(list) ?? list[0] ?? null);
  }

  async function close(key: string) {
    if (ending.current.has(key)) return;
    setClosing(null);
    ending.current.add(key);
    const label = description(latest.current.contexts[key], children.current.has(key));
    const related = [key, ...[...children.current].flatMap(([child, parent]) => parent === key ? [child] : [])];
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const save = Promise.all(related.map(scope => preparers.current.get(scope)?.()));
      await Promise.race([save, new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject("Private drafts could not be saved within 3 seconds. Try again once the connection answers."), 3000);
      })]);
    } catch (reason) {
      ending.current.delete(key);
      setNotice(label + " · " + nativeMessage(reason, "Private drafts could not be saved, so the connection stays open."));
      return;
    } finally { clearTimeout(timer); }
    try {
      while (true) {
        try {
          reconcile(await invoke<string[]>("workspace_close", {}, { workspace: key }));
          setNotice("Disconnected " + label + ".");
          break;
        } catch (reason) {
          setNotice(label + " · " + nativeMessage(reason, "The connection did not confirm that it closed. Verify outstanding work before retrying."));
          if (stillClosing(reason)) { await new Promise(resolve => setTimeout(resolve, 1500)); continue; }
          const list = await invoke<WorkspaceList>("workspaces_list").catch(() => null);
          if (list) reconcile(list.keys, list.databaseParents);
          break;
        }
      }
    } finally { ending.current.delete(key); }
    await profileList.reload();
  }

  if (solo) return <>{single}</>;
  if (!keys) return <WorkbenchOpening/>;
  const explorerMax = Math.max(explorerMin, Math.min(explorerWidthLimit, Math.floor(windowWidth * 0.33), windowWidth - 560));
  const defaultExplorerWidth = clamp(windowWidth * 0.22, windowWidth <= 760 ? 180 : 205, 272);
  const explorerWidth = clamp(savedExplorerWidth ?? defaultExplorerWidth, explorerMin, explorerMax);
  const atLimit = keys.length >= limit && !keys.some(key => canReuse(key, contexts[key]));
  const sources: Source[] = keys.filter(key => !children.current.has(key) && contexts[key]).map(workspace => ({ workspace, context: contexts[workspace] }));
  const profiles = { ...profileList, open: (profile: string | null) => { void openProfile(profile); } };
  const liveDatabases = keys.flatMap(workspace => contexts[workspace]?.state === "connected" ? [{ workspace, target: contexts[workspace].target }] : []);
  const selectedObject = !movementActive && active && explorerObjects[active] && ownsExplorerObject(contexts[active], explorerObjects[active])
    ? { workspace: active, object: explorerObjects[active] } : null;
  const revealSource = reveal && ownsExplorerObject(contexts[reveal.workspace], reveal.object) ? reveal : null;
  const affected = closing ? [closing, ...[...children.current].flatMap(([child, parent]) => parent === closing ? [child] : [])] : [];
  const closingTabs = Array.from(tabHost?.querySelectorAll('[role="tab"][aria-controls]') ?? [])
    .filter(tab => affected.some(key => tab.getAttribute("aria-controls") === "workspace-pane-" + key));
  const documentCount = closingTabs.length;
  const closingDocumentSummary = documentCount ? ` ${documentCount} open ${documentCount === 1 ? "document closes" : "documents close"}.` : "";
  const unsavedDocuments = closingTabs.some(tab => !tab.id.endsWith("-tab-connection"));
  return <div className="connection-shell" data-explorer-open={explorerOpen}
    style={{ "--window-explorer-width": explorerWidth + "px" } as CSSProperties}>
    <div className="window-brand"><RailBrand/></div>
    <Explorer sources={sources} profiles={profiles} connect={database} dispatch={dispatch} close={setClosing}
      activeObject={selectedObject} reveal={revealSource} liveDatabases={liveDatabases} parentWorkspace={key => children.current.get(key) ?? key}
      notice={setNotice} clearReveal={() => setReveal(null)} openTransfer={() => movement.open({ mode: "copy" })}
      openWindow={profileId => { void invoke("workbench_window_open", { profileId }).catch(reason =>
        setNotice(nativeMessage(reason, "A new window could not be opened."))); }}
      utilities={action => void utility(action)} sessionAvailable={sessionAvailable} hidden={!explorerOpen} atLimit={atLimit}/>
    {explorerOpen && <Splitter side label="Explorer width" controls="window-explorer"
      min={explorerMin} max={explorerMax} value={explorerWidth} onResize={setSavedExplorerWidth}/>}
    <div className="connection-content">
      {!explorerOpen && <button className="window-show-explorer icon-button" aria-label="Show Explorer" onClick={() => setExplorerOpen(true)}><Icon name="side"/></button>}
      <div className="editor-tabs window-document-tabs" role="tablist" aria-label="Workspace documents" ref={setTabHost}>
        {movement.content && <div className="table-doc-tab" onKeyDown={event => navigateTabs(event, tabHost ?? event.currentTarget)}><button className="editor-tab" role="tab" id="data-movement-tab"
          aria-controls="data-movement-panel" aria-selected={movementActive} tabIndex={movementActive ? 0 : -1} onClick={movement.activate}
          onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); movement.close(); } }}><Icon name="activity"/>{movement.label}</button>
          <button className="table-close-tab" aria-label={"Close " + movement.label.toLowerCase()} onClick={movement.close}><Icon name="close"/></button></div>}
      </div>
      {notice && <p className="connection-notice" role="status">{notice} <button className="text-action" onClick={() => setNotice("")}>Dismiss</button></p>}
      {keys.map(key => <WorkspaceKey.Provider key={key} value={key}>
        <WorkspacePresentation.Provider value={{
          tabHost, active: !movementActive && active === key, activate: () => { movement.deactivate(); setActive(key); }, target: description(confirmed.current.get(key) ?? contexts[key], true),
          request: work[key], clear: () => {
            const consumed = work[key]?.serial;
            setWork(old => { if (old[key]?.serial !== consumed) return old; const { [key]: _, ...rest } = old; return rest; });
          },
          dismiss: () => setActive(current => current === key ? anotherDocument(keys.filter(candidate => candidate !== key)) : current),
          explorerOpen, canOpenConnection: !atLimit, openMovement: (mode, sessionId, object) => openScopedMovement(key, mode, sessionId, object),
          toggleExplorer: () => setExplorerOpen(value => !value), setExplorerObject, revealExplorerObject,
        }}>
          <div className="connection-pane" id={"workspace-pane-" + key} role="tabpanel" aria-label={description(confirmed.current.get(key) ?? contexts[key], true)} hidden={movementActive || key !== active} inert={movementActive || key !== active}>
            {pane({ workspace: key, initial: initial[key], report: reportFor(key), request: requests[key] ?? null, profiles, prepareClose: prepareFor(key) })}
          </div>
        </WorkspacePresentation.Provider>
      </WorkspaceKey.Provider>)}
      {movement.content && <div className="connection-pane" id="data-movement-panel" role="tabpanel" aria-labelledby="data-movement-tab" hidden={!movementActive} inert={!movementActive}>
        {movement.content}
      </div>}
      {!active && !movementActive && <div className="window-workspace-empty"><Icon name="workspace"/><h2>No document selected</h2><p>Open work from Explorer.</p></div>}
    </div>
    {movement.review}
    {closing && <CloseReview title={"Disconnect " + description(contexts[closing], children.current.has(closing)) + "?"} action="Disconnect"
      body={(affected.length > 1 ? `This closes the server connection and its ${affected.length - 1} open ${affected.length === 2 ? "database" : "databases"}.`
        : children.current.has(closing) ? "This closes sessions for the selected database." : "This closes sessions for the selected connection.") + closingDocumentSummary
        + (unsavedDocuments ? " Any unsaved work and results in these documents will be lost. Open transactions may roll back. Verify any write still awaiting confirmation before retrying." : "")}
      dismiss={() => setClosing(null)} apply={() => void close(closing)}/>}
  </div>;
}
