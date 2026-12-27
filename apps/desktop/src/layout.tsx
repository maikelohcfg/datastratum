import type { GuideTopic } from "./context-help";
import { useExplorerMatches } from "./explorer-search";
import { searchCommands, type Command } from "./command-search";
export type { Command } from "./command-search";
import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { KeyboardEvent, PointerEvent, RefObject } from "react";
import { Icon } from "./icons";

type Layout = { sideOpen: boolean; resultsOpen: boolean; sideWidth: number | null; resultsHeight: number | null };
const initialLayout: Layout = { sideOpen: true, resultsOpen: true, sideWidth: null, resultsHeight: null };
const layoutKey = "datastratum.workbench.layout.v1";

const validSize = (value: unknown) => typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
export const clamp = (size: number, min: number, max: number) => Math.max(min, Math.min(max, Math.round(size)));

function readLayout(): Layout {
  try {
    const previous = JSON.parse(localStorage.getItem(layoutKey) ?? "null");
    if (!previous || typeof previous !== "object") return initialLayout;
    return {
      sideOpen: typeof previous.sideOpen === "boolean" ? previous.sideOpen : true,
      resultsOpen: typeof previous.resultsOpen === "boolean" ? previous.resultsOpen : true,
      sideWidth: validSize(previous.sideWidth),
      resultsHeight: validSize(previous.resultsHeight),
    };
  } catch {
    return initialLayout;
  }
}

export function useLayout() {
  const [layout, setLayout] = useState(readLayout);
  useEffect(() => {
    try { localStorage.setItem(layoutKey, JSON.stringify(layout)); } catch { /* Storage may be unavailable. */ }
  }, [layout]);
  return [layout, setLayout] as const;
}

export function usePaneSize(ref: RefObject<HTMLDivElement | null>) {
  const [size, setSize] = useState({ width: window.innerWidth, height: Math.max(0, window.innerHeight - 177) });
  useLayoutEffect(() => {
    const element = ref.current;
    if (!element) return;
    function measure() {
      const next = { width: window.innerWidth, height: Math.round(element!.getBoundingClientRect().height) };
      setSize(previous => previous.width === next.width && previous.height === next.height ? previous : next);
    }
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    window.addEventListener("resize", measure);
    return () => { observer.disconnect(); window.removeEventListener("resize", measure); };
  }, [ref]);
  return size;
}

type SplitterProps = {
  side: boolean; min: number; max: number; value: number; controls?: string; label?: string; onResize: (value: number) => void;
};

export function Splitter({ side, min, max, value, onResize, controls, label }: SplitterProps) {
  const drag = useRef<{ id: number; start: number; size: number } | null>(null);
  const apply = (next: number) => onResize(clamp(next, min, max));
  function onMove(event: PointerEvent<HTMLDivElement>) {
    if (!drag.current || drag.current.id !== event.pointerId) return;
    const delta = side ? event.clientX - drag.current.start : drag.current.start - event.clientY;
    apply(drag.current.size + delta);
  }
  function onKey(event: KeyboardEvent<HTMLDivElement>) {
    const increase = side ? "ArrowRight" : "ArrowUp";
    const decrease = side ? "ArrowLeft" : "ArrowDown";
    if (![increase, decrease, "Home", "End"].includes(event.key)) return;
    event.preventDefault();
    if (event.key === "Home") apply(min);
    else if (event.key === "End") apply(max);
    else apply(value + (event.key === increase ? 16 : -16));
  }
  const name = label ?? (side ? "Side panel width" : "Results panel height");
  return (
    <div className={`splitter ${side ? "side-splitter" : "results-splitter"}`} role="separator" tabIndex={0}
      aria-label={name} aria-controls={controls ?? (side ? "side-panel" : "results-panel")}
      aria-orientation={side ? "vertical" : "horizontal"} aria-valuemin={min} aria-valuemax={max}
      aria-valuenow={value} aria-valuetext={`${value} pixels`} title={`${name} · drag or use the arrow keys`}
      onKeyDown={onKey} onPointerMove={onMove}
      onPointerDown={event => {
        if (event.button !== 0 || !event.isPrimary) return;
        drag.current = { id: event.pointerId, start: side ? event.clientX : event.clientY, size: value };
        event.currentTarget.setPointerCapture(event.pointerId);
      }}
      onPointerUp={() => { drag.current = null; }} onPointerCancel={() => { drag.current = null; }}
      onLostPointerCapture={() => { drag.current = null; }} />
  );
}

