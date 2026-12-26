import { Children, cloneElement, createContext, Fragment, isValidElement, useContext, useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactNode, type Ref } from "react";
import { createPortal } from "react-dom";
import type { DiagramObjectRef, McpRequestReview, MovementMode, ObjectSummary } from "../../../packages/contracts/src/index";
import type { AiInboxPresentation } from "./ai-inbox";
import { navigateTabs, type Command } from "./layout";
import { WorkspaceKey } from "./native";
import { catalogText } from "./catalog-identifier";
import { Icon } from "./icons";
import { ExplorerActionMenu } from "./explorer-action-menu";
import { explorerObjectKey, explorerObjectName, type ExplorerObject, type ScopedExplorerObject } from "./explorer-identity";
import type { TableSelection } from "./sqlite-table-native";

export type ExplorerAction =
  | { kind: "ai-handoff"; approval: McpRequestReview; sessionId: string; available: () => boolean; fail: (message: string) => void }
  | { kind: "query"; sessionId: string }
  | { kind: "object"; schema: string; object: ObjectSummary }
  | { kind: "mysql-object"; after: string | null; name: string; search: string }
  | { kind: "sqlserver-object"; id: number; schema: string; name: string; objectKind: string }
  | { kind: "diagram-object"; object: DiagramObjectRef }
  | { kind: "sqlite-object"; sessionId: string; selection: TableSelection }
  | { kind: "transfer-object"; object: ExplorerObject }
  | { kind: "transfer-database"; sessionId: string }
  | { kind: "migrate-database"; sessionId: string }
  | { kind: "duck-data"; tableId: string | null }
  | { kind: "schema"; schema: string }
  | { kind: "new-table"; schema: string }
  | { kind: "collection" | "key-object"; name: string }
  | { kind: "receipt" | "catalog" | "diagram" | "database" | "backup" | "administration" | "keys" | "analytics" | "portable" | "snapshots" | "plugins" | "schedules" | "clients" | "history" | "drafts" };

type Request = { serial: number; action: ExplorerAction; available?: () => boolean };
export const WorkspacePresentation = createContext<{
  tabHost: HTMLElement | null;
  active: boolean;
  activate: () => void;
  target: string;
  notice: (message: string) => void;
  request: Request | undefined;
  clear: () => void;
  dismiss: () => void;
  explorerOpen: boolean;
  home?: ReactNode;
  browse?: (sessionId: string) => void;
  connected?: (sessionId: string, keepDocument: boolean) => void;
  openKeys?: (sessionId: string) => void;
  windowCommands?: Command[];
  allConnections?: () => void;
  production?: boolean;
  aiInbox?: AiInboxPresentation;
  openAiIntegrations?: () => void;
  openMovement: (mode: MovementMode, sessionId: string, object?: DiagramObjectRef) => void;
  toggleExplorer: () => void;
  setExplorerObject: (workspace: string, object: ExplorerObject | null) => void;
  revealExplorerObject: (selection: ScopedExplorerObject, openRows?: boolean) => void;
} | null>(null);

export function useLocalFileName(name: string) {
  return useContext(WorkspacePresentation)?.target ?? name;
}

export function useExplorerAction(handle: (action: ExplorerAction) => boolean) {
  const presentation = useContext(WorkspacePresentation);
  const issued = useRef<number | null>(null);
  useLayoutEffect(() => {
    const request = presentation?.request;
    if (request && request.serial !== issued.current && (request.available?.() === false || handle(request.action))) {
      issued.current = request.serial;
      presentation.clear();
    }
  });
}

export function useRevealExplorerObject() {
  const presentation = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  const reveal = presentation?.revealExplorerObject;
  return workspace && reveal ? (object: ExplorerObject, openRows?: boolean) => reveal({ workspace, object }, openRows) : undefined;
}

export function useActiveExplorerObject(object: ExplorerObject | null | undefined) {
  const presentation = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  const publish = presentation?.setExplorerObject;
  const identity = object && explorerObjectKey(object);
  useLayoutEffect(() => {
    if (!workspace || !publish || !object) return;
    publish(workspace, object);
    return () => publish(workspace, null);
  }, [workspace, publish, identity]);
}

function tabId(workspace: string, id: string) {
  return "document-" + workspace + "-" + id;
}

export function useDocumentTabId() {
  const presentation = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  return (id: string) => presentation && workspace ? tabId(workspace, id) : id;
}

