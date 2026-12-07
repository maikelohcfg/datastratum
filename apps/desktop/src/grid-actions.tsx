import { useLayoutEffect, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { createPortal } from "react-dom";
import "./grid-actions.css";

export type GridAction = { label: string; run: () => void; disabled?: boolean };
type TriggerEvent = KeyboardEvent<HTMLElement> | MouseEvent<HTMLElement>;
type Anchor = { element: HTMLElement; x: number; y: number };

export function isMenuKey(event: KeyboardEvent) {
  return event.key === "ContextMenu" || event.key === "F10" && event.shiftKey;
}

export function GridMore({ label, open, disabled, className = "", tabIndex }: {
  label: string; open: (event: MouseEvent<HTMLButtonElement>) => void; disabled?: boolean;
  className?: string; tabIndex?: number;
}) {
  return <button type="button" className={"grid-more " + className} aria-label={label} title={label}
    aria-haspopup="menu" tabIndex={tabIndex} disabled={disabled} onClick={open}>
    <span aria-hidden="true">…</span>
  </button>;
}

export function useGridActions<T>(enabled: boolean, revision: unknown) {
  const [menu, setMenu] = useState<{ target: T; anchor: Anchor; revision: unknown } | null>(null);
  const [notice, setNotice] = useState("");
  const current = enabled && menu?.revision === revision ? menu : null;
  useLayoutEffect(() => { setMenu(null); setNotice(""); }, [enabled, revision]);

  function open(event: TriggerEvent, target: T) {
    if (!enabled) return;
    event.preventDefault();
    event.stopPropagation();
    const clicked = event.currentTarget;
    const cell = clicked.closest<HTMLElement>(".grid-cell-actions");
    const cellOrigin = cell?.hasAttribute("tabindex") ? cell : cell?.querySelector<HTMLElement>("button:not(.grid-more)");
    const origin = event.type === "keydown" && event.target instanceof HTMLElement
      ? event.target : cellOrigin ?? clicked.querySelector<HTMLElement>(".grid-more") ?? clicked;
    const rect = clicked.getBoundingClientRect();
    const pointer = event.type === "contextmenu" && "clientX" in event && (event.clientX || event.clientY);
    setMenu({ target, revision, anchor: { element: origin, x: pointer ? event.clientX : rect.left, y: pointer ? event.clientY : rect.bottom } });
  }

  async function copy(value: string) {
    setNotice("");
    try {
      await navigator.clipboard.writeText(value);
    } catch {
      const scratch = document.createElement("textarea");
      scratch.value = value;
      scratch.setAttribute("readonly", "");
      scratch.style.cssText = "position:fixed;opacity:0;pointer-events:none";
      const active = document.activeElement;
      document.body.append(scratch);
      scratch.select();
      try {
        if (!document.execCommand("copy")) throw new Error("Clipboard unavailable");
      } catch {
        setNotice("The clipboard is unavailable. Open the value inspector to select the text.");
      } finally {
        scratch.remove();
        if (active instanceof HTMLElement && active.isConnected) active.focus({ preventScroll: true });
      }
    }
  }

  function render(items: (target: T) => GridAction[], label: (target: T) => string) {
    return <>{current && <ActionMenu anchor={current.anchor} label={label(current.target)}
      actions={items(current.target)} close={() => setMenu(null)}/>}
      {notice && <p role="status" className="grid-action-status">{notice}</p>}</>;
  }
  return { open, render, copy };
}

function ActionMenu({ anchor, label, actions, close }: {
  anchor: Anchor; label: string; actions: GridAction[]; close: () => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  function dismiss(restore = false) {
    close();
    if (restore && anchor.element.isConnected) anchor.element.focus({ preventScroll: true });
  }
  useLayoutEffect(() => {
    const menu = root.current!;
    menu.style.left = Math.max(8, Math.min(anchor.x, window.innerWidth - menu.offsetWidth - 8)) + "px";
    menu.style.top = Math.max(8, Math.min(anchor.y, window.innerHeight - menu.offsetHeight - 8)) + "px";
    const first = menu.querySelector<HTMLButtonElement>("button:enabled");
    (first ?? menu).focus({ preventScroll: true });
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !menu.contains(event.target)) dismiss();
    }
    const blur = () => dismiss();
    document.addEventListener("pointerdown", outside, true);
    window.addEventListener("blur", blur);
    window.addEventListener("resize", blur);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      window.removeEventListener("blur", blur);
      window.removeEventListener("resize", blur);
    };
  }, [anchor]);
  return createPortal(<div role="menu" aria-label={label} ref={root} tabIndex={-1} className="grid-action-menu"
    onContextMenu={event => event.preventDefault()} onKeyDown={event => {
      if (event.key === "Tab") { dismiss(true); return; }
      if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); dismiss(true); return; }
      if (!["ArrowUp", "ArrowDown", "Home", "End"].includes(event.key)) return;
      event.preventDefault();
      event.stopPropagation();
      const buttons = [...event.currentTarget.querySelectorAll<HTMLButtonElement>("button:enabled")];
      const current = buttons.indexOf(document.activeElement as HTMLButtonElement);
      const next = event.key === "Home" ? 0 : event.key === "End" ? buttons.length - 1
        : (current + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) % buttons.length;
      buttons[next]?.focus();
    }}>
    {actions.map(action => <button key={action.label} role="menuitem" type="button" tabIndex={-1}
      disabled={action.disabled} onClick={() => { dismiss(true); action.run(); }}>{action.label}</button>)}
  </div>, document.body);
}
