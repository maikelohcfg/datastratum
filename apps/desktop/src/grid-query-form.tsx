import { useEffect, useState } from "react";
import type { FilterOperator, TableFilter, TableQuery, Value } from "../../../packages/contracts/src/index";
import { type GridAction } from "./grid-actions";
import { GridValueInput, gridValueKind, type GridValueKind } from "./grid-edit-controls";
import { Icon } from "./icons";
import { TableDialog } from "./table-forms";
import { postgresInput, textLabel } from "./table-values";

export type GridQueryColumn = {
  number: number;
  name: string;
  nativeType: string;
  comparable: boolean;
  kind?: GridValueKind;
  options?: readonly string[];
  contains?: boolean;
  between?: boolean;
};

type FilterDraft = { column: number; operator: FilterOperator | "between"; text: string; upper?: string; source?: TableFilter[] };
type Intent = { mode: "filter" | "sort"; column?: number; index?: number; value?: Value };
const operators: Record<FilterDraft["operator"], string> = {
  eq: "Equals",
  ne: "Does not equal",
  lt: "Less than",
  le: "At most",
  gt: "Greater than",
  ge: "At least",
  is_null: "Is SQL NULL",
  is_not_null: "Is not SQL NULL",
  contains: "Contains",
  between: "Between",
};
const symbols: Partial<Record<FilterDraft["operator"], string>> = {
  eq: "=", ne: "≠", lt: "<", le: "≤", gt: ">", ge: "≥",
};
const nullOperator = (operator: FilterDraft["operator"]) => operator === "is_null" || operator === "is_not_null";
const formatDefault = (value: Value) => postgresInput(value) ?? "";
const parseDefault = (column: GridQueryColumn, text: string): Value | null => {
  const kind = column.kind ?? gridValueKind(column.nativeType);
  if (kind === "integer" && !/^[+-]?\d+$/.test(text.trim())) return null;
  if (kind === "decimal" && !/^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?Infinity|NaN)$/i.test(text.trim())) return null;
  if (kind === "boolean" && text !== "true" && text !== "false") return null;
  if (kind === "enum" && !column.options?.includes(text)) return null;
  return { kind: "text", value: text };
};

function filterDrafts(query: TableQuery, columns: readonly GridQueryColumn[], format: (value: Value) => string) {
  const drafts: FilterDraft[] = [];
  for (const filter of query.filters) {
    const previous = drafts.at(-1);
    const text = filter.value === null ? "" : format(filter.value);
    if (previous?.column === filter.column && previous.operator === "ge" && filter.operator === "le" &&
        columns.find(column => column.number === filter.column)?.between) {
      previous.operator = "between";
      previous.upper = text;
      previous.source!.push(filter);
    } else drafts.push({ column: filter.column, operator: filter.operator, text, source: [filter] });
  }
  return drafts;
}

export function defaultGridFilter(column: GridQueryColumn, instance?: Value, format = formatDefault): FilterDraft {
  return {
    column: column.number,
    operator: instance?.kind === "null" || !column.comparable ? "is_null" : "eq",
    text: instance && instance.kind !== "null" ? format(instance) : "",
  };
}

export function GridQueryChip({ label, description, edit, remove, disabled }: {
  label: string; description: string; edit: () => void; remove: () => void; disabled?: boolean;
}) {
  return <span className="grid-query-chip">
    <button type="button" disabled={disabled} aria-label={"Edit " + description} title={label} onClick={edit}><bdi>{label}</bdi></button>
    <button type="button" disabled={disabled} aria-label={"Remove " + description} title={"Remove " + description} onClick={remove}><Icon name="close"/></button>
  </span>;
}

type Options = {
  columns: readonly GridQueryColumn[];
  keyColumns: readonly number[];
  query: TableQuery | null | undefined;
  submit: (q: TableQuery) => void;
  active: boolean;
  disabled?: boolean;
  maxFilters?: number;
  parseValue?: (column: GridQueryColumn, text: string) => Value | null;
  formatValue?: (value: Value) => string;
};