export function navigateTabs(event: KeyboardEvent<HTMLDivElement>, root: HTMLElement = event.currentTarget) {
  const keys = ["ArrowLeft", "ArrowRight", "Home", "End"];
  if (!keys.includes(event.key)) return;
  const tabs = Array.from(root.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
  const index = tabs.indexOf(event.target as HTMLButtonElement);
  if (index < 0) return;
  event.preventDefault();
  const next = event.key === "Home" ? 0 : event.key === "End" ? tabs.length - 1
    : (index + (event.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length;
  tabs[next].focus();
  tabs[next].click();
}

export function CommandPalette({ commands, dismiss, title, search = "Search commands", placeholder, dataOnly, fallback, guide = "navigation" }: {
  guide?: GuideTopic;
  commands: Command[];
  dismiss: () => void;
  title?: string;
  search?: string;
  placeholder?: string;
  dataOnly?: boolean;
  fallback?: Command;
}) {
  const id = useId();
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const [query, setQuery] = useState("");
  const { matches, more } = useExplorerMatches(query, dataOnly ? "data" : title ? null : "commands");
  const ranked = searchCommands(commands, query);
  const items = [...ranked.items, ...matches];
  const primary = !more && !!query.trim() && (matches.length ? items.length === 1 : ranked.primary);
  const showGroups = !query.trim() && !!title;
  const message = !items.length ? "No matching commands." : primary ? "Enter opens " + items[0].label : items.length === 1 ? "Choose an action"
    : matches.length && query.trim() ? items.length + " results · Keep typing to narrow" : "Choose from " + items.length + " results";

  useLayoutEffect(() => {
    const previous = document.activeElement;
    const panel = dialog.current!;
    panel.showModal();
    input.current?.focus();
    return () => {
      panel.close();
      if (previous instanceof HTMLElement && previous.isConnected && previous.getClientRects().length) previous.focus();
      else document.getElementById("open-commands")?.focus();
    };
  }, []);

  function run(command: Command) { dismiss(); command.run(); }
  function onKey(event: KeyboardEvent<HTMLDialogElement>) {
    if (event.nativeEvent.isComposing) return;
    // The first Enter may just focus a result. Holding it is not consent.
    if (event.key === "Enter" && event.repeat) { event.preventDefault(); return; }
    if (event.key === "Enter" && event.target === input.current) {
      event.preventDefault();
      if (!items.length) return;
      if (primary) run(items[0]);
      else if (!matches.length) list.current?.querySelector("button")?.focus();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const buttons = Array.from(list.current?.querySelectorAll("button") ?? []);
    if (!buttons.length) return;
    event.preventDefault();
    const index = buttons.indexOf(event.target as HTMLButtonElement);
    const next = index < 0 ? (event.key === "ArrowDown" ? 0 : buttons.length - 1)
      : (index + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
    buttons[next].focus();
  }
  return (
    <dialog data-guide={guide} ref={dialog} className="command-palette" aria-label={title ?? "Command palette"} onKeyDown={onKey}
      onCancel={event => { event.preventDefault(); dismiss(); }}
      onClick={event => { if (event.target === event.currentTarget) dismiss(); }}>
      <div className="palette-content">
        {title && <h2>{title}</h2>}
        <div className="palette-search"><Icon name="search"/><input ref={input} value={query} maxLength={160}
          onChange={event => { setQuery(event.target.value); if (list.current) list.current.scrollTop = 0; }}
          aria-label={search} placeholder={placeholder ?? "Find a command or loaded object…"} autoComplete="off"/>
          <button type="button" className="icon-button" aria-label="Close search" title="Close (Esc)" onClick={dismiss}><Icon name="close"/></button>
        </div>
        {dataOnly && <p className="palette-scope">Searches objects loaded in Explorer. Expand a database there to include its objects.</p>}
        <ul className="palette-list" ref={list}>
          {items.map((command, i) => <li key={command.identity ?? command.label}>
            {matches.length > 0 && i === ranked.items.length && <h3>{more ? "First 50 matches · Narrow your search" : "Loaded in Explorer"}</h3>}
            {showGroups && command.group && command.group !== items[i - 1]?.group && <h3>{command.group}</h3>}
            <button type="button" aria-label={command.label} aria-describedby={command.detail ? id + "-" + i : undefined}
              data-primary={i === 0 && primary} onClick={() => run(command)}>
              <span className="palette-label"><bdi>{command.label}</bdi>
                {command.detail && <small id={id + "-" + i}>{command.detail}</small>}
              </span>
              {command.production && <span className="palette-production" aria-hidden="true">Production</span>}
              {command.shortcut && <kbd>{command.shortcut}</kbd>}
              {i === 0 && primary && <kbd aria-hidden="true">Enter</kbd>}
            </button>
          </li>)}
          {!items.length && <li className="list-empty"><span role="status">{dataOnly
            ? query ? "No matches in the loaded objects." : "No objects loaded yet."
            : title ? "No matches. Try a shorter search." : message + " Try a shorter search."}</span>
            {fallback && <button type="button" className="text-action" onClick={() => run(fallback)}>{fallback.label}</button>}
          </li>}
        </ul>
        <div className="palette-foot"><span role="status">{items.length ? message : ""}</span><span>↑ ↓ Choose · Esc Close</span></div>
      </div>
    </dialog>
  );
}
