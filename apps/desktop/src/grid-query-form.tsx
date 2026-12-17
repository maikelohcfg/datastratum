import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import type { FilterOperator, TableFilter, TableQuery, Value } from "../../../packages/contracts/src/index";
import { type GridAction } from "./grid-actions";
import { GridValueInput, gridValueKind, type GridValueKind } from "./grid-edit-controls";
import { GridQueryColumnPicker } from "./grid-query-column";
import { Icon } from "./icons";
import { TableDialog } from "./table-forms";
import { postgresInput, textLabel } from "./table-values";
import "./table-query-forms.css";
import "./grid-query.css";

export type GridQueryColumn = {
  number: number;
  name: string;
  nativeType: string;
  comparable: boolean;
  nullable?: boolean;
  equality?: boolean;
  kind?: GridValueKind;
  options?: readonly string[];
  contains?: boolean;
  between?: boolean;
  dateTimeSeparator?: "T" | " ";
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
const columnKind = (column: GridQueryColumn) => column.kind ?? gridValueKind(column.nativeType);
function supportsOperator(column: GridQueryColumn, operator: FilterDraft["operator"]) {
  if (nullOperator(operator)) return column.nullable !== false || (!(column.equality ?? column.comparable) && !column.contains);
  if (operator === "contains") return !!column.contains;
  if (operator === "eq" || operator === "ne") return column.equality ?? column.comparable;
  const kind = columnKind(column);
  if (kind === "boolean" || kind === "enum") return false;
  return column.comparable && (operator !== "between" || !!column.between);
}
function rangeIsInverted(kind: GridValueKind, lower: string, upper: string) {
  if (kind === "date" && [lower, upper].every(value => /^\d{4}-\d{2}-\d{2}$/.test(value))) return lower > upper;
  if (kind !== "integer" && kind !== "decimal") return false;
  const parts = /^([+-]?)(\d*)(?:\.(\d+))?$/;
  const first = parts.exec(lower.trim()), last = parts.exec(upper.trim());
  if (!first || !last) return false;
  const unpack = (value: RegExpExecArray) => {
    const whole = value[2].replace(/^0+/, ""), fraction = (value[3] ?? "").replace(/0+$/, "");
    return { whole, fraction, negative: value[1] === "-" && (whole.length > 0 || fraction.length > 0) };
  };
  const left = unpack(first), right = unpack(last);
  if (left.negative !== right.negative) return right.negative;
  const magnitude = left.whole.length - right.whole.length ||
    (left.whole === right.whole ? 0 : left.whole > right.whole ? 1 : -1) ||
    (left.fraction === right.fraction ? 0 : left.fraction > right.fraction ? 1 : -1);
  return left.negative ? magnitude < 0 : magnitude > 0;
}
const formatDefault = (value: Value) => postgresInput(value) ?? "";
const parseDefault = (column: GridQueryColumn, text: string): Value | null => {
  const kind = columnKind(column);
  if (kind === "integer" && !/^[+-]?\d+$/.test(text.trim())) return null;
  if (kind === "decimal" && !/^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?|[+-]?Infinity|NaN)$/i.test(text.trim())) return null;
  if (kind === "boolean" && text !== "true" && text !== "false") return null;
  if (kind === "enum" && !column.options?.includes(text)) return null;
  if ((kind === "date" || kind === "time" || kind === "datetime") && !text.trim()) return null;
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
    operator: instance?.kind === "null" ? "is_null" : supportsOperator(column, "eq") ? "eq" : column.contains ? "contains" : "is_null",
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
    if (!field || !value || value.kind === "native_binary" || !supportsOperator(field, value.kind === "null" ? "is_null" : "eq")) return [];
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
  const compatible = columns.filter(column => column.comparable);
  const [filters, setFilters] = useState(() => {
    if (intent.mode !== "filter") return original;
    if (!specific) return original.length || !columns.length ? original : [defaultGridFilter(columns[0])];
    if (intent.index !== undefined) return [original[intent.index]];
    return focusedColumn ? [defaultGridFilter(focusedColumn, intent.value, formatValue)] : [];
  });
  const [sort, setSort] = useState(() => {
    const starting = query.order.length || !compatible.length ? query.order :
      [{ column: compatible[0].number, descending: false, nullsFirst: false }];
    return starting.map((entry, key) => ({ ...entry, key }));
  });
  const sortKey = useRef(sort.length);
  const rows = useRef<HTMLDivElement>(null);
  const [message, setMessage] = useState("");
  // Return focus to the bound that failed validation and describe it with the message.
  const lowerInputs = useRef<(HTMLElement | null)[]>([]);
  const upperInputs = useRef<(HTMLElement | null)[]>([]);
  const [invalidBound, setInvalidBound] = useState<{ index: number; upper: boolean }>();
  useLayoutEffect(() => {
    if (!invalidBound) return;
    const inputs = invalidBound.upper ? upperInputs : lowerInputs;
    inputs.current[invalidBound.index]?.focus();
  }, [invalidBound]);
  const messageId = useId();
  const other = specific ? original.filter((_, index) => index !== intent.index) : [];
  const count = (items: FilterDraft[]) => items.reduce((total, filter) => total + (filter.operator === "between" ? 2 : 1), 0);

  function changeFilter(index: number, patch: Partial<FilterDraft>) {
    setMessage("");
    setInvalidBound(undefined);
    setFilters(old => old.map((filter, i) => i === index ? { ...filter, ...patch, source: undefined } : filter));
  }

  function apply() {
    if (intent.mode === "sort") {
      if (new Set(sort.map(item => item.column)).size !== sort.length) {
        setMessage("Choose each sort column once.");
        return;
      }
      submit({ ...query, order: sort.map(({column, descending, nullsFirst}) => ({column, descending, nullsFirst})) });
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
      if (!supportsOperator(column, filter.operator)) {
        setMessage("Choose a supported comparison for " + column.name + ".");
        return;
      }
      const isNull = nullOperator(filter.operator);
      const value = isNull ? null : parseValue(column, filter.text);
      if (!isNull && value === null) {
        setMessage("Enter a valid " + column.nativeType + " value for " + column.name + ".");
        setInvalidBound({ index: filters.indexOf(filter), upper: false });
        return;
      }
      if (filter.operator === "between") {
        const upper = parseValue(column, filter.upper ?? "");
        if (upper === null || filter.text === "" || !filter.upper) {
          setMessage("Enter both bounds for " + column.name + ".");
          setInvalidBound({ index: filters.indexOf(filter), upper: filter.text !== "" });
          return;
        }
        if (rangeIsInverted(columnKind(column), formatValue(value!), formatValue(upper))) {
          setMessage("The lower bound for " + column.name + " must be at or below the upper bound.");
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
    focusColumn(index + offset);
  }
  function focusColumn(index: number) {
    requestAnimationFrame(() => {
      const list = rows.current;
      const column = list?.querySelectorAll<HTMLButtonElement>(".grid-query-column-trigger")[index];
      (column ?? list?.querySelector<HTMLButtonElement>(".grid-query-add"))?.focus();
    });
  }

  const title = intent.mode === "sort" ? "Sort rows" : specific && focusedColumn ? "Filter " + focusedColumn.name : "Filter rows";
  return <TableDialog className="grid-query-dialog" title={title}
    subtitle={intent.mode === "filter" ? "Rows must match all active conditions."
      : "Sorts apply in priority order. The pager adds reliable key columns when available."}
    close={close} footer={<>
      <button onClick={close}>Cancel</button>
      <button className="td-primary" onClick={apply}>{intent.mode === "filter" ? "Apply filter" : "Apply sort"}</button>
    </>}>
    {intent.mode === "filter" ? <div ref={rows} className="grid-query-list">
      {!filters.length && <p className="td-help">All rows are included.</p>}
      {filters.map((filter, index) => {
        const column = columns.find(item => item.number === filter.column);
        const id = index + 1;
        const invalidLower = invalidBound?.index === index && !invalidBound.upper;
        const invalidUpper = invalidBound?.index === index && invalidBound.upper;
        return <div className="grid-query-row grid-query-filter" key={index}>
          <span className="grid-query-step">{index === 0 ? "Where" : "And"}</span>
          <div className="grid-query-field"><span>Column</span>
            {specific ? <div className="grid-query-column-current"><bdi>{column?.name}</bdi><small>{column?.nativeType}</small></div>
              : <GridQueryColumnPicker label={"Filter column " + id} value={filter.column} columns={columns}
                autoFocus={index === 0}
                change={selected => changeFilter(index, { ...defaultGridFilter(selected), upper: undefined })}/>}
          </div>
          <label className="grid-query-field"><span>Comparison</span><select aria-label={"Filter operator " + id} value={filter.operator}
            data-dialog-autofocus={specific && nullOperator(filter.operator) || undefined}
            onChange={event => changeFilter(index, { operator: event.target.value as FilterDraft["operator"] })}>
            {Object.entries(operators).filter(([op]) => op === filter.operator || column && supportsOperator(column, op as FilterDraft["operator"]))
              .map(([op, label]) => <option key={op} value={op}>{label}</option>)}
          </select></label>
          <div className="grid-query-value">
            {!nullOperator(filter.operator) && column && <label className="grid-query-field">
              <span>{filter.operator === "between" ? "Lower bound" : "Value"}</span>
              <GridValueInput label={"Filter value " + id} nativeType={column.nativeType}
                kind={filter.operator === "contains" ? "text" : column.kind} singleLine pickerIcons
                autoFocus={specific} inputRef={input => { lowerInputs.current[index] = input; }}
                dateTimeSeparator={column.dateTimeSeparator} invalid={invalidLower} describedBy={invalidLower ? messageId : undefined}
                options={column.options} value={filter.text} onChange={text => changeFilter(index, { text })}/>
            </label>}
            {filter.operator === "between" && column && <label className="grid-query-field"><span>Upper bound</span>
              <GridValueInput label={"Filter upper bound " + id} nativeType={column.nativeType} kind={column.kind} singleLine pickerIcons
                inputRef={input => { upperInputs.current[index] = input; }}
                dateTimeSeparator={column.dateTimeSeparator} invalid={invalidUpper} describedBy={invalidUpper ? messageId : undefined}
                options={column.options} value={filter.upper ?? ""} onChange={upper => changeFilter(index, { upper })}/>
            </label>}
          </div>
          {!specific && <div className="grid-query-actions"><button type="button" aria-label={"Remove filter " + id}
            onClick={() => { setFilters(filters.filter((_, i) => i !== index)); setMessage(""); setInvalidBound(undefined); focusColumn(Math.max(0, Math.min(index, filters.length - 2))); }}><Icon name="close"/></button></div>}
        </div>;
      })}
      {!specific && <button type="button" className="grid-query-add" disabled={!columns.length || count(filters) >= maxFilters}
        onClick={() => setFilters([...filters, defaultGridFilter(columns[0])])}>Add filter</button>}
    </div> : <div ref={rows} className="grid-query-list">
      {!sort.length && <p className="td-help">{keyColumns.length ? "Using the table’s reliable key order." : "The current sample has no reliable key."}</p>}
      {sort.map((item, index) => <div className="grid-query-row grid-query-sort" key={item.key}>
        <span className="grid-query-step" aria-label={"Priority " + (index + 1)}>{index + 1}</span>
        <div className="grid-query-field"><span>Column</span>
          <GridQueryColumnPicker label={"Sort column " + (index + 1)} value={item.column}
            columns={compatible.filter(column => column.number === item.column || !sort.some(other => other.column === column.number))}
            autoFocus={(intent.index ?? 0) === index} change={column => updateSort(index, { column: column.number })}/>
        </div>
        <div className="grid-query-field"><span>Direction</span>
          <div className="grid-query-segment" role="group" aria-label={"Sort direction " + (index + 1)}>
            <button type="button" aria-pressed={!item.descending} onClick={() => updateSort(index, { descending: false })}>↑ Ascending</button>
            <button type="button" aria-pressed={item.descending} onClick={() => updateSort(index, { descending: true })}>↓ Descending</button>
          </div>
        </div>
        <div className="grid-query-field">{compatible.find(column => column.number === item.column)?.nullable !== false && <><span>SQL NULL placement</span>
          <div className="grid-query-segment" role="group" aria-label={"Null placement " + (index + 1)}>
            <button type="button" aria-pressed={item.nullsFirst} onClick={() => updateSort(index, { nullsFirst: true })}>First</button>
            <button type="button" aria-pressed={!item.nullsFirst} onClick={() => updateSort(index, { nullsFirst: false })}>Last</button>
          </div></>}
        </div>
        <div className="grid-query-actions">
          <button type="button" aria-label={"Raise sort priority " + (index + 1)} title="Raise priority" disabled={index === 0} onClick={() => moveSort(index, -1)}>↑</button>
          <button type="button" aria-label={"Lower sort priority " + (index + 1)} title="Lower priority" disabled={index === sort.length - 1} onClick={() => moveSort(index, 1)}>↓</button>
          <button type="button" aria-label={"Remove sort " + (index + 1)} onClick={() => {
            setSort(sort.filter((_, i) => i !== index));
            focusColumn(Math.max(0, Math.min(index, sort.length - 2)));
          }}><Icon name="close"/></button>
        </div>
      </div>)}
      <button type="button" className="grid-query-add" data-dialog-autofocus={!sort.length || undefined}
        disabled={sort.length >= 8 || sort.length >= compatible.length} onClick={() => {
        const first = compatible.find(column => !sort.some(item => item.column === column.number));
        if (!first) return;
        setSort([...sort, { column: first.number, descending: false, nullsFirst: false, key: sortKey.current++ }]);
        focusColumn(sort.length);
      }}>Add sort column</button>
    </div>}
    {message && <p id={messageId} role="alert" className="td-form-error">{message}</p>}
  </TableDialog>;
}
