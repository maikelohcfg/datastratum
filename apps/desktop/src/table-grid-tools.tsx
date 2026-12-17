import { useId, useState } from "react";
import type { GridColumnOrder } from "./grid-column-order";
import { TableDialog } from "./table-forms";
import "./table-column-chooser.css";
import "./table-data-controls.css";

export function GridHeaderName({name, width}: {name: string; width: number}) {
  const room = Math.max(5, Math.floor((width - 54) / 8));
  const chars = Array.from(name);
  const suffix = Math.ceil(room * 0.58);
  const display = chars.length <= room ? name : chars.slice(0, room - suffix - 1).join("") + "…" + chars.slice(-suffix).join("");
  return <bdi className="table-column-name" title={name} aria-label={name}>{display}</bdi>;
}

export function TableGridTools({columns, layout, active, jump}: {
  columns: readonly string[]; layout: GridColumnOrder; active: boolean; jump: (column: number) => void;
}) {
  const [text, setText] = useState("");
  const [search, setSearch] = useState("");
  const [settings, setSettings] = useState(false);
  const [notice, setNotice] = useState("");
  const list = useId();
  function find() {
    const term = text.trim().toLowerCase();
    const exact = columns.indexOf(text);
    const matches = columns.flatMap((c, i) => c.toLowerCase().includes(term) ? [i] : []);
    const col = exact >= 0 ? exact : matches.length === 1 ? matches[0] : -1;
    if (!term || col < 0) {
      setNotice(matches.length && term ? matches.length + " matching columns. Type more of the name." : "Choose a loaded column name.");
      return;
    }
    if (!layout.order.includes(col)) layout.visibility(col, true);
    setNotice(""); jump(col);
  }
  return <div className="table-grid-toolbar">
    <form onSubmit={event => { event.preventDefault(); find(); }}>
      <label>Jump to column <input type="search" list={list} disabled={!active || layout.disabled} value={text}
        placeholder="Name or part of a name" onChange={event => { setText(event.target.value); setNotice(""); }}/></label>
      <datalist id={list}>{columns.map((name,i) => <option key={i} value={name}/>)}</datalist>
      <button type="submit" className="mc-button" disabled={!active || layout.disabled || !text.trim()}>Go</button>
    </form>
    <button className="mc-button" disabled={!active || layout.disabled} onClick={() => {setSearch("");setSettings(true);}}>Grid layout…</button>
    {notice && <small role="status">{notice}</small>}
    {settings && active && <TableDialog title="Grid layout" close={() => setSettings(false)} compact className="td-column-chooser"
      footer={<button className="mc-button" onClick={() => setSettings(false)}>Done</button>}>
      <label className="td-column-search">Find loaded columns
        <input type="search" value={search} onChange={event => setSearch(event.target.value)}/></label>
      <fieldset className="td-column-options" aria-label="Shown columns">{columns.map((name, i) => {
        if (!name.toLowerCase().includes(search.toLowerCase())) return null;
        const visible = layout.order.includes(i), pinned = layout.left(i) !== undefined;
        return <label key={i}><input type="checkbox" checked={visible} disabled={layout.disabled || pinned || visible && layout.order.length <= 1}
          onChange={event => layout.visibility(i, event.target.checked)}/><bdi>{name}</bdi>{pinned && <small>Pinned</small>}</label>;
      })}</fieldset>
      <small>Hiding a column preserves its filters and sort order.</small>
      <label>Row density <select value={layout.compact ? "compact" : "standard"} disabled={layout.disabled}
        onChange={event => layout.setCompact(event.target.value === "compact")}>
        <option value="standard">Standard</option><option value="compact">Compact</option>
      </select></label>
      <button className="mc-button" disabled={layout.disabled} onClick={layout.reset}>Reset grid layout</button>
    </TableDialog>}
  </div>;
}
