import { useEffect, useRef, useState, type KeyboardEvent, type PointerEvent } from "react";
import type { Target } from "./native";

const prefix = "datastratum.column-order.v1:";
const changed = "datastratum-column-order-changed";

export function connectedGridSource(target: Target, ...object: string[]) {
  return JSON.stringify([target.engine, target.environmentLaunched ? null : target.connectionId,
    target.host, target.port, target.database, ...object]);
}

function read(key: string): string[] {
  try {
    const value: unknown = JSON.parse(localStorage.getItem(key) ?? "[]");
    if (Array.isArray(value) && value.every(item => typeof item === "string")) return [...new Set(value)];
  } catch { /* The current grid still works with storage unavailable. */ }
  return [];
}

export function useGridColumnOrder(source: string, columns: readonly string[], disabled = false) {
  const key = prefix + source;
  const [stored, setStored] = useState(() => ({ key, ids: read(key) }));
  const [dragOver, setDragOver] = useState<number | null>(null);
  const dragging = useRef<{ key: string; name: string; pointer: number; x: number; y: number } | null>(null);
  const sourceKey = useRef(key);
  const preferred = stored.key === key ? stored.ids : read(key);
  const positions = new Map(columns.map((name, index) => [name, index]));
  const known = new Set(preferred);
  const order = [...preferred.flatMap(name => {
    const index = positions.get(name);
    return index === undefined ? [] : [index];
  }), ...columns.flatMap((name, index) => known.has(name) ? [] : [index])];
  useEffect(() => {
    sourceKey.current = key;
    function sync(event: Event) {
      const changedKey = event instanceof StorageEvent ? event.key : (event as CustomEvent<string>).detail;
      if (changedKey === key || changedKey === null) setStored({ key, ids: read(key) });
    }
    window.addEventListener("storage", sync);
    window.addEventListener(changed, sync);
    return () => {
      window.removeEventListener("storage", sync);
      window.removeEventListener(changed, sync);
    };
  }, [key]);

  function save(ids: string[]) {
    if (sourceKey.current !== key || disabled) return;
    setStored({ key, ids });
    try {
      if (ids.length) localStorage.setItem(key, JSON.stringify(ids));
      else localStorage.removeItem(key);
      window.dispatchEvent(new CustomEvent(changed, { detail: key }));
    } catch { /* Keep the order for this open grid. */ }
  }
  function move(from: number, to: number) {
    if (disabled || from === to || columns[from] === undefined || columns[to] === undefined) return;
    const ids = [...preferred, ...columns.filter(name => !known.has(name))];
    const [moved] = ids.splice(ids.indexOf(columns[from]), 1);
    const after = order.indexOf(from) < order.indexOf(to);
    ids.splice(ids.indexOf(columns[to]) + Number(after), 0, moved);
    save(ids);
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
      "data-grid-column": column,
      "data-grid-reorder": !disabled && order.length > 1 || undefined,
      "data-grid-drag-over": dragOver === column || undefined,
      onPointerDown(event: PointerEvent<HTMLElement>) {
        if (disabled || order.length < 2 || event.button !== 0 || !event.isPrimary ||
          (event.target instanceof Element && event.target.closest("button"))) return;
        dragging.current = { key, name: columns[column], pointer: event.pointerId, x: event.clientX, y: event.clientY };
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
      { label: "Move column left", disabled: disabled || index <= 0, run: () => move(column, order[index - 1]) },
      { label: "Move column right", disabled: disabled || index === order.length - 1, run: () => move(column, order[index + 1]) },
      { label: "Reset column order", disabled: disabled || !preferred.length, run: () => save([]) },
    ];
  }
  return { order, actions, header, keydown };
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
