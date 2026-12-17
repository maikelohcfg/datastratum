import { cloneElement, useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type ReactElement } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "./icons";

export type ExplorerMenuItem = { label: string; icon: IconName; run: () => void; disabledReason?: string };

type Anchor = {
  "aria-keyshortcuts"?: string;
  onContextMenu?: (event: MouseEvent<HTMLButtonElement>) => void;
  onKeyDown?: (event: KeyboardEvent<HTMLButtonElement>) => void;
};

export function ExplorerActionMenu({ anchor, label, items, trigger = true }: {
  anchor: ReactElement<Anchor>; label: string; items: ExplorerMenuItem[]; trigger?: boolean;
}) {
  const [point, setPoint] = useState<{ x: number; y: number } | null>(null);
  const menu = useRef<HTMLDivElement>(null);
  const focusReturn = useRef<HTMLButtonElement | null>(null);
  function dismiss(restore = true) {
    setPoint(null);
    if (restore) focusReturn.current?.focus({ preventScroll: true });
  }
  function show(button: HTMLButtonElement, position?: { x: number; y: number }) {
    const rect = button.getBoundingClientRect();
    focusReturn.current = button;
    setPoint(position ?? { x: rect.left, y: rect.bottom });
  }
  useLayoutEffect(() => {
    const node = menu.current;
    if (!node || !point) return;
    const rect = node.getBoundingClientRect();
    node.style.left = Math.max(4, Math.min(point.x, innerWidth - rect.width - 4)) + "px";
    node.style.top = Math.max(4, Math.min(point.y, innerHeight - rect.height - 4)) + "px";
    node.querySelector("button")?.focus({ preventScroll: true });
    const outside = (event: PointerEvent) => {
      if (event.target instanceof Node && !node.contains(event.target) && event.target !== focusReturn.current) dismiss(false);
    };
    const resize = () => dismiss(false);
    document.addEventListener("pointerdown", outside);
    window.addEventListener("resize", resize);
    return () => { document.removeEventListener("pointerdown", outside); window.removeEventListener("resize", resize); };
  }, [point]);
  if (!items.length) return anchor;
  return <>{cloneElement(anchor, {
    "aria-keyshortcuts": "Shift+F10",
    onContextMenu: event => {
      anchor.props.onContextMenu?.(event);
      if (event.defaultPrevented) return;
      event.preventDefault();
      show(event.currentTarget, event.clientX || event.clientY ? { x: event.clientX, y: event.clientY } : undefined);
    },
    onKeyDown: event => {
      anchor.props.onKeyDown?.(event);
      if (event.defaultPrevented || !(event.key === "ContextMenu" || event.key === "F10" && event.shiftKey)) return;
      event.preventDefault();
      show(event.currentTarget);
    },
  })}
    {trigger && <button type="button" className="icon-button explorer-row-menu-trigger" tabIndex={-1} aria-label={label} title={label}
      aria-haspopup="menu" aria-expanded={!!point} onClick={event => point ? dismiss() : show(event.currentTarget)}>⋯</button>}
    {point && createPortal(<div ref={menu} className="explorer-menu explorer-context-menu" role="menu" aria-label={label}
      onKeyDown={event => {
        const options = Array.from(event.currentTarget.querySelectorAll("button"));
        const selected = options.indexOf(document.activeElement as HTMLButtonElement);
        if (event.key === "Escape" || event.key === "Tab") {
          if (event.key === "Escape") event.preventDefault();
          dismiss();
        } else if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
          event.preventDefault();
          const next = event.key === "Home" ? 0 : event.key === "End" ? options.length - 1
            : (selected + (event.key === "ArrowDown" ? 1 : -1) + options.length) % options.length;
          options[next]?.focus();
        } else return;
        event.stopPropagation();
      }}>
      {items.map(item => <button key={item.label} type="button" role="menuitem" tabIndex={-1}
        aria-disabled={item.disabledReason ? true : undefined}
        onClick={() => { if (!item.disabledReason) { dismiss(); item.run(); } }}>
        <Icon name={item.icon}/><span>{item.label}{item.disabledReason && <small className="explorer-menu-reason">{item.disabledReason}</small>}</span></button>)}
    </div>, document.body)}
  </>;
}

export function copyExplorerName(name: string, notice: (text: string) => void) {
  void (async () => {
    try { await navigator.clipboard.writeText(name); notice("Qualified name copied."); }
    catch { notice("Couldn’t copy the qualified name."); }
  })();
}
