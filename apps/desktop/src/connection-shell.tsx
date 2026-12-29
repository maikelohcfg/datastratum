import { connectionTopic, showGuide } from "./context-help";
import { isTauri } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type ReactNode } from "react";
import type { DiagramObjectRef, McpAccessScope, McpAssistantRequest, McpRequestReview, MovementMode, ProfileEngine, ProfileSummary, WorkbenchContext, WorkspaceList } from "../../../packages/contracts/src/index";
import { live } from "./ai-integration-prompts";
import { AiInboxStatus, AssistantRequestReview, useAiInbox, useAutomaticHandoffs } from "./ai-inbox";
import { Explorer, type DatabaseSource, type RetainedDatabase, type Source } from "./explorer";
import { openDatabase } from "./explorer-native";
import { catalogText } from "./catalog-identifier";
import { FileLabels, fileLabels } from "./file-labels";
import { Icon } from "./icons";
import { forgetWorkspace, invoke, keyFamily, setForegroundWorkspace, WorkspaceKey, type SessionContext } from "./native";
import { engineLabels, environmentLabels, profileEndpoint, profileEngine, savedConnectionIssue, savedProfileApi, useProfileList, type ExplorerProfiles } from "./profiles";
import { fileProblem, nativeProblem, sqliteApi } from "./sqlite-file-native";
import { nativeMessage } from "./sql-native";
import { mysqlFamily } from "./mysql-profile";
import { isSqlServer } from "./sqlserver-native";
import { CloseReview } from "./workbench";
import { DocumentSlot, DocumentStrip, WorkspacePresentation, type ExplorerAction } from "./workspace-documents";
import { explorerObjectKey, ownsExplorerObject, type ExplorerObject, type ExplorerReveal, type ScopedExplorerObject } from "./explorer-identity";
import { clamp, CommandPalette, Splitter, type Command } from "./layout";
import { WorkbenchOpening } from "./brand";
import { shortcutAria, shortcutText, useWorkbenchShortcuts } from "./workbench-shortcuts";
import { useMovementDocument } from "./movement-document";
import { AiAccessConnections } from "./ai-access-connections";
import { ConnectedHome, ProfilesHome, type HomeConnection, type LocalFileKind } from "./workbench-home";
import { ActivityNavigation, currentCloseButton, NavigationRail, SqlNavigation, sqlTarget, useNativeWorkbenchMenu, useWindowActivity, visibleCommand, type NavigationArea } from "./workbench-navigation";
import { createExplorerIndex, ExplorerSearch } from "./explorer-search";
import { OpenDocuments } from "./open-documents";
import { workbenchTools } from "./workbench-tools";
import "./connection-shell.css";