export function useWorkspaceElements() {
  const workspace = useContext(WorkspaceKey);
  return (id: string) => {
    if (!workspace) return document.getElementById(id);
    return document.getElementById(tabId(workspace, id)) ??
      document.getElementById("workspace-pane-" + workspace)?.querySelector<HTMLElement>('#' + CSS.escape(id)) ?? null;
  };
}

export function useDocumentTabFocus() {
  const element = useWorkspaceElements();
  return (id: string, fallback?: string) => {
    const prior = document.activeElement;
    requestAnimationFrame(() => {
      const focused = document.activeElement;
      if (focused !== prior && (focused !== document.body || (prior?.isConnected && !prior.closest("[hidden], [inert]")))) return;
      const tab = element(id);
      const target = tab?.matches('[role="tab"][aria-selected="true"]') ? tab : !tab && fallback ? element(fallback) : null;
      if (target && !target.closest("[hidden], [inert]") && target.getClientRects().length) target.focus();
    });
  };
}

type TabProps = {
  id?: string;
  role?: string;
  title?: string;
  children?: ReactNode;
  className?: string;
  tabIndex?: number;
  "aria-controls"?: string;
  "aria-describedby"?: string;
  "aria-label"?: string;
  "aria-selected"?: boolean;
  "data-workspace-selection"?: string;
  "data-sql-editor"?: string;
  "data-sql-target"?: string;
  "data-production"?: boolean;
  "data-keep-workspace"?: boolean;
  onClick?: (event: MouseEvent<HTMLButtonElement>) => void;
  onContextMenu?: (event: MouseEvent<HTMLButtonElement>) => void;
  onKeyDown?: (event: KeyboardEvent<HTMLButtonElement>) => void;
};

function documentNodes(nodes: ReactNode): ReactNode[] {
  return Children.toArray(nodes).flatMap(node => isValidElement<TabProps>(node) && node.type === Fragment ? documentNodes(node.props.children) : [node]);
}

// Close buttons must be reachable without being children of the ARIA tablist.
// Two subgrids share the same column widths, even when a title changes or the
// strip scrolls. Reserve an action slot for tabs without a close button too.
function documentParts(node: ReactNode) {
  if (!isValidElement<TabProps>(node) || node.type === "button") return { tab: node, close: null };
  const children = Children.toArray(node.props.children);
  const close = children.find(child => isValidElement<TabProps>(child) && child.type === "button" && child.props.role !== "tab");
  if (!isValidElement<TabProps>(close)) return { tab: node, close: null };
  const content = children.filter(child => child !== close);
  const trigger = content.map(child => isValidElement<{ anchor: ReactNode }>(child) && child.type === ExplorerActionMenu
    ? child.props.anchor : child).find(child => isValidElement<TabProps>(child) && child.props.role === "tab");
  const id = isValidElement<TabProps>(trigger) ? trigger.props.id : undefined;
  return {
    tab: cloneElement(node, {}, content),
    close: id ? cloneElement(close, { "aria-describedby": id }) : close,
  };
}

export function DocumentStrip({ label, children, className = "", host, tools, onKeyDown = navigateTabs }: {
  label: string; children?: ReactNode; className?: string; host?: Ref<HTMLDivElement>; tools?: ReactNode;
  onKeyDown?: typeof navigateTabs;
}) {
  const commands: ReactNode[] = [];
  const documents = documentNodes(children).flatMap(node => {
    if (isValidElement<TabProps>(node) && node.type === "button" && node.props.role !== "tab") {
      commands.push(node);
      return [];
    }
    return [{ ...documentParts(node), key: isValidElement(node) ? node.key : null }];
  });
  return <div className={`editor-tabs ${className}`} role={host ? "navigation" : undefined}
    aria-label={host ? "Open documents" : undefined}>
    <div className="document-strip" ref={host}
      style={documents.length ? {gridTemplateColumns: `repeat(${documents.length}, max-content)`} : undefined}>
      <div role="tablist" aria-label={label} onKeyDown={onKeyDown}>
        {documents.map(({ tab, key }) => <Fragment key={key}>{tab}</Fragment>)}
      </div>
      <div role="group" aria-label="Document actions" className="document-actions">
        {documents.map(({ close, key }) => <div key={key}>{close}</div>)}
      </div>
    </div>
    {commands}
    {tools}
  </div>;
}

