import { Children, cloneElement, createContext, Fragment, isValidElement, useContext, useLayoutEffect, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { ObjectSummary } from "../../../packages/contracts/src/index";
import { navigateTabs } from "./layout";
import { WorkspaceKey } from "./native";
import { catalogText } from "./catalog-identifier";

export type ExplorerAction =
  | { kind: "query" }
  | { kind: "object"; schema: string; object: ObjectSummary }
  | { kind: "mysql-object"; after: string | null; name: string; search: string }
  | { kind: "duck-data"; tableId: string | null }
  | { kind: "schema"; schema: string }
  | { kind: "new-table"; schema: string }
  | { kind: "collection"; name: string }
  | { kind: "receipt" | "catalog" | "diagram" | "database" | "administration" | "keys" | "analytics" | "portable" | "snapshots" | "plugins" | "schedules" | "clients" | "activity" | "history" | "drafts" };

type Request = { serial: number; action: ExplorerAction };
export const WorkspacePresentation = createContext<{
  tabHost: HTMLElement | null;
  active: boolean;
  activate: () => void;
  target: string;
  request: Request | undefined;
  clear: () => void;
  dismiss: () => void;
  explorerOpen: boolean;
  toggleExplorer: () => void;
} | null>(null);

export function useExplorerAction(handle: (action: ExplorerAction) => boolean) {
  const presentation = useContext(WorkspacePresentation);
  const issued = useRef<number | null>(null);
  useLayoutEffect(() => {
    const request = presentation?.request;
    if (request && request.serial !== issued.current && handle(request.action)) {
      issued.current = request.serial;
      presentation.clear();
    }
  });
}

function tabId(workspace: string, id: string) {
  return "document-" + workspace + "-" + id;
}

export function useWorkspaceElements() {
  const workspace = useContext(WorkspaceKey);
  return (id: string) => {
    if (!workspace) return document.getElementById(id);
    return document.getElementById(tabId(workspace, id)) ??
      document.getElementById("workspace-pane-" + workspace)?.querySelector<HTMLElement>('#' + CSS.escape(id)) ?? null;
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
  "aria-label"?: string;
  "aria-selected"?: boolean;
  "data-workspace-selection"?: string;
  "data-keep-workspace"?: boolean;
  onClick?: (event: MouseEvent<HTMLButtonElement>) => void;
};

function documentNodes(nodes: ReactNode): ReactNode[] {
  return Children.toArray(nodes).flatMap(node => isValidElement<TabProps>(node) && node.type === Fragment ? documentNodes(node.props.children) : [node]);
}

function DocumentSlot({ host, children }: { host: HTMLElement; children: ReactNode }) {
  const [slot] = useState(() => document.createElement("div"));
  useLayoutEffect(() => {
    slot.className = "window-document-group";
    slot.setAttribute("role", "presentation");
    host.appendChild(slot);
    return () => slot.remove();
  }, [host, slot]);
  return createPortal(<div className="window-document-group" onKeyDown={event => navigateTabs(event, host)}>{children}</div>, slot);
}

export function DocumentTabs({ label, children, onKeyDown = navigateTabs, omit = [] }: {
  label: string; children: ReactNode; onKeyDown?: typeof navigateTabs; omit?: string[];
}) {
  const presentation = useContext(WorkspacePresentation);
  const workspace = useContext(WorkspaceKey);
  if (!presentation || !workspace) return <div className="editor-tabs" role="tablist" aria-label={label} onKeyDown={onKeyDown}>{children}</div>;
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
    const description = [node.props.title ?? node.props["aria-label"], target].filter(Boolean).join(" · ");
    return cloneElement(node, {
      id: id && tabId(workspace!, id), tabIndex: selected ? 0 : -1, title: description,
      "aria-controls": "workspace-pane-" + workspace, "aria-selected": selected,
      "data-workspace-selection": node.props["aria-selected"] ? workspace! : undefined,
      "aria-label": node.props["aria-label"] ? description : undefined,
      onClick: event => { presentation!.activate(); node.props.onClick?.(event); },
    }, <><span className="window-document-label">{node.props.children}</span><small>{target}</small></>);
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