type ProfileRequest = { profile: string | null; serial: number; message?: string; file?: LocalFileKind; engine?: ProfileEngine };
type ProfileMutation = { kind: "rename" | "remove"; profile: ProfileSummary };
type DocumentRequest = { action: ExplorerAction; serial: number; available?: () => boolean };
type CheckSession = () => Promise<WorkbenchContext | undefined>;
export type PaneProps = {
  workspace: string;
  initial?: WorkbenchContext;
  connectionUpdate?: WorkbenchContext;
  report: (context: SessionContext, check?: CheckSession) => void;
  request: ProfileRequest | null;
  finishRequest: (serial: number) => void;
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

function skipToWorkspace(panelId: string) {
  const panel = document.getElementById(panelId);
  if (!panel || panel.closest("[hidden], [inert]")) return;
  // Only move focus. In particular, do not open a profile or submit an action.
  const start = panel.querySelector<HTMLElement>(".workbench-home");
  const main = Array.from(panel.querySelectorAll<HTMLElement>("main, [role=main]"))
    .find(element => element.getClientRects().length);
  const area = start ?? main ?? panel;
  const controls = area.querySelectorAll<HTMLElement>("button, input, select, textarea, a[href], [tabindex]");
  for (const control of controls) {
    if (control.tabIndex < 0 || control.matches(":disabled") || control.closest("[hidden], [inert]") ||
        !control.getClientRects().length) continue;
    control.focus();
    if (document.activeElement === control) return;
  }
  panel.focus();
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
  const [connectionUpdates, setConnectionUpdates] = useState<Record<string, WorkbenchContext>>({});
  const [requests, setRequests] = useState<Record<string, ProfileRequest>>({});
  const [work, setWork] = useState<Record<string, DocumentRequest>>({});
  const [tabHost, setTabHost] = useState<HTMLDivElement | null>(null);
  const [area, setArea] = useState<NavigationArea>("Explorer");
  const [sqlPicker, setSqlPicker] = useState(false);
  const [browse, setBrowse] = useState<{ workspace: string; sessionId: string; serial: number; quiet?: boolean } | null>(null);
  const [homeHost, setHomeHost] = useState<HTMLDivElement | null>(null);
  const [windowPalette, setWindowPalette] = useState(false);
  const [guide, setGuide] = useState(false);
  const [finding, setFinding] = useState(false);
  const [index] = useState(createExplorerIndex);
  const [profileAction, setProfileAction] = useState<"connect" | "edit-profile" | "rename-profile" | "remove-profile" | null>(null);
  const [openingSample, setOpeningSample] = useState(false);
  const [windowWidth, setWindowWidth] = useState(() => window.innerWidth);
  const [savedExplorerWidth, setSavedExplorerWidth] = useState(readExplorerWidth);
  const [explorerObjects, setExplorerObjects] = useState<Record<string, ExplorerObject>>({});
  // Let the key and document browsers use the full width of a small window.
  // Keep the user's regular Explorer state, including relational grid focus.
  const object = active && explorerObjects[active];
  const compactObject = windowWidth < 940 && object && ["collection", "keys", "key"].includes(object.kind)
    ? explorerObjectKey(object) : null;
  const [navigationOpen, setNavigationOpen] = useState(true);
  const [compactOpen, setCompactOpen] = useState(false);
  const explorerOpen = compactObject ? compactOpen : navigationOpen;
  const setExplorerOpen = compactObject ? setCompactOpen : setNavigationOpen;
  useLayoutEffect(() => { setCompactOpen(false); }, [compactObject]);
  const [reveal, setReveal] = useState<ExplorerReveal | null>(null);
  const [closing, setClosing] = useState<string | null>(null);
  const [closeVersion, setCloseVersion] = useState(0);
  const [notice, setNotice] = useState("");
  const [selectedConnection, setSelectedConnection] = useState<{ workspace: string; sessionId: string } | null>(null);
  const [connecting, setConnecting] = useState<ReadonlySet<string>>(new Set());
  const [connectFailure, setConnectFailure] = useState<{ profile: ProfileSummary; message: string } | null>(null);
  const [mutation, setMutation] = useState<ProfileMutation | null>(null);
  const [limit, setLimit] = useState(0);
  const [assistantRequest, reviewAssistant] = useState<McpAssistantRequest | null>(null);
  const [showInbox, setShowInbox] = useState(0);
  const ending = useRef(new Set<string>());
  const busy = useRef(new Set<string>());
  const windowTools = useRef(new Set<string>());
  const analyticsScope = useRef<string | null>(null);
  const clientsScope = useRef<string | null>(null);
  const clientsOpening = useRef(false);
  const pendingProfiles = useRef(new Set<string | null>());
  const connectionIntent = useRef(0);
  const profileConnections = useRef(new Map<string, Promise<DatabaseSource>>());
  const pendingSheets = useRef(new Map<string, ProfileRequest>());
  const children = useRef(new Map<string, string>());
  const serial = useRef(0);
  const confirmed = useRef(new Map<string, WorkbenchContext>());
  const reporters = useRef(new Map<string, PaneProps["report"]>());
  const sessionChecks = useRef(new Map<string, CheckSession>());
  const checkingCatalog = useRef(new Map<string, string>());
  const preparers = useRef(new Map<string, () => Promise<void>>());
  const preparing = useRef(new Map<string, PaneProps["prepareClose"]>());
  const profileList = useProfileList(!solo && keys !== null);
  const latest = useRef({ keys, contexts, active, tabHost });
  latest.current = { keys, contexts, active, tabHost };
  const movement = useMovementDocument(source => !!source.workspaceId && sessionAvailable(source.workspaceId, source.sessionId), setNotice);
  const movementActive = movement.active;
  const currentView = useRef({ active, area, movementActive, movementId: movement.documentId });
  currentView.current = { active, area, movementActive, movementId: movement.documentId };
  const activity = useWindowActivity(!solo && keys !== null, explorerOpen && area === "Activity");
  const assistantInbox = useAiInbox(!solo && keys !== null, (!!active && active === clientsScope.current) || (explorerOpen && area === "Activity"));
  const currentInbox = useRef(assistantInbox.inbox);
  currentInbox.current = assistantInbox.inbox;
  useNativeWorkbenchMenu(!solo && keys !== null, handleMenu);
  const shortcuts = useWorkbenchShortcuts(!solo && keys && (!active || movementActive) ? {
    palette: () => setWindowPalette(open => !open),
    side: () => setExplorerOpen(open => !open),
  } : {});
  setForegroundWorkspace(solo || movementActive ? null : active);

  // Tabs belong to different React portals. Capture at their common DOM parent
  // so a late Explorer reveal cannot open rows over a more recent tab choice.
  useEffect(() => {
    if (!tabHost || !reveal?.openRows) return;
    const cancel = () => setReveal(current => current === reveal ? null : current);
    tabHost.addEventListener("click", cancel, true);
    return () => tabHost.removeEventListener("click", cancel, true);
  }, [tabHost, reveal]);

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
        requestProfile(open[0], profile, nativeMessage(reason, "The saved connection needs attention before it can open."));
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
  const revealExplorerObject = useCallback((selection: ScopedExplorerObject, openRows = false) => {
    setArea("Explorer");
    if (!ownsExplorerObject(latest.current.contexts[selection.workspace], selection.object)) {
      setNotice("The Explorer connection for this object is unavailable.");
      return;
    }
    setExplorerOpen(true);
    setReveal({ ...selection, openRows, serial: ++serial.current });
    setNotice("");
  }, [setExplorerOpen]);

  function reportFor(key: string) {
    let report = reporters.current.get(key);
    if (!report) {
      report = (context, check) => {
        if (check) sessionChecks.current.set(key, check);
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
      !pendingSheets.current.has(key) && !currentSession(confirmed.current.get(key)) &&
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

  function requestProfile(scope: string, profile: string | null, message?: string, file?: LocalFileKind, engine?: ProfileEngine) {
    const request = { profile, serial: ++serial.current, message, file, engine };
    pendingSheets.current.set(scope, request);
    setRequests(old => ({ ...old, [scope]: request }));
  }

  function finishRequest(scope: string, serial: number) {
    if (pendingSheets.current.get(scope)?.serial !== serial) return;
    pendingSheets.current.delete(scope);
    setRequests(old => { const { [scope]: _, ...rest } = old; return rest; });
  }

  async function openSample() {
    if (pendingProfiles.current.has(null) || pendingSheets.current.size) return;
    pendingProfiles.current.add(null);
    setOpeningSample(true);
    let key: string | undefined;
    try {
      key = await allocate();
      const sample = await sqliteApi.sample(key);
      const scope = key;
      setInitial(old => ({ ...old, [scope]: sample }));
      movement.deactivate();
      setActive(scope);
      chooseArea("Explorer");
      setNotice("");
    } catch (reason) {
      setNotice(nativeProblem(reason)
        ? [reason.message, fileProblem(reason, false).code].filter(Boolean).join(" · ")
        : nativeMessage(reason, "Couldn’t open the temporary sample. Check local storage and try again."));
    } finally {
      if (key) busy.current.delete(key);
      pendingProfiles.current.delete(null);
      setOpeningSample(false);
    }
  }

  async function openProfile(profile: string | null, message?: string, file?: LocalFileKind, engine?: ProfileEngine) {
    if (pendingProfiles.current.has(profile)) return;
    if (pendingSheets.current.size) return;
    pendingProfiles.current.add(profile);
    let key: string | undefined;
    try {
      key = profile ? latest.current.keys?.find(candidate => !children.current.has(candidate)
        && connectedProfile(latest.current.contexts[candidate]) === profile) : undefined;
      // The profile sheet can save a new revision, which a kept database
      // session's old workspace would refuse, so it always opens fresh.
      if (!key) key = await allocate();
      if (pendingSheets.current.size) return;
      requestProfile(key, profile, message, file, engine);
      setNotice("");
    } catch (reason) {
      setNotice(nativeMessage(reason, "The connection setup could not be opened."));
    } finally {
      if (key) busy.current.delete(key);
      pendingProfiles.current.delete(profile);
    }
  }

  // Expand just the chosen catalog. Choosing a table or key is still the read action.
  function showConnected(workspace: string, sessionId: string, keepDocument = false) {
    if (ending.current.has(workspace)) return;
    setBrowse({ workspace, sessionId, serial: ++serial.current, quiet: true });
    if (keepDocument) {
      setNotice("Connected. The new source is available in Explorer.");
      return;
    }
    setSelectedConnection({ workspace, sessionId });
    setActive(null);
    chooseArea("Explorer");
    setNotice("");
  }

  function showConnection(key: string) {
    const context = latest.current.contexts[key];
    const sessionId = currentSession(context);
    if (!sessionId || !sessionAvailable(key, sessionId)) return;
    movement.deactivate();
    showConnected(key, sessionId);
  }

  function clearDisconnectNotice(label: string) {
    setNotice(current => current === `Disconnected ${label}.` ? "" : current);
  }

  // Reconnect a lost server in its own workspace only while a database session
  // kept from it is still live on the same profile revision. Native code
  // refuses a parent whose children hold another revision, so anything else
  // opens a fresh workspace.
  function retainedParent(profile: ProfileSummary) {
    const now = latest.current;
    const parent = [...children.current].find(([child]) => {
      const context = now.contexts[child];
      return connectedProfile(context) === profile.id && context?.state === "connected"
        && context.target.connectionRevision === profile.revision;
    })?.[1];
    const state = parent ? now.contexts[parent]?.state : undefined;
    if (!parent || busy.current.has(parent) || ending.current.has(parent) || pendingSheets.current.has(parent)
      || (state !== "profile_closed" && state !== "disconnected")) return undefined;
    busy.current.add(parent);
    return parent;
  }

  function openSavedConnection(profile: ProfileSummary) {
    const existing = latest.current.keys?.find(key => !children.current.has(key)
      && !ending.current.has(key) && connectedProfile(confirmed.current.get(key)) === profile.id);
    const context = existing ? confirmed.current.get(existing) : undefined;
    if (existing && context?.state === "connected") {
      if (context.target.connectionRevision === profile.revision) return Promise.resolve({ workspace: existing, target: context.target });
      return Promise.reject("The open connection does not match the saved profile revision.");
    }
    const identity = JSON.stringify([profile.id, profile.revision]);
    const opening = profileConnections.current.get(identity);
    if (opening) return opening;
    if (pendingSheets.current.size || pendingProfiles.current.has(profile.id)) return Promise.reject("Finish the current connection setup first.");
    pendingProfiles.current.add(profile.id);
    setConnecting(current => new Set(current).add(profile.id));
    const attempt = (async () => {
      let workspace: string | undefined;
      try {
        workspace = retainedParent(profile) ?? await allocate();
        const next = await savedProfileApi.connect(profile, workspace);
        if (next.state !== "connected" || next.target.environmentLaunched || next.target.connectionId !== profile.id
          || next.target.connectionRevision !== profile.revision || !next.target.sessionId || ending.current.has(workspace)) {
          throw "The open session could not be matched to the saved profile.";
        }
        reportFor(workspace)(next);
        const key = workspace;
        setConnectionUpdates(old => ({ ...old, [key]: next }));
        clearDisconnectNotice(next.target.connectionName);
        return { workspace, target: next.target };
      } catch (reason) {
        void profileList.reload();
        throw reason;
      } finally {
        if (workspace) busy.current.delete(workspace);
        profileConnections.current.delete(identity);
        pendingProfiles.current.delete(profile.id);
        setConnecting(current => new Set([...current].filter(id => id !== profile.id)));
      }
    })();
    profileConnections.current.set(identity, attempt);
    return attempt;
  }

  async function connectProfile(profile: ProfileSummary) {
    if (pendingProfiles.current.has(profile.id) || pendingSheets.current.size) return;
    // Database sessions kept from a lost server do not stand in for the server.
    const existing = latest.current.keys?.find(key => !children.current.has(key)
      && connectedProfile(confirmed.current.get(key)) === profile.id);
    if (existing) {
      if (!movementActive) showConnection(existing);
      return;
    }
    const intent = ++connectionIntent.current;
    const view = currentView.current;
    const selectedTab = () => latest.current.tabHost?.querySelector('[role="tab"][aria-selected="true"]')?.id;
    const tab = selectedTab();
    const stillHere = () => intent === connectionIntent.current && currentView.current.active === view.active
      && currentView.current.area === view.area && currentView.current.movementActive === view.movementActive
      && currentView.current.movementId === view.movementId && selectedTab() === tab;
    setConnectFailure(null);
    try {
      const { workspace, target } = await openSavedConnection(profile);
      if (stillHere()) {
        if (!view.movementActive) showConnected(workspace, target.sessionId);
        else setSelectedConnection({ workspace, sessionId: target.sessionId });
      }
    } catch (reason) {
      if (intent === connectionIntent.current) {
        const diagnostic = reason && typeof reason === "object" && "message" in reason ? reason : null;
        const message = nativeMessage(diagnostic?.message ?? reason, "Could not connect to the saved profile.");
        const status = diagnostic && "status" in diagnostic && typeof diagnostic.status === "string" ? diagnostic.status : undefined;
        if (stillHere() && !pendingSheets.current.size && savedConnectionIssue(message, status)) {
          void openProfile(profile.id, message);
        } else setConnectFailure({ profile, message });
      }
    }
  }

  function renameProfile(profile: ProfileSummary) { setMutation({ kind: "rename", profile }); }
  function removeProfile(profile: ProfileSummary) { setMutation({ kind: "remove", profile }); }
  function openProfileWindow(profileId: string) {
    void invoke("workbench_window_open", { profileId }).catch(reason =>
      setNotice(nativeMessage(reason, "A new window could not be opened.")));
  }

  async function database(server: DatabaseSource, name: string): Promise<DatabaseSource> {
    const current = () => confirmed.current.get(server.workspace) ?? latest.current.contexts[server.workspace];
    const available = () => !ending.current.has(server.workspace) && currentSession(current()) === server.target.sessionId;
    if (!available()) throw "The server session is no longer active.";
    if (name === server.target.database) return server;
    const response = await openDatabase(server.workspace, server.target, name);
    if (!available() || ending.current.has(response.workspace)) {
      throw "The server session changed while the database was opening.";
    }
    if (response.workspace !== server.workspace) {
      children.current.set(response.workspace, server.workspace);
      confirmed.current.set(response.workspace, response.context);
      setInitial(old => ({ ...old, [response.workspace]: response.context }));
      setContexts(old => ({ ...old, [response.workspace]: response.context }));
      place(response.workspace);
      clearDisconnectNotice(description(response.context, true));
    }
    return { workspace: response.workspace, target: response.target };
  }

  function movementDatabaseCurrent({ workspace, target }: DatabaseSource) {
    const parent = children.current.get(workspace);
    return !ending.current.has(workspace) && (!parent || !ending.current.has(parent))
      && currentSession(confirmed.current.get(workspace) ?? latest.current.contexts[workspace]) === target.sessionId;
  }

  function sessionAvailable(workspace: string, sessionId: string) {
    const { keys, contexts } = latest.current;
    const parent = children.current.get(workspace);
    return !!keys?.includes(workspace) && !ending.current.has(workspace) && (!parent || !ending.current.has(parent))
      && currentSession(contexts[workspace]) === sessionId;
  }

  // A failed catalog read can retire the connection. Only its owning pane
  // may confirm that state. Never reconnect or repeat a failed read here.
  async function checkCatalog(workspace: string, sessionId: string, message: string) {
    const check = sessionChecks.current.get(workspace);
    if (!check || !sessionAvailable(workspace, sessionId) || checkingCatalog.current.get(workspace) === sessionId) return;
    const source = latest.current.contexts[workspace];
    const label = catalogText(description(source, true)).text;
    const parent = children.current.get(workspace);
    checkingCatalog.current.set(workspace, sessionId);
    try {
      const next = await check();
      if (!next || check !== sessionChecks.current.get(workspace) || ending.current.has(workspace)) return;
      if (next.state === "profile_closed" || next.state === "disconnected") {
        const action = next.state === "profile_closed" && next.changed ? "Review the changed profile before reconnecting."
          : parent && latest.current.contexts[parent]?.state === "connected"
            ? "Choose the database again in Explorer." : "Reopen the saved profile to reconnect.";
        setNotice(`${label} disconnected. ${message} ${action}`);
      } else if (next.state === "sqlite_closed" || next.state === "duckdb_closed") {
        const action = source.state === "sqlite" && source.receipt.sample
          ? "Open a fresh sample to continue." : "Open the file again to continue.";
        setNotice(`${label} closed. ${message} ${action}`);
      }
    } finally {
      if (checkingCatalog.current.get(workspace) === sessionId) checkingCatalog.current.delete(workspace);
    }
  }

  function openScopedMovement(key: string, mode: MovementMode, sessionId: string, object?: DiagramObjectRef) {
    movement.open({ mode, initialSource: { workspaceId: key, sessionId, schema: object?.schema, object: object?.name } });
  }

  function dispatch(key: string, action: ExplorerAction, available?: () => boolean) {
    if (ending.current.has(key)) return;
    if ((action.kind === "query" || action.kind === "sqlite-object") && !sessionAvailable(key, action.sessionId)) return;
    setReveal(current => current?.openRows ? null : current);
    if (action.kind === "transfer-object" || action.kind === "transfer-database" || action.kind === "migrate-database") {
      const sessionId = action.kind === "transfer-object" ? action.object.sessionId : action.sessionId;
      openScopedMovement(key, action.kind === "migrate-database" ? "migrate" : "copy",
        sessionId, action.kind === "transfer-object" ? action.object : undefined);
      return;
    }
    if (action.kind === "keys" || action.kind === "key-object" || action.kind === "collection") {
      const sessionId = currentSession(latest.current.contexts[key]);
      if (!sessionId || !sessionAvailable(key, sessionId)) return;
      const admitted = available;
      available = () => sessionAvailable(key, sessionId) && (!admitted || admitted());
    }
    setWork(old => ({ ...old, [key]: { action, serial: ++serial.current, available } }));
    movement.deactivate();
    setActive(key);
    setNotice("");
  }

  async function utility(action: ExplorerAction) {
    const clients = action.kind === "clients";
    if (clients && clientsOpening.current) return;
    if (clients) clientsOpening.current = true;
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
      const existingClients = clientsScope.current && now.keys?.includes(clientsScope.current) && !ending.current.has(clientsScope.current)
        ? clientsScope.current : undefined;
      key = (action.kind === "analytics" ? previous : clients ? existingClients ?? usable : usable) ?? await allocate(action.kind !== "analytics");
      if (action.kind === "analytics") analyticsScope.current = key; else windowTools.current.add(key);
      if (clients) clientsScope.current = key;
      dispatch(key, action);
    } catch (reason) {
      setNotice(nativeMessage(reason, "The workspace tool could not be opened."));
    } finally { if (key) busy.current.delete(key); if (clients) clientsOpening.current = false; }
  }

  function openAiIntegrations() {
    setShowInbox(previous => previous + 1);
    assistantInbox.refresh();
    void utility({ kind: "clients" });
  }

  function approvalAvailable({ scope, request }: McpRequestReview) {
    if (!sessionAvailable(scope.workspaceId, scope.sessionId)) return false;
    const client = currentInbox.current?.clients.find(item => item.clientId === request.clientId);
    const member = client?.access.find(grant => grant.id === request.grantId);
    const sameServer = (other: McpAccessScope) => other.clientId === scope.clientId
      && other.workspaceId === scope.workspaceId && other.sessionId === scope.sessionId
      && other.connectionId === scope.connectionId && other.connectionRevision === scope.connectionRevision
      && other.connectionName === scope.connectionName && other.engine === scope.engine && other.environment === scope.environment;
    const now = Date.now();
    if (client?.paused || !member || member.clientId !== request.clientId || !sameServer(member.scope)
      || member.scope.id !== scope.id || member.scope.database !== scope.database || member.scope.role !== scope.role
      || !(live(member.expiresAt) && Date.parse(request.expiresAt) > now)) return false;
    const group = client?.sets?.find(set => set.grantIds.includes(request.grantId));
    if (group && (!sameServer(group.server) || !live(group.expiresAt))) return false;
    const context = latest.current.contexts[scope.workspaceId];
    if (context?.state === "sqlite") return scope.engine === "sqlite" && scope.connectionId === context.receipt.sessionId
      && scope.connectionRevision === 0 && scope.database === "main" && scope.connectionName === context.receipt.name;
    if (context?.state !== "connected") return false;
    const target = context.target;
    if (target.connectionId !== scope.connectionId || target.connectionRevision !== scope.connectionRevision
      || target.connectionName !== scope.connectionName || !target.engine.toLowerCase().replace(/[^a-z]/g, "").startsWith(scope.engine)) return false;
    if (target.database === scope.database) return true;
    // A set uses the live server session as its owner. Only an exact member may
    // open a sibling database, and only after the native decision succeeds.
    return !!scope.database && !!group && !children.current.has(scope.workspaceId);
  }

  async function openApproved(approval: McpRequestReview) {
    if (!approvalAvailable(approval)) { setNotice("The reviewed database session is no longer available."); return; }
    const { scope, object, request } = approval;
    const context = latest.current.contexts[scope.workspaceId];
    let destination: DatabaseSource | undefined;
    if (context?.state === "connected" && context.target.database !== scope.database) {
      if (request.automatic) {
        // Reuse only a live child of the exact server. Opening a new child
        // could look up credentials even if the final handoff were denied.
        for (const [workspace, parent] of children.current) {
          if (parent !== scope.workspaceId) continue;
          const child = latest.current.contexts[workspace];
          if (child?.state === "connected" && child.target.database === scope.database
            && child.target.connectionId === scope.connectionId && child.target.connectionRevision === scope.connectionRevision
            && sessionAvailable(workspace, child.target.sessionId)) {
            destination = { workspace, target: child.target };
            break;
          }
        }
        if (!destination) {
          setNotice("The database closed before the assistant request could open. Review access in AI integrations.");
          return;
        }
      } else {
        try {
          destination = await database({ workspace: scope.workspaceId, target: context.target }, scope.database);
        } catch (reason) {
          setNotice(nativeMessage(reason, "The reviewed database could not be opened. No document was created."));
          return;
        }
      }
    }
    const available = () => approvalAvailable(approval) && (!destination || movementDatabaseCurrent(destination));
    if (!available()) { setNotice("Database access changed while opening the approved request."); return; }
    const sessionId = destination?.target.sessionId ?? scope.sessionId;
    const workspaceId = destination?.workspace ?? scope.workspaceId;
    // Consume the exact handoff once on the final workspace, including when
    // automatic navigation reuses a database that was already open.
    try {
      await invoke<void>("mcp_request_handoff", {
        requestId: request.id, digest: approval.digest, workspaceId, sessionId,
      }, { workspace: workspaceId });
    } catch {
      setNotice("DataStratum could not verify the approved database and its access. No document was opened.");
      return;
    }
    if (!available()) { setNotice("Database access changed while opening the approved request."); return; }
    const handoff = { kind: "ai-handoff" as const, approval, sessionId, available, fail: setNotice };
    const focus = object && { schema: object.namespace, name: object.name };
    let action: ExplorerAction;
    if (request.operation === "open_diagram") {
      action = focus && scope.engine !== "redis" && scope.engine !== "valkey" ? { kind: "diagram-object", object: focus } : { kind: "diagram" };
    } else if (request.operation === "open_table" && object && focus) {
      if (scope.engine === "mongodb") action = { kind: "collection", name: focus.name };
      else if (scope.engine === "postgresql") action = { kind: "object", schema: focus.schema,
        object: { name: focus.name, kind: object.kind === "view" ? "VIEW" : "BASE TABLE" } };
      else action = handoff;
    } else action = handoff;
    dispatch(workspaceId, action, available);
  }

  useAutomaticHandoffs(assistantInbox.inbox, openApproved, assistantInbox.refresh, setNotice);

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
      sessionChecks.current.delete(key);
      checkingCatalog.current.delete(key);
      confirmed.current.delete(key);
      windowTools.current.delete(key);
      if (analyticsScope.current === key) analyticsScope.current = null;
      if (clientsScope.current === key) clientsScope.current = null;
      preparing.current.delete(key);
      preparers.current.delete(key);
      pendingSheets.current.delete(key);
      forgetWorkspace(key);
    }
    const keep = <T,>(entries: Record<string, T>) => Object.fromEntries(Object.entries(entries).filter(([key]) => list.includes(key)));
    setContexts(keep);
    setInitial(keep);
    setConnectionUpdates(keep);
    setRequests(keep);
    setWork(keep);
    setExplorerObjects(keep);
    setReveal(old => old && list.includes(old.workspace) ? old : null);
    setKeys(list);
    setActive(old => old && list.includes(old) ? old : anotherDocument(list) ?? list[0] ?? null);
  }

  function databaseEnded(key: string) {
    const state = latest.current.contexts[key]?.state;
    return children.current.has(key) && (state === "profile_closed" || state === "disconnected");
  }

  function closeLabel(key: string) {
    const context = latest.current.contexts[key];
    if (children.current.has(key) && context?.state !== "connected") {
      return initial[key]?.state === "connected" ? description(initial[key], true) : "Database session";
    }
    return labels.get(key)?.text ?? description(context, children.current.has(key));
  }

  async function close(key: string) {
    if (ending.current.has(key)) return;
    setClosing(null);
    ending.current.add(key);
    setCloseVersion(version => version + 1);
    const label = closeLabel(key);
    const ended = databaseEnded(key);
    const related = [key, ...[...children.current].flatMap(([child, parent]) => parent === key ? [child] : [])];
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const save = Promise.all(related.map(scope => preparers.current.get(scope)?.()));
      await Promise.race([save, new Promise<never>((_, reject) => {
        timer = setTimeout(() => reject("Private drafts could not be saved within 3 seconds. Try again once the connection answers."), 3000);
      })]);
    } catch (reason) {
      ending.current.delete(key);
      setCloseVersion(version => version + 1);
      setNotice(label + " · " + nativeMessage(reason, "Private drafts could not be saved, so the connection stays open."));
      return;
    } finally { clearTimeout(timer); }
    try {
      while (true) {
        try {
          reconcile(await invoke<string[]>("workspace_close", {}, { workspace: key }));
          setNotice((ended ? "Closed " : "Disconnected ") + label + ".");
          break;
        } catch (reason) {
          setNotice(label + " · " + nativeMessage(reason, "The connection did not confirm that it closed. Verify outstanding work before retrying."));
          if (stillClosing(reason)) { await new Promise(resolve => setTimeout(resolve, 1500)); continue; }
          const list = await invoke<WorkspaceList>("workspaces_list").catch(() => null);
          if (list) reconcile(list.keys, list.databaseParents);
          break;
        }
      }
    } finally {
      ending.current.delete(key);
      setCloseVersion(version => version + 1);
    }
    await profileList.reload();
  }

  function chooseArea(next: NavigationArea) {
    setArea(next);
    setSqlPicker(false);
    setExplorerOpen(true);
  }

  function browseDatabase(workspace: string, sessionId: string) {
    if (!sessionAvailable(workspace, sessionId)) return;
    chooseArea("Explorer");
    setBrowse({ workspace, sessionId, serial: ++serial.current });
  }

  function showHome(all = false) {
    if (all) setSelectedConnection(null);
    else if (active) {
      const sessionId = currentSession(contexts[active]);
      if (sessionId) setSelectedConnection({ workspace: active, sessionId });
    }
    movement.deactivate();
    setActive(null);
    setNotice("");
  }

  function profileFor(key: string | null | undefined) {
    const id = key && connectedProfile(contexts[key]);
    return profileList.list.find(profile => profile.id === id);
  }

  function rootFor(profile: ProfileSummary) {
    return keys?.find(key => !children.current.has(key) && connectedProfile(confirmed.current.get(key)) === profile.id);
  }

  function runProfileAction(action: NonNullable<typeof profileAction>, profile: ProfileSummary) {
    setProfileAction(null);
    switch (action) {
      case "connect": void connectProfile(profile); break;
      case "edit-profile": void openProfile(profile.id); break;
      case "rename-profile": renameProfile(profile); break;
      case "remove-profile": removeProfile(profile); break;
    }
  }

  function transferHere() {
    if (selectedObject && !["keys", "file"].includes(selectedObject.object.kind)) {
      dispatch(selectedObject.workspace, { kind: "transfer-object", object: selectedObject.object });
      return;
    }
    if (homeConnection?.transfer && !movementActive) homeConnection.transfer();
    else movement.open({ mode: "copy" });
  }

  function handleMenu(command: string) {
    if (closing || mutation || !keys) return;
    const selected = movementActive ? null : active ??
      (selectedConnection && sessionAvailable(selectedConnection.workspace, selectedConnection.sessionId) ? selectedConnection.workspace : null);
    const panel = movementActive ? document.getElementById("data-movement-panel") :
      active ? document.getElementById("workspace-pane-" + active) : null;
    const profile = profileFor(selected);
    const supported = sqlTarget(selected ?? "", selected ? contexts[selected] : undefined);
    switch (command) {
      case "new-connection": if (!atLimit) void openProfile(null); else setNotice("Disconnect a connection to open another."); return;
      case "open-workspace": void utility({ kind: "portable" }); return;
      case "new-window": void invoke("workbench_window_open", { profileId: null }).catch(reason =>
        setNotice(nativeMessage(reason, "A new window could not be opened."))); return;
      case "close-tab": {
        const closeTab = currentCloseButton(tabHost);
        if (closeTab) closeTab.click(); else setNotice("Select a document with a Close tab action.");
        return;
      }
      case "sample": if (!atLimit) void openSample(); else setNotice("Disconnect a connection to open another."); return;
      case "connect":
        if (profileList.list.length) setProfileAction("connect");
        else if (!atLimit) void openProfile(null);
        else setNotice("Disconnect a connection to open another.");
        return;
      case "disconnect":
        if (selected && currentSession(contexts[selected])) setClosing(selected);
        else setNotice("Select an open connection to disconnect.");
        return;
      case "edit-profile": case "rename-profile": case "remove-profile":
        if (profile) runProfileAction(command, profile);
        else if (profileList.list.length) setProfileAction(command);
        else setNotice("Save a profile before using this command.");
        return;
      case "browse-current": {
        if (selected) showConnection(selected);
        else { chooseArea("Explorer"); showHome(true); }
        requestAnimationFrame(() => document.querySelector<HTMLInputElement>("#workspace-landing .home-objects input")?.focus());
        return;
      }
      case "home": chooseArea("Explorer"); showHome(); return;
      case "connections": chooseArea("Explorer"); showHome(true); return;
      case "explorer": chooseArea("Explorer"); return;
      case "sql": chooseArea("SQL"); return;
      case "activity": chooseArea("Activity"); return;
      case "new-sql":
        if (supported) dispatch(supported.key, { kind: "query", sessionId: supported.sessionId });
        else { chooseArea("SQL"); setSqlPicker(true); }
        return;
      case "results": case "import": case "export": {
        const selectors = { results: "#toggle-results[aria-label='Toggle results panel']", import: '[id^="table-import-"]',
          export: '[id^="table-export-"], .query-export-trigger' };
        const button = visibleCommand(panel, selectors[command]);
        if (button) button.click();
        else setNotice(command === "results" ? "Select a SQL editor with a Results panel." :
          command === "import" ? "Open a table that supports import and finish any pending edits." : "Open an exportable table or SQL result.");
        return;
      }
      case "commands": setWindowPalette(true); return;
      case "transfer": transferHere(); return;
      case "snapshots": void utility({ kind: "snapshots" }); return;
      case "analytics": void utility({ kind: "analytics" }); return;
      case "formatters": void utility({ kind: "plugins" }); return;
      case "mcp": openAiIntegrations(); return;
      case "tool-guide": requestAnimationFrame(showGuide); return;
      case "find-data": setFinding(true); return;
    }
  }

  if (solo) return <>{single}</>;
  if (!keys) return <WorkbenchOpening/>;
  const explorerMax = Math.max(explorerMin, Math.min(explorerWidthLimit, Math.floor(windowWidth * 0.33), windowWidth - 560));
  const defaultExplorerWidth = clamp(windowWidth * 0.22, windowWidth <= 760 ? 180 : 205, 272);
  const explorerWidth = clamp(savedExplorerWidth ?? defaultExplorerWidth, explorerMin, explorerMax);
  const atLimit = keys.length >= limit && !keys.some(key => canReuse(key, contexts[key]));
  const lastContext = (key: string) => confirmed.current.get(key) ?? contexts[key];
  const labels = fileLabels(keys, lastContext);
  const targetName = (key: string) => labels.get(key)?.text ?? description(lastContext(key), true);
  const sources: Source[] = keys.filter(key => !children.current.has(key) && contexts[key]).map(workspace =>
    ({ workspace, context: contexts[workspace], fileLabel: labels.get(workspace)?.text }));
  // A failed server catalog can leave independently owned database
  // sessions open. Keep them reachable until native routing retires them.
  // Use old metadata only to label a closed session, never to run a command.
  const retained: RetainedDatabase[] = [];
  for (const [child, parent] of children.current) {
    const state = contexts[parent]?.state;
    if (state !== "profile_closed" && state !== "disconnected") continue;
    const context = contexts[child];
    if (context?.state === "connected") {
      retained.push({ workspace: child, target: context.target });
    } else if (context && context.state !== "loading") {
      retained.push({ workspace: child, target: null, label: closeLabel(child), unavailable: context.state === "unavailable" });
    }
  }
  const profiles = { ...profileList, open: (profile: string | null) => { void openProfile(profile); } };
  const liveDatabases = keys.flatMap(workspace => contexts[workspace]?.state === "connected" ? [{ workspace, target: contexts[workspace].target }] : []);
  const transferConnections = {
    sessions: JSON.stringify([closeVersion, keys.flatMap(key => {
      const session = currentSession(contexts[key]);
      return session && sessionAvailable(key, session) ? [[key, session]] : [];
    })]),
    disconnecting: ending.current.size > 0,
    active: movementActive,
    saved: profileList.list,
    live: liveDatabases.filter(movementDatabaseCurrent).map(source => ({ ...source, root: !children.current.has(source.workspace) })),
    atLimit, more: profileList.after ? profileList.more : undefined, loading: profileList.loading,
    connect: openSavedConnection, open: database, current: movementDatabaseCurrent,
    edit: (profile: ProfileSummary, message: string) => { void openProfile(profile.id, message); },
    create: () => { void openProfile(null); },
  };
  const selectedObject = !movementActive && active && explorerObjects[active] && ownsExplorerObject(contexts[active], explorerObjects[active])
    ? { workspace: active, object: explorerObjects[active] } : null;
  const currentKey = movementActive ? null : active ?? selectedConnection?.workspace;
  const current = currentKey && (active || selectedConnection && sessionAvailable(currentKey, selectedConnection.sessionId)) ? contexts[currentKey] : undefined;
  const currentSql = currentKey && sqlTarget(currentKey, current);
  const sqlTargets = keys.flatMap(key => { const target = sqlTarget(key, contexts[key]); return target && sessionAvailable(key, target.sessionId) ? [target] : []; });
  const sqlLibraries = current?.state === "connected" && /^PostgreSQL(?:$|[ ·])/i.test(current.target.engine) && currentKey;
  const homeConnection: HomeConnection | null = (() => {
    if (!currentKey) return null;
    if (current?.state === "connected") {
      const { connectionName, database, engine, environment, sessionId } = current.target;
      if (!sessionAvailable(currentKey, sessionId)) return null;
      const mongo = /^MongoDB(?:$|[ .·])/i.test(engine), keyValue = !!keyFamily(engine);
      return {
        name: connectionName, database, engine, environment,
        icon: mongo ? "collection" : keyValue ? "keys" : "database",
        browse: mongo ? () => dispatch(currentKey, { kind: "catalog" }) : keyValue ? () => dispatch(currentKey, { kind: "keys" }) :
          () => browseDatabase(currentKey, sessionId),
        newSql: currentSql ? () => dispatch(currentKey, { kind: "query", sessionId }) : undefined,
        transfer: database ? () => openScopedMovement(currentKey, "copy", sessionId) : undefined,
      };
    }
    if ((current?.state === "sqlite" || current?.state === "duckdb") && sessionAvailable(currentKey, current.receipt.sessionId)) {
      const { sessionId } = current.receipt;
      const name = labels.get(currentKey)?.text ?? current.receipt.name;
      const duck = current.state === "duckdb";
      // The temporary sample is for exploring. Its transfers stay disabled, as in Explorer.
      const sample = current.state === "sqlite" && current.receipt.sample;
      return { name, database: name, engine: duck ? "DuckDB" : "SQLite", environment: sample ? "Temporary sample" : "Local file",
        icon: duck && current.receipt.kind === "parquet" ? "file" : "database",
        browse: duck && current.receipt.kind === "parquet" ? () => dispatch(currentKey, { kind: "duck-data", tableId: null })
          : () => browseDatabase(currentKey, sessionId),
        newSql: currentSql ? () => dispatch(currentKey, { kind: "query", sessionId }) : undefined,
        transfer: sample ? undefined : () => openScopedMovement(currentKey, "copy", sessionId),
      };
    }
    return null;
  })();
  const profilesHome = <ProfilesHome profiles={profiles}
    create={atLimit ? undefined : () => void openProfile(null)}
    openWorkspace={() => void utility({ kind: "portable" })}
    sample={{ open: () => void openSample(), opening: openingSample, disabled: atLimit }}
    setup={atLimit ? undefined : engine => void openProfile(null, undefined, undefined, engine)}
    openFile={atLimit ? undefined : file => void openProfile(null, undefined, file)}
    connected={profile => !!rootFor(profile)} busy={profile => connecting.has(profile.id)}
    failure={profile => connectFailure?.profile.id === profile.id ? connectFailure.message : undefined}
    open={profile => void connectProfile(profile)}
    actions={profile => {
      const key = rootFor(profile);
      return [
        key ? { label: "Disconnect", icon: "plug", run: () => setClosing(key) } :
          { label: "Connect", icon: "plug", run: () => void connectProfile(profile) },
        { label: "Edit profile…", icon: "edit", run: () => void openProfile(profile.id) },
        { label: "Rename…", icon: "edit", run: () => renameProfile(profile), disabledReason: key ? "Disconnect first" : undefined },
        { label: "Open in New Window", icon: "workspace", run: () => openProfileWindow(profile.id) },
        { label: "Remove saved connection…", icon: "close", run: () => removeProfile(profile), disabledReason: key ? "Disconnect first" : undefined },
      ];
    }}/>;
  const toolSession = current && currentSession(current);
  const tools = workbenchTools({
    menu: handleMenu, home: homeConnection, postgres: !!sqlLibraries,
    scope: homeConnection ? [homeConnection.name, homeConnection.database !== homeConnection.name && homeConnection.database,
      homeConnection.environment].filter(Boolean).map(value => catalogText(String(value)).text).join(" / ") : "",
    file: atLimit ? undefined : file => void openProfile(null, undefined, file),
    migrate: () => movement.open({ mode: "migrate" }),
    open: action => {
      if (!currentKey || !toolSession || !sessionAvailable(currentKey, toolSession)) {
        setNotice("The connection changed. Select an open database in Explorer.");
        return;
      }
      dispatch(currentKey, action, () => sessionAvailable(currentKey, toolSession));
    },
  });
  const generalCommands: Command[] = [
    ["Home", "home"], ["Show Explorer", "explorer"], ["Show SQL", "sql"], ["Show activity", "activity"],
    ["New SQL", "new-sql"], ["New connection", "new-connection"], ["Connect to a saved database", "connect"],
    ["Try a sample database", "sample"],
    ["New window", "new-window"], ["Open workspace…", "open-workspace"], ["Transfer data…", "transfer"],
    ["Saved schema snapshots", "snapshots"], ["Join DuckDB & Parquet", "analytics"],
    ["Export formatters", "formatters"], ["AI integrations", "mcp"], ["Workbench guide", "tool-guide"],
    ["Close tab", "close-tab"], ["Disconnect", "disconnect"], ["Edit profile…", "edit-profile"],
    ["Rename profile…", "rename-profile"], ["Remove saved connection…", "remove-profile"],
    ["Results", "results"], ["Import…", "import"], ["Export…", "export"],
  ].map(([label, command]) => ({ label, run: () => handleMenu(command) }));
  const windowCommands = [...generalCommands, ...tools.filter(tool => !generalCommands.some(c => c.label === tool.label))];
  const revealSource = reveal && (!reveal.openRows || !movementActive && active === reveal.workspace)
    && ownsExplorerObject(contexts[reveal.workspace], reveal.object) ? reveal : null;
  const closingEnded = !!closing && databaseEnded(closing);
  const affected = closing ? [closing, ...[...children.current].flatMap(([child, parent]) => parent === closing ? [child] : [])] : [];
  const closingTabs = Array.from(tabHost?.querySelectorAll('[role="tab"][aria-controls]') ?? [])
    .filter(tab => affected.some(key => tab.getAttribute("aria-controls") === "workspace-pane-" + key));
  const documentCount = closingTabs.length;
  const closingDocumentSummary = documentCount ? ` ${documentCount} open ${documentCount === 1 ? "document closes" : "documents close"}.` : "";
  const unsavedDocuments = closingTabs.some(tab => !tab.id.endsWith("-tab-connection"));
  const activePanel = movementActive ? "data-movement-panel" : active ? "workspace-pane-" + active : "workspace-landing";
  return <ExplorerSearch.Provider value={{
    index, open: () => setFinding(true),
    description: (workspace, object) => {
      const context = latest.current.contexts[workspace];
      if (!sessionAvailable(workspace, object.sessionId) || !ownsExplorerObject(context, object)) return null;
      const where = context?.state === "connected" ? context.target.environment : "Local file";
      return { text: [targetName(workspace), where].map(text => catalogText(text).text).join(" · "),
        production: where.toLowerCase() === "production" };
    },
    unavailable: () => setNotice("This object is no longer loaded. Check its connection in Explorer."),
  }}><div className="connection-shell" data-explorer-open={explorerOpen}
    style={{ "--window-explorer-width": explorerWidth + "px" } as CSSProperties}>
    <nav className="window-skip" aria-label="Keyboard navigation">
      <button type="button" aria-controls={activePanel} onClick={() => skipToWorkspace(activePanel)}>Skip to workspace</button>
    </nav>
    <NavigationRail home={() => handleMenu("home")} tools={() => setGuide(true)} area={area} open={explorerOpen} count={activity.count} assistants={<AiInboxStatus inbox={assistantInbox.inbox} open={openAiIntegrations}/>} choose={next => {
      if (next === area && explorerOpen) setExplorerOpen(false); else chooseArea(next);
    }}/>
    <aside className="window-explorer-area" aria-label={area === "Explorer" ? "Explorer" : area + " navigation"} hidden={!explorerOpen}>
      <Explorer sources={sources} retained={retained} profiles={profiles} connect={database} dispatch={dispatch} close={setClosing}
        home={homeHost && !active && !movementActive && currentKey && current && selectedConnection
          && sessionAvailable(currentKey, selectedConnection.sessionId)
          ? { ...selectedConnection, node: homeHost, schema: current.state === "connected" ? current.target.schema : "",
            select: ({ workspace, sessionId }) => {
              // A pending branch must never redirect an open document or a newer Home choice.
              if (latest.current.active || (workspace === selectedConnection.workspace && sessionId === selectedConnection.sessionId)) return;
              setSelectedConnection(previous => previous === selectedConnection ? { workspace, sessionId } : previous);
            },
          } : null}
        browse={browse} selectedConnection={selectedConnection} connectProfile={profile => void connectProfile(profile)} connecting={connecting}
        renameProfile={renameProfile} removeProfile={removeProfile}
        activeObject={selectedObject} reveal={revealSource} liveDatabases={liveDatabases} parentWorkspace={key => children.current.get(key) ?? key}
        notice={setNotice} clearReveal={() => setReveal(null)} openTransfer={() => movement.open({ mode: "copy" })}
        openWindow={openProfileWindow} checkCatalog={checkCatalog}
        sessionAvailable={sessionAvailable} hidden={area !== "Explorer"} atLimit={atLimit}/>
      {area !== "Explorer" && <div className="window-explorer" id="window-navigation">
        {area === "SQL" ? <SqlNavigation tabs={tabHost} targets={sqlTargets} current={currentKey} pick={sqlPicker}
          create={target => dispatch(target.key, { kind: "query", sessionId: target.sessionId })}
          history={sqlLibraries ? () => dispatch(sqlLibraries, { kind: "history" }) : undefined}
          drafts={sqlLibraries ? () => dispatch(sqlLibraries, { kind: "drafts" }) : undefined}
          connect={() => handleMenu("connect")}/> :
          <ActivityNavigation activity={activity} attention={{ count: assistantInbox.inbox?.pending ?? 0, open: openAiIntegrations }} openMovement={mode => movement.open({ mode })}/>}
      </div>}
      {explorerOpen && <Splitter side label={area + " width"} controls={area === "Explorer" ? "window-explorer" : "window-navigation"}
        min={explorerMin} max={explorerMax} value={explorerWidth} onResize={setSavedExplorerWidth}/>}
    </aside>
    <div className="connection-content">
      {(!active || movementActive) && <header className="window-home-header top-bar">
        <strong className="wordmark">DataStratum</strong>
        <span className="workspace-name"><Icon name="workspace"/>Local workspace</span>
        <div className="header-actions"><button id="open-commands" className="command-button" aria-label="Find a command"
          aria-haspopup="dialog" aria-expanded={windowPalette} aria-keyshortcuts={shortcutAria(shortcuts.palette)}
          onClick={() => setWindowPalette(true)}><Icon name="search"/>Find a command{shortcuts.palette && <kbd>{shortcutText(shortcuts.palette)}</kbd>}</button></div>
      </header>}
      <DocumentStrip className="window-document-tabs" label="Workspace documents" host={setTabHost} tools={<OpenDocuments host={tabHost}/>}/>
      {movement.isOpen && tabHost && <DocumentSlot host={tabHost}>
        <div className="table-doc-tab"><button className="editor-tab" role="tab" id="data-movement-tab"
          aria-controls="data-movement-panel" aria-selected={movementActive} tabIndex={movementActive ? 0 : -1} onClick={movement.activate}
          onKeyDown={event => { if (event.key === "Delete") { event.preventDefault(); movement.close(); } }}><Icon name="activity"/>{movement.label}</button>
          <button className="table-close-tab" aria-label={"Close " + movement.label.toLowerCase()} onClick={movement.close}><Icon name="close"/></button></div>
      </DocumentSlot>}
      {notice && <p className="connection-notice" role="status">{notice} <button className="text-action" onClick={() => setNotice("")}>Dismiss</button></p>}
      {connectFailure && <div className="connection-notice" role="status">
        <span>{connectFailure.profile.fields.name} · {connectFailure.message}</span>{" "}
        <button className="text-action" onClick={() => {
          const current = profiles.list.find(profile => profile.id === connectFailure.profile.id);
          if (current) void connectProfile(current);
          else setNotice("Reload saved profiles in Explorer to find this connection.");
        }}>Retry</button>{" "}
        <button className="text-action" onClick={() => void openProfile(connectFailure.profile.id, connectFailure.message)}>Edit profile</button>{" "}
        <button className="text-action" onClick={() => setConnectFailure(null)}>Dismiss</button>
      </div>}
      <AiAccessConnections.Provider value={transferConnections}>{keys.map(key => <WorkspaceKey.Provider key={key} value={key}>
        <WorkspacePresentation.Provider value={{
          production: contexts[key]?.state === "connected" && contexts[key].target.environment.toLowerCase() === "production",
          tabHost, active: !movementActive && active === key, activate: () => { movement.deactivate(); setActive(key); }, target: targetName(key), notice: setNotice,
          request: work[key], clear: () => {
            const consumed = work[key]?.serial;
            setWork(old => { if (old[key]?.serial !== consumed) return old; const { [key]: _, ...rest } = old; return rest; });
          },
          dismiss: () => setActive(current => current === key ? anotherDocument(keys.filter(candidate => candidate !== key)) : current),
          connected: (sessionId, keepDocument) => showConnected(key, sessionId, keepDocument),
          openKeys: sessionId => { if (sessionAvailable(key, sessionId)) dispatch(key, { kind: "keys" }); },
          explorerOpen, home: profilesHome, windowCommands, allConnections: () => handleMenu("connections"), browse: sessionId => browseDatabase(key, sessionId), openMovement: (mode, sessionId, object) => openScopedMovement(key, mode, sessionId, object),
          aiInbox: { inbox: assistantInbox.inbox, refreshInbox: assistantInbox.refresh, showInbox: key === clientsScope.current ? showInbox : undefined,
            reviewRequest: reviewAssistant }, openAiIntegrations,
          toggleExplorer: () => setExplorerOpen(value => !value), setExplorerObject, revealExplorerObject,
        }}>
          {/* Documents own their named tab panels. This host also holds the toolbar and status bar. */}
          <div className="connection-pane" id={"workspace-pane-" + key} tabIndex={-1} hidden={movementActive || key !== active} inert={movementActive || key !== active}>
            {pane({ workspace: key, initial: initial[key], connectionUpdate: connectionUpdates[key], report: reportFor(key), request: requests[key] ?? null,
              finishRequest: serial => finishRequest(key, serial), profiles, prepareClose: prepareFor(key) })}
          </div>
        </WorkspacePresentation.Provider>
      </WorkspaceKey.Provider>)}</AiAccessConnections.Provider>
      {movement.isOpen && <main data-guide="transfer" className="movement-main" hidden={!movementActive} inert={!movementActive}>
        <div className="connection-pane" id="data-movement-panel" role="tabpanel" tabIndex={-1} aria-labelledby="data-movement-tab">
          <FileLabels.Provider value={labels}>{movement.content(transferConnections)}</FileLabels.Provider>
        </div>
      </main>}
      {!active && !movementActive && <main data-guide={homeConnection?.icon === "file" ? "parquet" : connectionTopic(homeConnection?.engine)} id="workspace-landing" className="workspace-landing" tabIndex={-1}>
        {homeConnection ? <ConnectedHome connection={homeConnection} results={setHomeHost} connections={() => handleMenu("connections")}/> : profilesHome}
      </main>}
    </div>
    {assistantRequest && <AssistantRequestReview key={assistantRequest.id} request={assistantRequest} inbox={assistantInbox.inbox} available={approvalAvailable}
      close={() => reviewAssistant(null)} handoff={openApproved} refresh={assistantInbox.refresh}/>}
    {windowPalette && <CommandPalette commands={windowCommands} dismiss={() => setWindowPalette(false)}/>}
    {profileAction && <CommandPalette guide="connections" title={profileAction === "connect" ? "Connect to a saved database" : profileAction === "remove-profile" ? "Remove a saved connection" : profileAction === "rename-profile" ? "Rename a connection" : "Edit a connection"}
      search="Find a connection" placeholder="Name or host…" commands={profileList.list.map(profile => ({
      identity: profile.id, production: profile.fields.environment === "production",
      detail: engineLabels[profileEngine(profile.fields)] + " · " + environmentLabels[profile.fields.environment],
      label: profile.fields.name + " · " + profileEndpoint(profile.fields), run: () => runProfileAction(profileAction, profile),
    }))} dismiss={() => setProfileAction(null)}/>}
    {finding && <CommandPalette dataOnly title="Find data" search="Search loaded objects" placeholder="Table, collection, file or database…"
      fallback={homeConnection ? tools[0] : tools.find(tool => tool.label === "All connections")}
      commands={[]} dismiss={() => setFinding(false)}/>}
    {guide && <CommandPalette title="Tools" search="Search tools" placeholder="Search tools and tasks…"
      commands={tools} dismiss={() => setGuide(false)}/>}
    {movement.review}
    {mutation && <ProfileMutationDialog mutation={mutation} close={() => setMutation(null)} apply={async name => {
      try {
        if (mutation.kind === "rename") {
          await savedProfileApi.rename(mutation.profile, name);
          setNotice("Renamed connection to " + name + ".");
        } else {
          const pending = await savedProfileApi.remove(mutation.profile);
          setNotice(pending ? "Saved connection removed. Its password is queued for cleanup in system credential storage." : "Saved connection removed.");
        }
        setConnectFailure(old => old?.profile.id === mutation.profile.id ? null : old);
      } finally {
        await profileList.reload();
      }
    }}/>}
    {closing && <CloseReview title={(closingEnded ? "Close " : "Disconnect ") + closeLabel(closing) + "?"}
      action={closingEnded ? "Close session" : "Disconnect"}
      body={(closingEnded ? "The database session ended. This removes its entry from Explorer."
        : contexts[closing]?.state === "sqlite" && contexts[closing].receipt.sample ? "This removes the temporary sample and all changes you made to it."
        : affected.length > 1 ? `This closes the server connection and its ${affected.length - 1} open ${affected.length === 2 ? "database" : "databases"}.`
        : children.current.has(closing) ? "This closes sessions for the selected database." : "This closes sessions for the selected connection.") + closingDocumentSummary
        + (unsavedDocuments ? " Any unsaved work and results in these documents will be lost. Open transactions may roll back. Verify any write still awaiting confirmation before retrying." : "")}
      dismiss={() => setClosing(null)} apply={() => void close(closing)}/>}
  </div></ExplorerSearch.Provider>;
}

