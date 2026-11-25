import { useLayoutEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import type {
  FilterOperator,
  TableDataInfo,
  TableEditRequest,
  TableFieldEdit,
  TableFilter,
  TableQuery,
  TableStagedChange,
  Value,
} from "../../../packages/contracts/src/index";
import { Icon } from "./icons";
import { actionNames, identityLabel, postgresInput, textLabel, valueLabel } from "./table-values";

export function TableDialog({
  title,
  subtitle,
  children,
  footer,
  close,
  compact = false,
  className = "",
}: {
  title: string;
  subtitle?: string;
  children: ReactNode;
  footer: ReactNode;
  close: () => void;
  compact?: boolean;
  className?: string;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  useLayoutEffect(() => {
    const previous = document.activeElement,
      node = ref.current!;
    node.showModal();
    return () => {
      node.close();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus({ preventScroll: true });
    };
  }, []);
  return (
    <dialog
      ref={ref}
      aria-label={title}
      className={["td-dialog", compact ? "td-compact" : "", className].filter(Boolean).join(" ")}
      onCancel={e => {
        e.preventDefault();
        close();
      }}
    >
      <header>
        <div>
          <h2>{title}</h2>
          {subtitle && <p>{subtitle}</p>}
        </div>
        <button className="td-icon" aria-label="Close dialog" onClick={close}>
          <Icon name="close" />
        </button>
      </header>
      <div className="td-dialog-content">{children}</div>
      <footer>{footer}</footer>
    </dialog>
  );
}

export type EditFormState = {
  kind: "insert" | "update";
  id: string;
  original: Value[] | null;
  staged?: TableStagedChange;
};
type FieldMode = "skip" | "value" | "null";
type FieldInput = { mode: FieldMode; text: string };
export function RowForm({
  table,
  form,
  busy,
  problem,
  save,
  close,
}: {
  table: TableDataInfo;
  form: EditFormState;
  busy: boolean;
  problem: string;
  save: (edit: TableEditRequest) => Promise<void>;
  close: () => void;
}) {
  const insert = form.kind === "insert";
  const editable = table.columns.filter(c => !c.generated && (insert ? c.insertable : c.updatable));
  const [values, setValues] = useState<Map<number, FieldInput>>(() => {
    const result = new Map<number, FieldInput>();
    for (const c of editable) {
      const field = form.staged?.fields.find(f => f.column === c.number);
      // Staging sends only explicit values. Existing rows and database defaults are untouched by omission.
      if (field) result.set(c.number, { mode: field.value === null ? "null" : "value", text: field.value ?? "" });
    }
    return result;
  });
  const [part, setPart] = useState(0),
    [defaults, setDefaults] = useState(form.staged?.defaultValues ?? false),
    [validation, setValidation] = useState("");
  const cap = 12,
    groups = Math.max(1, Math.ceil(editable.length / cap));
  const original = (n: number) => form.original?.[table.columns.findIndex(c => c.number === n)];
  const inputFor = (n: number): FieldInput => values.get(n) ?? { mode: "skip", text: "" };
  function update(n: number, field: FieldInput) {
    setValues(old => new Map(old).set(n, field));
    setValidation("");
  }
  async function submit(e: FormEvent) {
    e.preventDefault();
    if (busy) return;
    const fields: TableFieldEdit[] = editable.flatMap(c => {
      const f = inputFor(c.number);
      return f.mode === "skip" ? [] : [{ column: c.number, value: f.mode === "null" ? null : f.text }];
    });
    if (!fields.length && !(insert && defaults)) {
      setValidation(
        insert
          ? "Enter a field value or choose database defaults for the entire row."
          : "Choose at least one field to update."
      );
      return;
    }
    await save(
      insert
        ? { kind: "insert", changeId: form.id, fields, defaultValues: !fields.length && defaults }
        : { kind: "update", rowId: form.id, fields }
    );
  }
  return (
    <TableDialog
      compact
      title={insert ? "Insert row" : "Edit row"}
      subtitle={table.schema + "." + table.name + (insert ? "" : " · " + identityLabel(table, form.original))}
      close={close}
      footer={
        <>
          <button onClick={close} disabled={busy}>
            Cancel
          </button>
          <button className="td-primary" type="submit" form={"row-form-" + table.tabId} disabled={busy}>
            {insert ? "Stage insert" : "Stage update"}
          </button>
        </>
      }
    >
      <form id={"row-form-" + table.tabId} onSubmit={submit}>
        <div className="td-fields">
          {editable.slice(part * cap, (part + 1) * cap).map(c => {
            const v = inputFor(c.number),
              old = original(c.number);
            return (
              <div className="td-field" key={c.number}>
                <strong>
                  {c.name} <small>{c.nativeType}</small>
                </strong>
                <select
                  aria-label={"Input mode for " + c.name}
                  value={v.mode}
                  disabled={busy}
                  onChange={e => {
                    const mode = e.target.value as FieldMode;
                    update(c.number, {
                      mode,
                      text: values.has(c.number)
                        ? v.text
                        : old && old.kind !== "native_binary"
                          ? (postgresInput(old) ?? "")
                          : "",
                    });
                  }}
                >
                  <option value="skip">
                    {insert ? (c.hasDefault || c.identity ? "Use database default" : "Omit field") : "Keep original"}
                  </option>
                  <option value="value">Value</option>
                  {c.nullable && <option value="null">SQL NULL</option>}
                </select>
                {v.mode === "value" ? (
                  <textarea
                    rows={2}
                    aria-label={c.name + " value"}
                    value={v.text}
                    disabled={busy}
                    onChange={e => update(c.number, { ...v, text: e.target.value })}
                  />
                ) : (
                  <span className="td-field-hint">
                    {v.mode === "null"
                      ? "SQL NULL"
                      : old
                        ? valueLabel(old)
                        : c.hasDefault || c.identity
                          ? "Database default"
                          : c.nullable
                            ? "Omitted"
                            : "Required unless supplied by PostgreSQL"}
                  </span>
                )}
              </div>
            );
          })}
        </div>
        {groups > 1 && (
          <div className="td-field-pages">
            <button type="button" disabled={!part} onClick={() => setPart(n => n - 1)}>
              Previous fields
            </button>
            <span>
              {part + 1} / {groups}
            </span>
            <button type="button" disabled={part + 1 >= groups} onClick={() => setPart(n => n + 1)}>
              Next fields
            </button>
          </div>
        )}
        {insert && (
          <label className="td-choice">
            <input type="checkbox" checked={defaults} onChange={e => setDefaults(e.target.checked)} /> Allow DEFAULT
            VALUES when every field is omitted
          </label>
        )}
        {(validation || problem) && (
          <p className="td-form-error" role="alert">
            {validation || problem}
          </p>
        )}
      </form>
    </TableDialog>
  );
}

const operators: Record<FilterOperator, string> = {
  eq: "=",
  ne: "≠",
  lt: "<",
  le: "≤",
  gt: ">",
  ge: "≥",
  is_null: "Is SQL NULL",
  is_not_null: "Is not SQL NULL",
};
export function QueryForm({
  mode,
  table,
  query,
  submit,
  close,
}: {
  mode: "filter" | "sort";
  table: TableDataInfo;
  query: TableQuery;
  submit: (q: TableQuery) => void;
  close: () => void;
}) {
  const [filters, setFilters] = useState(query.filters),
    [sort, setSort] = useState(query.order);
  const compatible = table.columns.filter(c => c.comparable);
  const [message, setMessage] = useState("");
  function changeFilter(i: number, next: Partial<TableFilter>) {
    setFilters(old => old.map((f, index) => (index === i ? { ...f, ...next } : f)));
  }
  function apply() {
    if (new Set(sort.map(s => s.column)).size !== sort.length) {
      setMessage("Choose each sort column once.");
      return;
    }
    submit({ ...query, filters, order: sort });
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
            const c = table.columns.find(c => c.number === f.column);
            const nullOp = f.operator === "is_null" || f.operator === "is_not_null";
            return (
              <div className="td-condition" key={i}>
                <select
                  aria-label={"Filter column " + (i + 1)}
                  value={f.column}
                  onChange={e => {
                    const col = table.columns.find(c => c.number === Number(e.target.value))!;
                    changeFilter(i, {
                      column: col.number,
                      operator: col.comparable ? "eq" : "is_null",
                      value: col.comparable ? { kind: "text", value: "" } : null,
                    });
                  }}
                >
                  {table.columns.map(c => (
                    <option value={c.number} key={c.number}>
                      {c.name}
                    </option>
                  ))}
                </select>
                <select
                  aria-label={"Filter operator " + (i + 1)}
                  value={f.operator}
                  onChange={e => {
                    const op = e.target.value as FilterOperator;
                    changeFilter(i, {
                      operator: op,
                      value:
                        op === "is_null" || op === "is_not_null" ? null : (f.value ?? { kind: "text", value: "" }),
                    });
                  }}
                >
                  {Object.entries(operators)
                    .filter(([op]) => c?.comparable || op.startsWith("is_"))
                    .map(([op, label]) => (
                      <option key={op} value={op}>
                        {label}
                      </option>
                    ))}
                </select>
                {!nullOp && (
                  <input
                    aria-label={"Filter value " + (i + 1)}
                    value={f.value ? (postgresInput(f.value) ?? "") : ""}
                    onChange={e => changeFilter(i, { value: { kind: "text", value: e.target.value } })}
                  />
                )}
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
            disabled={!table.columns.length || filters.length >= 32}
            onClick={() => {
              const c = table.columns[0];
              setFilters([
                ...filters,
                {
                  column: c.number,
                  operator: c.comparable ? "eq" : "is_null",
                  value: c.comparable ? { kind: "text", value: "" } : null,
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
              {table.keyColumns.length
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
