import { useLayoutEffect, useRef } from "react";

export function useFilePickerFocus(pending: boolean) {
  const picker = useRef<HTMLButtonElement>(null);
  const destination = useRef<HTMLButtonElement | null>(null);

  // Restore focus when React enables the controls. Waiting for a later frame
  // can interrupt someone who has already moved to another control.
  useLayoutEffect(() => {
    const target = destination.current;
    if (pending || !target) return;
    destination.current = null;
    if (document.activeElement === document.body || document.activeElement === picker.current) {
      (target.disabled ? picker.current : target)?.focus();
    }
  });

  function restoreFocus(target = picker.current) {
    destination.current = target;
  }
  return { picker, restoreFocus };
}
