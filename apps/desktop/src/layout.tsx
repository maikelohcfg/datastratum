import { useEffect, useLayoutEffect, useRef, useState } from "react";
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

export type Command = { label: string; run: () => void; shortcut?: string };

export function CommandPalette({ commands, dismiss }: { commands: Command[]; dismiss: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const [query, setQuery] = useState("");
  const items = commands.filter(command => command.label.toLowerCase().includes(query.trim().toLowerCase()));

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
    if (event.key === "Enter" && event.target === input.current && items.length) {
      event.preventDefault(); run(items[0]); return;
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
    <dialog ref={dialog} className="command-palette" aria-label="Command palette" onKeyDown={onKey}
      onCancel={event => { event.preventDefault(); dismiss(); }}
      onClick={event => { if (event.target === event.currentTarget) dismiss(); }}>
      <div className="palette-content">
        <label className="palette-search"><Icon name="search" /><input ref={input} value={query}
          onChange={event => setQuery(event.target.value)} aria-label="Search commands" placeholder="Search commands" /><kbd>Esc</kbd></label>
        <ul className="palette-list" ref={list}>
          {items.map(command => <li key={command.label}><button onClick={() => run(command)}>
            {command.label}{command.shortcut && <kbd>{command.shortcut}</kbd>}
          </button></li>)}
          {!items.length && <li className="list-empty"><span role="status">No matching commands.</span></li>}
        </ul>
      </div>
    </dialog>
  );
}
