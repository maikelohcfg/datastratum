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

export function TableGridTools({columns, layout, active, jump, findInDocument}: {
  findInDocument?: { limit: number; find: (name: string) => void };
  columns: readonly string[]; layout: GridColumnOrder; active: boolean; jump: (column: number) => void;
}) {
  const [text, setText] = useState("");
  const [search, setSearch] = useState("");
  const [settings, setSettings] = useState(false);
  const [notice, setNotice] = useState("");
  const list = useId();
  const term = search.trim().toLowerCase();
  const matches = columns.flatMap((name, index) => name.toLowerCase().includes(term) ? [index] : []);
  const exactColumn = findInDocument && term ? columns.indexOf(search) : -1;
  const offerSearch = !!findInDocument && !!term && exactColumn < 0;
  function goTo(col: number) {
    if (!active || layout.disabled) return;
    if (!layout.order.includes(col)) layout.visibility(col, true);
    setText(columns[col]);
    setNotice("");
    setSettings(false);
    jump(col);
  }
  function searchDocument() {
    if (!findInDocument || layout.disabled || !active || !term) return;
    setSettings(false);
    setNotice("");
    setText(search);
    findInDocument.find(search);
  }
  function find() {
    const term = text.trim().toLowerCase();
    const exact = columns.indexOf(text);
    const matches = columns.flatMap((c, i) => c.toLowerCase().includes(term) ? [i] : []);
    // A single partial match on another document can mask an exact BSON
    // field outside this row's preview. Let the operator choose the target.
    const col = exact >= 0 ? exact : !findInDocument && matches.length === 1 ? matches[0] : -1;
    if (term && col < 0 && matches.length) {
      setSearch(text);
      setSettings(true);
      return;
    }
    if (term && col < 0 && findInDocument && active && !layout.disabled) {
      setNotice("");
      findInDocument.find(text);
      return;
    }
    if (!term || col < 0) {
      setNotice("No matching loaded column.");
      return;
    }
    goTo(col);
  }
  return <div className="table-grid-toolbar">
    <form onSubmit={event => { event.preventDefault(); find(); }}>
      <label>Jump to column <input type="search" list={list} disabled={!active || layout.disabled} value={text}
        placeholder="Name…" title={findInDocument ? "Find a loaded column or search the selected document" : "Enter a full or partial column name"} onChange={event => { setText(event.target.value); setNotice(""); }}/></label>
      <datalist id={list}>{columns.map((name,i) => <option key={i} value={name}/>)}</datalist>
      <button type="submit" className="mc-button" disabled={!active || layout.disabled || !text.trim()}>Go</button>
    </form>
    <button className="mc-button" disabled={!active || layout.disabled} onClick={() => {setSearch("");setSettings(true);}}>Grid layout…</button>
    {notice && <small role="status">{notice}</small>}
    {settings && active && <TableDialog title="Grid layout" close={() => setSettings(false)} compact className="td-column-chooser td-grid-settings"
      footer={<button className="mc-button" onClick={() => setSettings(false)}>Done</button>}>
      <label className="td-column-search">Find loaded columns
        <input type="search" data-dialog-autofocus value={search} onChange={event => setSearch(event.target.value)}
          onKeyDown={event => {
            if (event.key !== "Enter" || event.nativeEvent.isComposing) return;
            if (offerSearch) {
              event.preventDefault();
              // The Enter that opened this dialog may still be held down.
              if (!event.repeat) searchDocument();
            } else if (exactColumn >= 0 || matches.length === 1) {
              event.preventDefault();
              goTo(exactColumn >= 0 ? exactColumn : matches[0]);
            }
          }}/></label>
      <div className="td-column-actions">
        <span role="status">{layout.order.length} of {columns.length} shown{term && " · " + matches.length + " matching"}</span>
        <small>Hiding columns keeps filters and sort order.</small>
      </div>
      <fieldset className="td-column-options" aria-label="Shown columns">
        {offerSearch ? <div className="td-document-search">
          <p>{matches.length
            ? "Press Enter to search this document, or jump to a similar column below."
            : "The grid previews up to " + findInDocument.limit + " columns. Other fields may be in the selected document."}</p>
          <button type="button" className="mc-button" disabled={layout.disabled} onClick={searchDocument}>Search selected document</button>
        </div> : !matches.length && <p>No matching loaded columns.</p>}
        {matches.map(i => {
          const name = columns[i], visible = layout.order.includes(i), pinned = layout.left(i) !== undefined;
          return <div className="td-grid-option" key={i}>
            <label><input type="checkbox" checked={visible} disabled={layout.disabled || pinned || visible && layout.order.length <= 1}
              onChange={event => layout.visibility(i, event.target.checked)}/><bdi>{name}</bdi></label>
            {pinned && <small>Pinned</small>}
            <button type="button" disabled={layout.disabled} aria-label={"Jump to " + name} onClick={() => goTo(i)}>
              {visible ? "Jump" : "Show and jump"}</button>
          </div>;
        })}
      </fieldset>
      <label>Row density <select value={layout.compact ? "compact" : "standard"} disabled={layout.disabled}
        onChange={event => layout.setCompact(event.target.value === "compact")}>
        <option value="standard">Standard</option><option value="compact">Compact</option>
      </select></label>
      <button className="mc-button" disabled={layout.disabled} onClick={layout.reset}>Reset grid layout</button>
    </TableDialog>}
  </div>;
}
