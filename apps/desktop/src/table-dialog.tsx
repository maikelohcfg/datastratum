import type { GuideTopic } from "./context-help";
import { useLayoutEffect, useRef, type ReactNode } from "react";
import { Icon } from "./icons";

export function TableDialog({
  title,
  subtitle,
  children,
  footer,
  close,
  compact = false,
  className = "",
  guide,
}: {
  title: string;
  subtitle?: string;
  children: ReactNode;
  footer: ReactNode;
  close: () => void;
  compact?: boolean;
  className?: string;
  guide?: GuideTopic;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const previous = document.activeElement,
      node = ref.current!;
    node.showModal();
    node.querySelector<HTMLElement>("[data-dialog-autofocus]")?.focus({ preventScroll: true });
    return () => {
      node.close();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus({ preventScroll: true });
    };
  }, []);
  return (
    <dialog
      ref={ref}
      data-guide={guide}
      aria-label={title}
      className={["td-dialog", compact ? "td-compact" : "", className].filter(Boolean).join(" ")}
      onCancel={e => {
        e.preventDefault();
        close();
      }}
    >
      <header>
        <div>
          <h2>{title}</h2>
          {subtitle && <p>{subtitle}</p>}
        </div>
        <button className="td-icon" aria-label="Close dialog" onClick={close}>
          <Icon name="close" />
        </button>
      </header>
      <div className="td-dialog-content">{children}</div>
      <footer>{footer}</footer>
    </dialog>
  );
}
