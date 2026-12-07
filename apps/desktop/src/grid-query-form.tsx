import { useState } from "react";
import type { FilterOperator, TableFilter, TableQuery, Value } from "../../../packages/contracts/src/index";
import { GridValueInput, type GridValueKind } from "./grid-edit-controls";
import { Icon } from "./icons";
import { TableDialog } from "./table-forms";
import { postgresInput } from "./table-values";

type GridQueryColumn = {
  number: number;
  name: string;
  nativeType: string;
  comparable: boolean;
  kind?: GridValueKind;
  options?: readonly string[];
  contains?: boolean;
  between?: boolean;
};

type FilterDraft = { column: number; operator: FilterOperator | "between"; text: string; upper?: string };
const operators: Record<FilterDraft["operator"], string> = {
  eq: "=",
  ne: "≠",
  lt: "<",
  le: "≤",
  gt: ">",
  ge: "≥",
  is_null: "Is SQL NULL",
  is_not_null: "Is not SQL NULL",
  contains: "Contains",
  between: "Between",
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
    } else drafts.push({ column: filter.column, operator: filter.operator, text });
  }
  return drafts;
}
export function GridQueryForm({
  mode,
  columns,
  keyColumns,
  query,
  submit,
  close,
  maxFilters = 32,
  parseValue = (_column, value) => ({kind: "text", value}),
  formatValue = value => postgresInput(value) ?? "",
}: {
  mode: "filter" | "sort";
  columns: readonly GridQueryColumn[];
  keyColumns: readonly number[];
  query: TableQuery;
  submit: (q: TableQuery) => void;
  close: () => void;
  maxFilters?: number;
  parseValue?: (column: GridQueryColumn, text: string) => Value | null;
  formatValue?: (value: Value) => string;
}) {
  const [filters, setFilters] = useState(() => filterDrafts(query, columns, formatValue)),
    [sort, setSort] = useState(query.order);
  const compatible = columns.filter(c => c.comparable);
  const [message, setMessage] = useState("");
  function changeFilter(i: number, next: Partial<FilterDraft>) {
    setFilters(old => old.map((f, index) => (index === i ? { ...f, ...next } : f)));
  }
  function apply() {
    if (new Set(sort.map(s => s.column)).size !== sort.length) {
      setMessage("Choose each sort column once.");
      return;
    }
    if (mode === "sort") {
      submit({ ...query, order: sort });
      return;
    }
    const parsed: TableFilter[] = [];
    for (const filter of filters) {
      const column = columns.find(c => c.number === filter.column);
      const nullOp = filter.operator === "is_null" || filter.operator === "is_not_null";
      if (!column) {
        setMessage("Choose a column for each filter.");
        return;
      }
      const value = nullOp ? null : parseValue(column, filter.text);
      if (!nullOp && value === null) {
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
    if (parsed.length > maxFilters) {
      setMessage("Use up to " + maxFilters + " filter conditions, counting each range as two.");
      return;
    }
    submit({ ...query, filters: parsed, order: sort });
  }
  return (
    <TableDialog
      compact
      title={mode === "filter" ? "Filter rows" : "Sort rows"}
      subtitle={
        mode === "filter"
          ? "Rows must match all active conditions."
          : "The native pager adds reliable key columns as tie-breakers when available."
      }
      close={close}
      footer={
        <>
          <button onClick={close}>Cancel</button>
          <button className="td-primary" onClick={apply}>
            {mode === "filter" ? "Apply filter" : "Apply sort"}
          </button>
        </>
      }
    >
      {mode === "filter" ? (
        <>
          {!filters.length && <p className="td-help">All rows are included.</p>}
          {filters.map((f, i) => {
            const c = columns.find(c => c.number === f.column);
            const nullOp = f.operator === "is_null" || f.operator === "is_not_null";
            return (
              <div className="td-condition" key={i}>
                <select
                  aria-label={"Filter column " + (i + 1)}
                  value={f.column}
                  onChange={e => {
                    const col = columns.find(c => c.number === Number(e.target.value))!;
                    changeFilter(i, {
                      column: col.number,
                      operator: col.comparable ? "eq" : "is_null",
                      text: "",
                      upper: undefined,
                    });
                  }}
                >
                  {columns.map(c => (
                    <option value={c.number} key={c.number}>
                      {c.name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={"Filter operator " + (i + 1)}
                  value={f.operator}
                  onChange={e => {
                    changeFilter(i, { operator: e.target.value as FilterDraft["operator"] });
                  }}
                >
                  {Object.entries(operators)
                    .filter(([op]) => op === "contains" ? c?.contains : op === "between" ? c?.between :
                      c?.comparable || op.startsWith("is_"))
                    .map(([op, label]) => (
                      <option key={op} value={op}>
                        {label}
                      </option>
                    ))}
                </select>
                {!nullOp && c && (
                  <GridValueInput
                    label={"Filter value " + (i + 1)}
                    nativeType={c.nativeType}
                    kind={c.kind}
                    options={c.options}
                    value={f.text}
                    onChange={text => changeFilter(i, { text })}
                  />
                )}
                {f.operator === "between" && c && <GridValueInput label={"Filter upper bound " + (i + 1)} nativeType={c.nativeType}
                  kind={c.kind} options={c.options} value={f.upper ?? ""} onChange={upper => changeFilter(i, { upper })}/>}
                <button
                  aria-label={"Remove filter " + (i + 1)}
                  onClick={() => setFilters(filters.filter((_, n) => n !== i))}
                >
                  <Icon name="close" />
                </button>
              </div>
            );
          })}
          <button
            disabled={!columns.length || filters.reduce((count, filter) => count + (filter.operator === "between" ? 2 : 1), 0) >= maxFilters}
            onClick={() => {
              const c = columns[0];
              setFilters([
                ...filters,
                {
                  column: c.number,
                  operator: c.comparable ? "eq" : "is_null",
                  text: "",
                },
              ]);
            }}
          >
            Add filter
          </button>
        </>
      ) : (
        <>
          {!sort.length && (
            <p className="td-help">
              {keyColumns.length
                ? "Using the table’s reliable key order."
                : "The current sample has no reliable key."}
            </p>
          )}
          {sort.map((s, i) => (
            <div className="td-condition" key={i}>
              <select
                aria-label={"Sort column " + (i + 1)}
                value={s.column}
                onChange={e => setSort(sort.map((v, n) => (n === i ? { ...v, column: Number(e.target.value) } : v)))}
              >
                {compatible.map(c => (
                  <option key={c.number} value={c.number}>
                    {c.name}
                  </option>
                ))}
              </select>
              <select
                aria-label={"Sort direction " + (i + 1)}
                value={s.descending ? "desc" : "asc"}
                onChange={e =>
                  setSort(sort.map((v, n) => (n === i ? { ...v, descending: e.target.value === "desc" } : v)))
                }
              >
                <option value="asc">Ascending</option>
                <option value="desc">Descending</option>
              </select>
              <select
                aria-label={"Null placement " + (i + 1)}
                value={s.nullsFirst ? "first" : "last"}
                onChange={e =>
                  setSort(sort.map((v, n) => (n === i ? { ...v, nullsFirst: e.target.value === "first" } : v)))
                }
              >
                <option value="last">NULL last</option>
                <option value="first">NULL first</option>
              </select>
              <button aria-label={"Remove sort " + (i + 1)} onClick={() => setSort(sort.filter((_, n) => n !== i))}>
                <Icon name="close" />
              </button>
            </div>
          ))}
          <button
            disabled={sort.length >= 8 || sort.length >= compatible.length}
            onClick={() => {
              const c = compatible.find(c => !sort.some(s => s.column === c.number));
              if (c) setSort([...sort, { column: c.number, descending: false, nullsFirst: false }]);
            }}
          >
            Add sort column
          </button>
        </>
      )}
      {message && (
        <p role="alert" className="td-form-error">
          {message}
        </p>
      )}
    </TableDialog>
  );
}
