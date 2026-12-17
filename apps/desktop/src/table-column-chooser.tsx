import { useState } from "react";
import type { TableQuery } from "../../../packages/contracts/src/index";
import { accessibleIdentifier } from "./catalog-identifier";
import { TableDialog } from "./table-forms";
import "./table-column-chooser.css";

type Props = {
  options: string[];
  current: string[];
  required: string[];
  limit: number;
  busy: boolean;
  problem: string;
  close: () => void;
  apply: (columns: string[]) => void;
};

export function projectedTableQuery(query: TableQuery, previous: string[], selected: string[]) {
  const positions = new Map(selected.map((column, index) => [column, index]));
  function retain<T extends {column: number}>(items: T[]): T[] {
    return items.flatMap(item => {
      const column = positions.get(previous[item.column]);
      return column === undefined ? [] : [{...item, column}];
    });
  }
  return {...query, filters: retain(query.filters), order: retain(query.order)};
}

export function TableColumnChooser({options, current, required, limit, busy, problem, close, apply}: Props) {
  const [selected, setSelected] = useState(() => new Set(current));
  const [search, setSearch] = useState("");
  const mandatory = new Set(required);
  const term = search.trim().toLowerCase();
  const matching = options.filter(name => name.toLowerCase().includes(term));
  const unchanged = selected.size === current.length && current.every(name => selected.has(name));

  function toggle(name: string) {
    const next = new Set(selected);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    setSelected(next);
  }

  function reset() {
    const next = new Set(required);
    for (const name of options) {
      if (next.size >= limit) break;
      next.add(name);
    }
    setSelected(next);
  }

  return <TableDialog title="Choose columns" compact className="td-column-chooser" close={close} footer={<>
    <button type="button" className="mc-button" disabled={busy} onClick={close}>Cancel</button>
    <button type="button" className="mc-button primary" disabled={busy || unchanged || !selected.size || selected.size > limit}
      onClick={() => apply(options.filter(name => selected.has(name)))}>Apply columns</button>
  </>}>
    <label className="td-column-search">Search columns
      <input type="search" value={search} onChange={event => setSearch(event.target.value)} />
    </label>
    <div className="td-column-actions">
      <span role="status">{selected.size} selected · {limit} maximum</span>
      <button type="button" className="text-action" disabled={busy || selected.size === mandatory.size}
        onClick={() => setSelected(new Set(required))}>Clear selection</button>
      <button type="button" className="text-action" disabled={busy} onClick={reset}>{options.length > limit ? "Select first " + limit : "Select all"}</button>
    </div>
    <fieldset className="td-column-options" aria-label="Visible columns" disabled={busy}>
      {matching.length === 0 && <p>No matching columns.</p>}
      {matching.map(name => <label key={name}>
        <input type="checkbox" aria-label={accessibleIdentifier(name) ?? name} checked={selected.has(name)}
          disabled={mandatory.has(name) || !selected.has(name) && selected.size >= limit} onChange={() => toggle(name)} />
        <bdi>{name}</bdi>{mandatory.has(name) && <small>Primary key</small>}
      </label>)}
    </fieldset>
    <small>This changes the columns loaded from the database. Removing a column clears its filters and sort order. To hide a loaded column, use Grid layout.</small>
    {problem && <p role="alert">{problem}</p>}
  </TableDialog>;
}