export function useGridQuery({columns, keyColumns, query, submit, active, disabled, maxFilters = 32,
  parseValue = parseDefault, formatValue = formatDefault}: Options) {
  const [intent, setIntent] = useState<Intent | null>(null);
  useEffect(() => { if (!active) setIntent(null); }, [active]);
  const locked = !!disabled || !active || !query;
  const filters = query ? filterDrafts(query, columns, formatValue) : [];
  const sort = query?.order ?? [];
  function start(next: Intent) {
    if (!locked) setIntent(next);
  }
  function apply(next: TableQuery) {
    if (locked) return;
    setIntent(null);
    submit(next);
  }
  function filterCell(column: number, value: Value | null | undefined): GridAction[] {
    const field = columns.find(item => item.number === column);
    if (!field || !value || value.kind === "native_binary" || value.kind !== "null" && !field.comparable) return [];
    return [{ label: value.kind === "null" ? "Filter by SQL NULL…" : "Filter by this value…",
      disabled: locked || query!.filters.length >= maxFilters, run: () => start({ mode: "filter", column, value }) }];
  }
  function columnActions(column: number): GridAction[] {
    const field = columns.find(item => item.number === column);
    if (!field || !query) return [];
    const index = sort.findIndex(item => item.column === column);
    const filterIndex = filters.findIndex(item => item.column === column);
    const hasSort = index >= 0;
    const order = (descending: boolean) => {
      const next = [...sort];
      if (hasSort) next[index] = { ...next[index], descending };
      else next.push({ column, descending, nullsFirst: false });
      apply({ ...query, order: next });
    };
    return [
      { label: "Filter this column…", disabled: locked || query.filters.length >= maxFilters,
        run: () => start({ mode: "filter", column }) },
      ...(filterIndex >= 0 ? [{ label: "Edit column filter…", disabled: locked,
        run: () => start({ mode: "filter", index: filterIndex }) }] : []),
      ...(field.comparable ? [
        { label: "Sort ascending", disabled: locked || !hasSort && sort.length >= 8, run: () => order(false) },
        { label: "Sort descending", disabled: locked || !hasSort && sort.length >= 8, run: () => order(true) },
        ...(hasSort ? [{ label: "Remove column sort", disabled: locked,
          run: () => apply({ ...query, order: sort.filter((_, i) => i !== index) }) }] : []),
      ] : []),
    ];
  }
  const chips = query && (filters.length > 0 || sort.length > 0) ? <div role="group" aria-label="Active filters and sorts" className="grid-query-chips">
    {filters.map((filter, index) => {
      const name = columns.find(column => column.number === filter.column)?.name ?? "Column " + filter.column;
      const comparison = symbols[filter.operator] ?? operators[filter.operator].toLowerCase();
      const value = nullOperator(filter.operator) ? "" : " " + textLabel(filter.text) +
        (filter.operator === "between" ? " and " + textLabel(filter.upper ?? "") : "");
      const summary = name + " " + comparison + value;
      return <GridQueryChip key={"filter-" + index} label={summary} description={"filter " + summary} disabled={locked}
        edit={() => start({ mode: "filter", index })}
        remove={() => apply({ ...query, filters: filters.flatMap((item, i) => i === index ? [] : item.source!) })}/>;
    })}
    {sort.map((item, index) => {
      const name = columns.find(column => column.number === item.column)?.name ?? "Column " + item.column;
      return <GridQueryChip key={"sort-" + item.column} label={(index + 1) + " " + name + (item.descending ? " ↓" : " ↑") + (item.nullsFirst ? " · NULL first" : "")}
        description={"sort " + (index + 1) + " " + name + (item.descending ? " descending" : " ascending")} disabled={locked}
        edit={() => start({ mode: "sort", index })}
        remove={() => apply({ ...query, order: sort.filter((_, i) => i !== index) })}/>;
    })}
  </div> : null;
  return {
    open: (mode: Intent["mode"]) => start({ mode }),
    query: query ?? undefined, columnActions, filterCell, chips,
    dialog: active && query && intent ? <GridQueryForm intent={intent} columns={columns} keyColumns={keyColumns}
      query={query} submit={apply} close={() => setIntent(null)} maxFilters={maxFilters} parseValue={parseValue} formatValue={formatValue}/> : null,
  };
}

export type GridQueryControls = ReturnType<typeof useGridQuery>;

export function BestEffortPaging() {
  return <span title="Rows may repeat or be skipped when sort values tie or data changes.">Best-effort paging</span>;
}

export function GridColumnState({ query, number }: { query?: TableQuery; number: number }) {
  const order = query?.order.findIndex(item => item.column === number) ?? -1;
  const count = query?.filters.filter(item => item.column === number).length ?? 0;
  if (!count && order < 0) return null;
  const descending = order >= 0 && !!query?.order[order].descending;
  return <span className="grid-column-state">
    {!!count && <span role="img" aria-label={count + (count === 1 ? " filter" : " filters")}><Icon name="sliders"/></span>}
    {order >= 0 && <span className="grid-column-sort" role="img" aria-label={"Sort priority " + (order + 1) + (descending ? " descending" : " ascending")}>
      {descending ? "↓" : "↑"}{order + 1}</span>}
  </span>;
}