export function DocumentSlot({ host, children }: { host: HTMLElement; children: ReactNode }) {
  const [slot] = useState(() => document.createElement("div"));
  const [actions] = useState(() => document.createElement("div"));
  useLayoutEffect(() => {
    const [tabs, buttons] = host.children;
    function size() {
      host.style.gridTemplateColumns = tabs.childElementCount ? `repeat(${tabs.childElementCount}, max-content)` : "";
    }
    slot.className = "window-document-group";
    slot.setAttribute("role", "presentation");
    tabs.appendChild(slot);
    buttons.appendChild(actions);
    size();
    return () => { slot.remove(); actions.remove(); size(); };
  }, [host, slot, actions]);
  const { tab, close } = documentParts(children);
  return <>{createPortal(<div className="window-document-group" onKeyDown={event => navigateTabs(event, host)}>{tab}</div>, slot)}
    {createPortal(close, actions)}</>;
}

export function DocumentTabs({ label, children, onKeyDown = navigateTabs, omit = [], explorerObjects }: {
  label: string; children: ReactNode; onKeyDown?: typeof navigateTabs; omit?: string[];
  explorerObjects?: ReadonlyMap<string, ExplorerObject>;
}) {
  const presentation = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  if (!presentation || !workspace) return <DocumentStrip label={label} onKeyDown={onKeyDown}>{children}</DocumentStrip>;
  if (!presentation.tabHost) return null;
  const target = catalogText(presentation.target).text;
  function render(node: ReactNode): ReactNode {
    if (!isValidElement<TabProps>(node)) return node;
    if (node.type !== "button") return cloneElement(node, {}, Children.map(node.props.children, render));
    const id = node.props.id;
    if (node.props.role !== "tab") {
      return node.props.className?.includes("new-tab") || node.props.className === "new-sql-tab" ? null :
        cloneElement(node, { tabIndex: 0, onClick: event => {
          if (!node.props["data-keep-workspace"]) presentation!.activate();
          node.props.onClick?.(event);
        } });
    }
    const selected = presentation!.active && !!node.props["aria-selected"];
    const object = id ? explorerObjects?.get(id) : undefined;
    const tabLabel = object?.kind === "keys" ? "Keys" : object?.kind === "key" ? "Hash fields · " + explorerObjectName(object)
      : object ? object.label ?? catalogText(object.name).text : undefined;
    const scope = object?.schema && object.schema !== object.database ? catalogText(object.schema).text + " · " + target : target;
    const description = [tabLabel ?? node.props.title ?? node.props["aria-label"], scope].filter(Boolean).join(" · ");
    const tab = cloneElement(node, {
      id: id && tabId(workspace!, id), tabIndex: selected ? 0 : -1, title: description,
      "aria-controls": "workspace-pane-" + workspace, "aria-selected": selected,
      "data-sql-target": node.props["data-sql-editor"] ? target : undefined,
      "data-production": presentation!.production || undefined,
      "data-workspace-selection": node.props["aria-selected"] ? workspace! : undefined,
      "aria-label": object || node.props["aria-label"] ? description : undefined,
      onClick: event => { presentation!.activate(); node.props.onClick?.(event); },
    }, <><span className="window-document-label">{object ? <><Icon name={object.kind === "collection" ? "collection" : object.kind === "keys" || object.kind === "key" ? "keys" : "table"}/>
      <bdi>{tabLabel}</bdi></> : node.props.children}</span>{" "}<small>{scope}</small></>);
    return object ? <ExplorerActionMenu anchor={tab} label={"Actions for " + description} trigger={false} items={[
      { label: "Reveal in Explorer", icon: "side", run: () => presentation!.revealExplorerObject({ workspace: workspace!, object }) },
    ]}/> : tab;
  }
  const host = presentation.tabHost;
  return <>{documentNodes(children).map(node => {
    if (!isValidElement<TabProps>(node)) return null;
    const tab = node.type === "button" ? node : Children.toArray(node.props.children)
      .find(child => isValidElement<TabProps>(child) && child.props.role === "tab");
    if (!isValidElement<TabProps>(tab) || tab.props.role !== "tab" || !tab.props.id || omit.includes(tab.props.id)) return null;
    return <DocumentSlot key={tab.props.id} host={host}>{render(node)}</DocumentSlot>;
  })}</>;
}
