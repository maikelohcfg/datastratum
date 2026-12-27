import { useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import type { Target } from "./native";

const prefix = "datastratum.column-order.v1:";
const changed = "datastratum-column-order-changed";

export function connectedGridSource(target: Target, ...object: string[]) {
  return JSON.stringify([target.engine, target.environmentLaunched ? null : target.connectionId,
    target.host, target.port, target.database, ...object]);
}

type Preferences = { ids: string[]; hidden: string[]; widths: Record<string, number>; compact: boolean; pins: Record<string, boolean> };
const defaults: Preferences = { ids: [], hidden: [], widths: {}, compact: false, pins: {} };
const minWidth = 96, maxWidth = 640;

// Only opaque presentation identifiers are persisted. Neither relation paths nor field names enter storage.
function token(value: string) {
  let a = 2166136261, b = 5381;
  for (let i = 0; i < value.length; i++) {
    a = Math.imul(a ^ value.charCodeAt(i), 16777619);
    b = Math.imul(b, 33) ^ value.charCodeAt(i);
  }
  return (a >>> 0).toString(36) + "." + (b >>> 0).toString(36);
}
export const tablePageSizes = [25, 50, 100, 250, 500, 1000];

export function readTablePageSize(source: string): number {
  try {
    const size = Number(localStorage.getItem("datastratum.grid-page.v1:" + token(source)));
    return tablePageSizes.includes(size) ? size : 100;
  } catch { return 100; }
}

export function rememberTablePageSize(source: string, limit: number) {
  if (!tablePageSizes.includes(limit)) return;
  try { localStorage.setItem("datastratum.grid-page.v1:" + token(source), String(limit)); }
  catch { /* Page size still applies to the active grid. */ }
}

function read(key: string, legacyKey: string): Preferences {
  try {
    const raw = localStorage.getItem(key);
    if (!raw) {
      const old: unknown = JSON.parse(localStorage.getItem(legacyKey) ?? "[]");
      return {...defaults, ids: Array.isArray(old) ? old.filter((id): id is string => typeof id === "string").map(token) : []};
    }
    const p = JSON.parse(raw);
    return {
      ids: Array.isArray(p.ids) ? [...new Set<string>(p.ids.filter((id: unknown) => typeof id === "string"))] : [],
      hidden: Array.isArray(p.hidden) ? p.hidden.filter((id: unknown) => typeof id === "string") : [],
      widths: Object.fromEntries(Object.entries(p.widths ?? {}).filter(([, w]) =>
        typeof w === "number" && Number.isFinite(w) && w >= minWidth && w <= maxWidth)),
      compact: p.compact === true,
      pins: Object.fromEntries(Object.entries(p.pins ?? {}).filter(([, v]) => typeof v === "boolean")),
    } as Preferences;
  } catch { return defaults; }
}

export function useGridColumnOrder(source: string, columns: readonly string[], disabled = false, keys?: readonly number[]) {
  const legacyKey = prefix + source;
  const key = "datastratum.grid-layout.v2:" + token(source);
  const [stored, setStored] = useState(() => ({ key, prefs: read(key, legacyKey) }));
  const [dragOver, setDragOver] = useState<number | null>(null);
  const dragging = useRef<{ key: string; name: string; pointer: number; x: number; y: number } | null>(null);
  const sourceKey = useRef(key);
  const pendingSync = useRef(false);
  const prefs = stored.key === key ? stored.prefs : read(key, legacyKey);
  const names = useMemo(() => columns.map(token), [columns]);
  const positions = new Map(names.map((id, i) => [id, i]));
  const defaultKeys = new Set(keys);
  const activeKeys = new Set(names.flatMap((id, i) => (prefs.pins[id] ?? defaultKeys.has(i)) ? [i] : []));
  const headers = useRef(new Map<number, HTMLElement>());
  const known = new Set(prefs.ids);
  const all = [...prefs.ids.flatMap(id => positions.has(id) ? [positions.get(id)!] : []),
    ...names.flatMap((id, i) => known.has(id) ? [] : [i])];
  const pinned = all.filter(i => activeKeys.has(i));
  const visible = all.filter(i => !activeKeys.has(i) && !prefs.hidden.includes(names[i]));
  const order = [...pinned, ...visible];
  if (!order.length && all.length) order.push(all[0]);
  const [liveWidth, setLiveWidth] = useState<{key: string; column: number; width: number} | null>(null);
  const resize = useRef<{pointer: number; initial: number; x: number} | null>(null);
  function width(i: number) {
    return liveWidth?.key === key && liveWidth.column === i ? liveWidth.width :
      prefs.widths[names[i]] ?? Math.max(128, Math.min(280, columns[i].length * 8 + 58));
  }
  const pinnedOffsets = new Map<number,number>();
  let pinnedWidth = 56;
  for (const i of pinned) { pinnedOffsets.set(i, pinnedWidth); pinnedWidth += width(i); }
  useLayoutEffect(() => {
    // Another window can hide the cell being edited. Keep the current layout
    // until editing ends, then read the latest preferences for this grid.
    if (sourceKey.current !== key || (pendingSync.current && !disabled)) {
      pendingSync.current = false;
      setStored({ key, prefs: read(key, legacyKey) });
    }
    sourceKey.current = key;
    function sync(event: Event) {
      const changedKey = event instanceof StorageEvent ? event.key : (event as CustomEvent<string>).detail;
      if (changedKey !== key && changedKey !== null) return;
      if (disabled) pendingSync.current = true;
      else setStored({ key, prefs: read(key, legacyKey) });
    }
    window.addEventListener("storage", sync);
    window.addEventListener(changed, sync);
    return () => {
      window.removeEventListener("storage", sync);
      window.removeEventListener(changed, sync);
    };
  }, [key, legacyKey, disabled]);

  function update(change: (current: Preferences) => Preferences) {
    if (sourceKey.current !== key || disabled) return;
    const next = change(prefs);
    setStored({key, prefs: next});
    try {
      localStorage.setItem(key, JSON.stringify(next));
      localStorage.removeItem(legacyKey);
      window.dispatchEvent(new CustomEvent(changed, {detail: key}));
    } catch { /* Keep this preference for the open grid when storage is unavailable. */ }
  }
  function move(from: number, to: number) {
    if (disabled || from === to || columns[from] === undefined || columns[to] === undefined ||
      activeKeys.has(from) !== activeKeys.has(to)) return;
    const ids = [...prefs.ids, ...names.filter(id => !known.has(id))];
    const [moved] = ids.splice(ids.indexOf(names[from]), 1);
    ids.splice(ids.indexOf(names[to]) + Number(order.indexOf(from) < order.indexOf(to)), 0, moved);
    update(p => ({...p, ids}));
  }
  function visibility(i: number, show: boolean) {
    if (activeKeys.has(i) || !show && order.length <= 1) return;
    update(p => ({...p, hidden: show ? p.hidden.filter(id => id !== names[i]) : [...new Set([...p.hidden, names[i]])]}));
  }
  function setWidth(i: number, value: number) {
    update(p => ({...p, widths: {...p.widths, [names[i]]: Math.max(minWidth, Math.min(maxWidth, value))}}));
  }
  function fit(i: number) {
    const heading = headers.current.get(i);
    const host = heading?.closest("[data-grid-column-host]");
    const canvas = document.createElement("canvas").getContext("2d");
    let best = Math.max(96, columns[i].length * 8 + 56);
    if (host && canvas && heading) {
      const headingFont = getComputedStyle(heading).font || "12px monospace";
      for (const node of host.querySelectorAll<HTMLElement>('[data-cell$="-' + i + '"]')) {
        const text = (node.querySelector("span")?.textContent ?? "").slice(0, 160);
        const arrow = node.querySelector<HTMLElement>(":scope > .td-fk");
        let extra = 38;
        if (arrow) {
          // The arrow and the cell menu must both fit beside the monospace value.
          const style = getComputedStyle(node);
          canvas.font = style.font || "12px monospace";
          extra = parseFloat(style.paddingInlineStart) + parseFloat(style.paddingInlineEnd) +
            parseFloat(style.borderInlineEndWidth) + parseFloat(style.columnGap) + arrow.offsetWidth;
        } else canvas.font = headingFont;
        best = Math.max(best, Math.ceil(canvas.measureText(text).width + extra));
      }
    }
    setWidth(i, best);
  }
  function resizeHandle(i: number) {
    const clamp = (w: number) => Math.max(minWidth, Math.min(maxWidth, w));
    const commit = (w: number) => setWidth(i, w);
    return {
      role: "separator", tabIndex: -1, "aria-orientation": "vertical" as const,
      "aria-label": "Resize " + columns[i], "aria-valuemin": minWidth, "aria-valuemax": maxWidth,
      "aria-valuenow": width(i), "aria-disabled": disabled, className: "table-column-resize",
      title: "Drag to resize · Double-click to fit",
      onDoubleClick(event: React.MouseEvent<HTMLElement>) { event.stopPropagation(); if (!disabled) fit(i); },
      onKeyDown(event: KeyboardEvent<HTMLElement>) {
        if (disabled || !["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
        event.preventDefault(); event.stopPropagation();
        commit(event.key === "Home" ? minWidth : event.key === "End" ? maxWidth :
          clamp(width(i) + (event.key === "ArrowRight" ? 16 : -16)));
      },
      onPointerDown(event: PointerEvent<HTMLElement>) {
        if (disabled || event.button !== 0) return;
        event.preventDefault(); event.stopPropagation();
        resize.current = {pointer: event.pointerId, x: event.clientX, initial: width(i)};
        event.currentTarget.setPointerCapture(event.pointerId);
      },
      onPointerMove(event: PointerEvent<HTMLElement>) {
        const drag = resize.current;
        if (drag?.pointer === event.pointerId) setLiveWidth({key, column: i, width: clamp(drag.initial + event.clientX - drag.x)});
      },
      onPointerUp(event: PointerEvent<HTMLElement>) {
        const drag = resize.current;
        if (drag?.pointer !== event.pointerId) return;
        commit(clamp(drag.initial + event.clientX - drag.x));
        resize.current = null; setLiveWidth(null);
      },
      onLostPointerCapture() { resize.current = null; setLiveWidth(null); },
    };
  }
  function overColumn(event: PointerEvent<HTMLElement>) {
    const target = document.elementFromPoint(event.clientX, event.clientY)?.closest<HTMLElement>("[data-grid-column]");
    return target && target.closest("[data-grid-column-host]") === event.currentTarget.closest("[data-grid-column-host]")
      ? Number(target.dataset.gridColumn) : null;
  }
  function clearDrag() {
    dragging.current = null;
    setDragOver(null);
  }
  function header(column: number) {
    return {
      ref: (node: HTMLElement | null) => { if (node) headers.current.set(column, node); else headers.current.delete(column); },
      "data-grid-column": column,
      "data-grid-reorder": !disabled && order.length > 1 || undefined,
      "data-grid-drag-over": dragOver === column || undefined,
      onPointerDown(event: PointerEvent<HTMLElement>) {
        if (disabled || order.length < 2 || event.button !== 0 || !event.isPrimary ||
          (event.target instanceof Element && event.target.closest("button"))) return;
        dragging.current = { key, name: names[column], pointer: event.pointerId, x: event.clientX, y: event.clientY };
        event.currentTarget.setPointerCapture(event.pointerId);
      },
      onPointerMove(event: PointerEvent<HTMLElement>) {
        const drag = dragging.current;
        if (disabled || drag?.key !== key || drag.pointer !== event.pointerId ||
          Math.hypot(event.clientX - drag.x, event.clientY - drag.y) < 5) return;
        const target = overColumn(event);
        setDragOver(target !== column ? target : null);
      },
      onPointerUp(event: PointerEvent<HTMLElement>) {
        const drag = dragging.current;
        if (drag?.pointer !== event.pointerId) return;
        const from = positions.get(drag.name), target = overColumn(event);
        if (!disabled && drag.key === key && from !== undefined && target !== null &&
          Math.hypot(event.clientX - drag.x, event.clientY - drag.y) >= 5) move(from, target);
        clearDrag();
      },
      onPointerCancel: clearDrag,
      onLostPointerCapture: clearDrag,
    };
  }
  function keydown(event: KeyboardEvent, column: number) {
    if (disabled || !event.altKey || event.shiftKey || event.ctrlKey || event.metaKey) return;
    const direction = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
    if (!direction) return;
    event.preventDefault();
    move(column, order[order.indexOf(column) + direction]);
  }
  function actions(column: number) {
    const index = order.indexOf(column);
    return [
      ...(keys ? [{ label: activeKeys.has(column) ? "Unpin column" : "Pin column", disabled, run: () =>
        update(p => ({...p, pins: {...p.pins, [names[column]]: !activeKeys.has(column)}})) },
      { label: "Fit column width", disabled, run: () => fit(column) },
      { label: "Increase column width", disabled: disabled || width(column) >= maxWidth, run: () => setWidth(column, width(column) + 24) },
      { label: "Decrease column width", disabled: disabled || width(column) <= minWidth, run: () => setWidth(column, width(column) - 24) }] : []),
      { label: "Move column left", disabled: disabled || index <= 0 || activeKeys.has(column) !== activeKeys.has(order[index - 1]), run: () => move(column, order[index - 1]) },
      { label: "Move column right", disabled: disabled || index === order.length - 1 || activeKeys.has(column) !== activeKeys.has(order[index + 1]), run: () => move(column, order[index + 1]) },
      { label: "Reset column order", disabled: disabled || !prefs.ids.length, run: () => update(p => ({...p, ids: []})) },
    ];
  }
  return { order, actions, header, keydown, width, left: (i: number) => pinnedOffsets.get(i), pinnedWidth, resizeHandle,
    visibility, disabled, compact: prefs.compact, setCompact: (compact: boolean) => update(p => ({...p, compact})),
    reset: () => update(() => defaults) };
}

export type GridColumnOrder = ReturnType<typeof useGridColumnOrder>;

export function nextGridCell(order: readonly number[], rows: number, point: { row: number; column: number },
  direction?: "forward" | "backward" | "down", wrap = false) {
  if (direction === "down") return { ...point, row: Math.min(rows - 1, point.row + 1) };
  const width = order.length;
  const index = order.indexOf(point.column);
  const step = direction === "forward" ? 1 : direction === "backward" ? -1 : 0;
  if (index < 0 || !step) return point;
  if (!wrap) return { ...point, column: order[Math.max(0, Math.min(width - 1, index + step))] };
  const next = Math.max(0, Math.min(rows * width - 1, point.row * width + index + step));
  return { row: Math.floor(next / width), column: order[next % width] };
}