function ProfileMutationDialog({ mutation, close, apply }: {
  mutation: ProfileMutation; close: () => void; apply: (name: string) => Promise<void>;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const busy = useRef(false);
  const [name, setName] = useState(mutation.profile.fields.name);
  const [waiting, setWaiting] = useState(false);
  const [error, setError] = useState("");
  const rename = mutation.kind === "rename";
  const title = rename ? "Rename connection" : "Remove saved connection?";
  useEffect(() => {
    const node = dialog.current!;
    const previous = document.activeElement;
    node.showModal();
    return () => { node.close(); if (previous instanceof HTMLElement && previous.isConnected) previous.focus(); };
  }, []);
  async function submit() {
    if (busy.current) return;
    busy.current = true;
    setWaiting(true);
    setError("");
    try { await apply(name.trim()); close(); }
    catch (reason) { setError(nativeMessage(reason, "The saved connection could not be updated.")); }
    finally { busy.current = false; setWaiting(false); }
  }
  return <dialog ref={dialog} className="sql-dialog profile-mutation" aria-labelledby="profile-mutation-title" onCancel={event => {
    event.preventDefault(); if (!busy.current) close();
  }}>
    <form onSubmit={event => { event.preventDefault(); void submit(); }}>
      <h2 id="profile-mutation-title">{title}</h2>
      {rename ? <label>Connection name<input autoFocus value={name} required maxLength={140} disabled={waiting}
        onChange={event => setName(event.currentTarget.value)}/></label> : <p>Remove “{mutation.profile.fields.name}” and its attached password from this device? The database and its data stay intact.</p>}
      {error && <p role="alert">{error}</p>}
      <footer>
        <button type="button" className="sql-button" autoFocus={!rename} disabled={waiting} onClick={close}>Cancel</button>
        <button className="sql-button sql-primary" type="submit" disabled={waiting || rename && (!name.trim() || name.trim() === mutation.profile.fields.name)}>
          {rename ? "Rename" : "Remove saved connection"}
        </button>
      </footer>
    </form>
  </dialog>;
}