export function gridAriaSort(query: TableQuery | undefined, column: number) {
  if (query?.order[0]?.column === column) return query.order[0].descending ? "descending" : "ascending";
}

function GridQueryForm({ intent, columns, keyColumns, query, submit, close, maxFilters, parseValue, formatValue }: {
  intent: Intent; columns: readonly GridQueryColumn[]; keyColumns: readonly number[]; query: TableQuery;
  submit: (q: TableQuery) => void; close: () => void; maxFilters: number;
  parseValue: (column: GridQueryColumn, text: string) => Value | null;
  formatValue: (value: Value) => string;
}) {
  const original = filterDrafts(query, columns, formatValue);
  const specific = intent.mode === "filter" && (intent.column !== undefined || intent.index !== undefined);
  const focusedColumn = columns.find(column => column.number === (intent.column ?? original[intent.index ?? -1]?.column));
  const [filters, setFilters] = useState(() => {
    if (intent.mode !== "filter" || !specific) return original;
    if (intent.index !== undefined) return [original[intent.index]];
    return focusedColumn ? [defaultGridFilter(focusedColumn, intent.value, formatValue)] : [];
  });
  const [sort, setSort] = useState(query.order);
  const [message, setMessage] = useState("");
  const compatible = columns.filter(column => column.comparable);
  const other = specific ? original.filter((_, index) => index !== intent.index) : [];
  const count = (items: FilterDraft[]) => items.reduce((total, filter) => total + (filter.operator === "between" ? 2 : 1), 0);

  function changeFilter(index: number, patch: Partial<FilterDraft>) {
    setMessage("");
    setFilters(old => old.map((filter, i) => i === index ? { ...filter, ...patch, source: undefined } : filter));
  }

  function apply() {
    if (intent.mode === "sort") {
      if (new Set(sort.map(item => item.column)).size !== sort.length) {
        setMessage("Choose each sort column once.");
        return;
      }
      submit({ ...query, order: sort });
      return;
    }
    const next = specific ? [...other] : [...filters];
    if (specific) next.splice(intent.index ?? next.length, 0, ...filters);
    if (count(next) > maxFilters) {
      setMessage("Use up to " + maxFilters + " filter conditions. Each range uses two conditions.");
      return;
    }
    const parsed: TableFilter[] = [];
    for (const filter of next) {
      if (filter.source) { parsed.push(...filter.source); continue; }
      const column = columns.find(item => item.number === filter.column);
      if (!column) { setMessage("Choose a column for each filter."); return; }
      const isNull = nullOperator(filter.operator);
      const value = isNull ? null : parseValue(column, filter.text);
      if (!isNull && value === null) {
        setMessage("Enter a valid " + column.nativeType + " value for " + column.name + ".");
        return;
      }
      if (filter.operator === "between") {
        const upper = parseValue(column, filter.upper ?? "");
        if (upper === null || filter.text === "" || !filter.upper) {
          setMessage("Enter both bounds for " + column.name + ".");
          return;
        }
        parsed.push({ column: filter.column, operator: "ge", value }, { column: filter.column, operator: "le", value: upper });
      } else parsed.push({ column: filter.column, operator: filter.operator, value });
    }
    submit({ ...query, filters: parsed });
  }

  function updateSort(index: number, patch: Partial<TableQuery["order"][number]>) {
    setMessage("");
    setSort(sort.map((item, i) => i === index ? { ...item, ...patch } : item));
  }

  function moveSort(index: number, offset: number) {
    const next = [...sort];
    const [moved] = next.splice(index, 1);
    next.splice(index + offset, 0, moved);
    setSort(next);
  }

  const title = intent.mode === "sort" ? "Sort rows" : specific && focusedColumn ? "Filter " + focusedColumn.name : "Filter rows";
  return <TableDialog compact className="grid-query-dialog" title={title}
    subtitle={intent.mode === "filter" ? "Rows must match all active conditions."
      : "Sorts apply in priority order. The pager adds reliable key columns when available."}
    close={close} footer={<>
      <button onClick={close}>Cancel</button>
      <button className="td-primary" onClick={apply}>{intent.mode === "filter" ? "Apply filter" : "Apply sort"}</button>
    </>}>
    {intent.mode === "filter" ? <>
      {!filters.length && <p className="td-help">All rows are included.</p>}
      {specific && focusedColumn && <p className="grid-condition-type">{focusedColumn.nativeType}</p>}
      {filters.map((filter, index) => {
        const column = columns.find(item => item.number === filter.column);
        const id = index + 1;
        return <div className="td-condition" key={index}>
          {!specific && <label>Column<select aria-label={"Filter column " + id} value={filter.column} onChange={event => {
            const selected = columns.find(item => item.number === Number(event.target.value));
            if (selected) changeFilter(index, { ...defaultGridFilter(selected), upper: undefined });
          }}>
            {columns.map(item => <option key={item.number} value={item.number}>{item.name} · {item.nativeType}</option>)}
          </select></label>}
          <label>Comparison<select aria-label={"Filter operator " + id} value={filter.operator}
            onChange={event => changeFilter(index, { operator: event.target.value as FilterDraft["operator"] })}>
            {Object.entries(operators).filter(([op]) => op === "contains" ? column?.contains : op === "between" ? column?.between
              : column?.comparable || nullOperator(op as FilterDraft["operator"]))
              .map(([op, label]) => <option key={op} value={op}>{label}</option>)}
          </select></label>
          {!nullOperator(filter.operator) && column && <label className="grid-condition-value">
            {filter.operator === "between" ? "Lower bound" : "Value"} · {column.nativeType}
            <GridValueInput label={"Filter value " + id} nativeType={column.nativeType} kind={column.kind}
              options={column.options} value={filter.text} onChange={text => changeFilter(index, { text })}/>
          </label>}
          {filter.operator === "between" && column && <label className="grid-condition-value">Upper bound · {column.nativeType}
            <GridValueInput label={"Filter upper bound " + id} nativeType={column.nativeType} kind={column.kind}
              options={column.options} value={filter.upper ?? ""} onChange={upper => changeFilter(index, { upper })}/>
          </label>}
          {!specific && <div className="td-condition-actions"><button aria-label={"Remove filter " + id}
            onClick={() => setFilters(filters.filter((_, i) => i !== index))}><Icon name="close"/></button></div>}
        </div>;
      })}
      {!specific && <button disabled={!columns.length || count(filters) >= maxFilters}
        onClick={() => setFilters([...filters, defaultGridFilter(columns[0])])}>Add filter</button>}
    </> : <>
      {!sort.length && <p className="td-help">{keyColumns.length ? "Using the table’s reliable key order." : "The current sample has no reliable key."}</p>}
      {sort.map((item, index) => <div className="td-condition" key={item.column + "-" + index}>
        <label>{"Priority " + (index + 1)}<select aria-label={"Sort column " + (index + 1)} value={item.column}
          autoFocus={intent.index === index} onChange={event => updateSort(index, { column: Number(event.target.value) })}>
          {compatible.map(column => <option key={column.number} value={column.number}
            disabled={column.number !== item.column && sort.some(other => other.column === column.number)}>{column.name}</option>)}
        </select></label>
        <label>Direction<select aria-label={"Sort direction " + (index + 1)} value={item.descending ? "desc" : "asc"}
          onChange={event => updateSort(index, { descending: event.target.value === "desc" })}>
          <option value="asc">Ascending</option><option value="desc">Descending</option>
        </select></label>
        <label>NULL placement<select aria-label={"Null placement " + (index + 1)} value={item.nullsFirst ? "first" : "last"}
          onChange={event => updateSort(index, { nullsFirst: event.target.value === "first" })}>
          <option value="last">NULL last</option><option value="first">NULL first</option>
        </select></label>
        <div className="td-condition-actions">
          <button aria-label={"Raise sort priority " + (index + 1)} title="Raise priority" disabled={index === 0} onClick={() => moveSort(index, -1)}>↑</button>
          <button aria-label={"Lower sort priority " + (index + 1)} title="Lower priority" disabled={index === sort.length - 1} onClick={() => moveSort(index, 1)}>↓</button>
          <button aria-label={"Remove sort " + (index + 1)} onClick={() => setSort(sort.filter((_, i) => i !== index))}><Icon name="close"/></button>
        </div>
      </div>)}
      <button disabled={sort.length >= 8 || sort.length >= compatible.length} onClick={() => {
        const first = compatible.find(column => !sort.some(item => item.column === column.number));
        if (first) setSort([...sort, { column: first.number, descending: false, nullsFirst: false }]);
      }}>Add sort column</button>
    </>}
    {message && <p role="alert" className="td-form-error">{message}</p>}
  </TableDialog>;
}
