import { useEffect, useId, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import type { GridQueryColumn } from "./grid-query-form";
import { Icon } from "./icons";

export function GridQueryColumnPicker({ label, columns, value, change, autoFocus }: {
  label: string;
  columns: readonly GridQueryColumn[];
  value: number;
  change: (column: GridQueryColumn) => void;
  autoFocus?: boolean;
}) {
  const id = useId();
  const trigger = useRef<HTMLButtonElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const searchInput = useRef<HTMLInputElement>(null);
  const activeOption = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [active, setActive] = useState(0);
  const needle = search.trim().toLowerCase();
  const matches = columns.filter(column => [column.name, column.nativeType].some(text => text.toLowerCase().includes(needle)));
  const selected = columns.find(column => column.number === value);

  useLayoutEffect(() => { if (open) searchInput.current?.focus(); }, [open]);
  useLayoutEffect(() => { activeOption.current?.scrollIntoView({ block: "nearest" }); }, [active, open, needle]);
  useEffect(() => {
    if (!open) return;
    function outside(event: Event) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    }
    document.addEventListener("click", outside);
    document.addEventListener("keyup", outsideOnTab);
    function outsideOnTab(event: globalThis.KeyboardEvent) {
      if (event.key === "Tab") outside(event);
    }
    return () => {
      document.removeEventListener("click", outside);
      document.removeEventListener("keyup", outsideOnTab);
    };
  }, [open]);

  function close(focus: boolean) {
    setOpen(false);
    if (focus) trigger.current?.focus();
  }
  function choose(column: GridQueryColumn) {
    change(column);
    close(true);
  }
  function navigate(event: KeyboardEvent) {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
    } else if ((event.key === "ArrowDown" || event.key === "ArrowUp") && matches.length) {
      event.preventDefault();
      setActive(index => Math.min(matches.length - 1, Math.max(0, index + (event.key === "ArrowDown" ? 1 : -1))));
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (matches[active]) choose(matches[active]);
    }
  }
  return <div className="grid-query-column" ref={root}>
    <button type="button" ref={trigger} data-dialog-autofocus={autoFocus || undefined} className="grid-query-column-trigger" aria-label={label}
      aria-haspopup="listbox" aria-expanded={open} aria-controls={open ? id : undefined} onClick={() => {
        if (open) { close(true); return; }
        setSearch("");
        setActive(Math.max(0, columns.findIndex(column => column.number === value)));
        setOpen(true);
      }}>
      <span><bdi>{selected?.name ?? "Choose a column"}</bdi>{selected && <small>{selected.nativeType}</small>}</span>
      <Icon name="chevron"/>
    </button>
    {open && <div className="grid-query-column-popup">
      <input ref={searchInput} value={search} role="combobox" aria-label={"Search " + label.toLowerCase()}
        aria-autocomplete="list" aria-expanded="true" aria-controls={id}
        aria-activedescendant={matches[active] ? id + "-" + matches[active].number : undefined}
        placeholder="Search columns…" spellCheck={false} autoComplete="off"
        onChange={event => { setSearch(event.target.value); setActive(0); }} onKeyDown={navigate}/>
      <div id={id} role="listbox" aria-label={label + " choices"} className="grid-query-column-options">
        {matches.map((column, index) => <div id={id + "-" + column.number} key={column.number}
          ref={index === active ? activeOption : null} role="option" aria-selected={column.number === value}
          data-active={index === active} className="grid-query-column-option"
          onMouseDown={event => event.preventDefault()} onClick={() => choose(column)}>
          <bdi>{column.name}</bdi><small>{column.nativeType}</small>
        </div>)}
      </div>
      {!matches.length && <p role="status">No matching columns.</p>}
    </div>}
  </div>;
}
