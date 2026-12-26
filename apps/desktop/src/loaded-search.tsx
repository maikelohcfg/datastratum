import { useId } from "react";
import { Icon } from "./icons";
import "./loaded-search.css";

// Match only the labels already displayed. Never retrieve SQL, credentials or grant details during search.
export function matchesLoaded(text: string, query: string) {
  const label = text.toLowerCase();
  return query.toLowerCase().trim().split(/\s+/).every(word => label.includes(word));
}

export function LoadedSearch({ label, placeholder, value, count, total, disabled, change, choose }: {
  label: string; placeholder: string; value: string; count: number; total: number; disabled: boolean;
  change: (query: string) => void; choose?: () => void;
}) {
  const status = useId();
  return <div className="loaded-search">
    <div>
      <Icon name="search"/>
      <input type="search" aria-label={label} placeholder={placeholder} aria-describedby={status}
        autoComplete="off" spellCheck={false} value={value} disabled={disabled}
        onChange={event => change(event.currentTarget.value)}
        onKeyDown={event => {
          if (event.nativeEvent.isComposing || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
          if (event.key === "Escape" && value) {
            event.preventDefault();
            event.stopPropagation();
            change("");
          } else if (event.key === "Enter" && choose && count === 1) {
            event.preventDefault();
            choose();
          }
        }}/>
    </div>
    <span role="status" id={status}>{value.trim() && (count ? count + " of " + total + " loaded" : "No matches in " + total + " loaded")}</span>
  </div>;
}
