import { useId, type ComponentPropsWithoutRef, type ReactNode } from "react";
import { Icon } from "./icons";

// Keep the visible action name and its explanation separate for voice control.
// The button's hit area still covers the whole row, including the explanation.
export function DescribedChoice({ icon, className, children, description, trailingIcon, textClassName, ...button }:
  ComponentPropsWithoutRef<"button"> & { icon: ReactNode; description: string; trailingIcon?: ReactNode; textClassName?: string }) {
  const id = useId();
  return <div className={`described-choice ${className}`}>
    {icon}
    <span className={textClassName}>
      <button type="button" {...button} aria-describedby={id}><strong>{children}</strong></button>
      <small id={id}>{description}</small>
    </span>
    {trailingIcon ?? <Icon name="chevron"/>}
  </div>;
}
