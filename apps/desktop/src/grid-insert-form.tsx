import { useId, useRef, useState, type FormEvent } from "react";
import type { TableFieldEdit } from "../../../packages/contracts/src/index";
import { GridValueInput, gridValueKind, type GridValueKind } from "./grid-edit-controls";
import { TableDialog } from "./table-dialog";
import "./table-query-forms.css";

export type GridInsertColumn = {
  number: number;
  name: string;
  nativeType: string;
  nullable: boolean;
  hasDefault: boolean;
  kind?: GridValueKind;
  options?: readonly string[];
  maxLength?: number;
  emptyText?: boolean;
  accepts?: (value: string) => boolean;
};
type FieldValue = { mode: "omit" | "null" | "value"; text: string };
const omitted: FieldValue = { mode: "omit", text: "" };
const required = (column: GridInsertColumn) => !column.nullable && !column.hasDefault;

export function GridInsertForm({ columns, subtitle, busy, problem, initialFields = [], close, save }: {
  columns: GridInsertColumn[];
  subtitle: string;
  busy: boolean;
  problem: string;
  initialFields?: TableFieldEdit[];
  close: () => void;
  save: (fields: TableFieldEdit[]) => void | Promise<void>;
}) {
  const formId = useId();
  const [search, setSearch] = useState("");
  const [scope, setScope] = useState<"all" | "required" | "set">("all");
  const [values, setValues] = useState(() => new Map<number, FieldValue>(initialFields.map(field => [field.column, {
    mode: field.value === null ? "null" : "value", text: field.value ?? "",
  }])));
  const [error, setError] = useState<{ number: number; message: string } | null>(null);
  const fieldInputs = useRef(new Map<number, HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>());
  const needle = search.trim().toLowerCase();
  const shown = columns.filter(column =>
    (scope === "all" || (scope === "required" ? required(column) : input(column.number).mode !== "omit")) &&
    [column.name, column.nativeType].some(text => text.toLowerCase().includes(needle))
  ).sort((a, b) => Number(required(b)) - Number(required(a)));
  const setCount = columns.filter(column => input(column.number).mode !== "omit").length;
  const requiredCount = columns.filter(required).length;
  const missing = columns.filter(column => required(column) && input(column.number).mode === "omit").length;

  function input(number: number) {
    return values.get(number) ?? omitted;
  }
  function update(number: number, value: FieldValue) {
    setValues(previous => new Map(previous).set(number, value));
    setError(null);
  }
  function invalid(column: GridInsertColumn, message: string) {
    setError({ number: column.number, message });
    setScope("all");
    setSearch("");
    requestAnimationFrame(() => fieldInputs.current.get(column.number)?.focus());
  }
  async function submit(event: FormEvent) {
    event.preventDefault();
    if (busy) return;
    const missingColumn = columns.find(column => required(column) && input(column.number).mode === "omit");
    if (missingColumn) {
      invalid(missingColumn, "Enter a value for " + missingColumn.name + ".");
      return;
    }
    const fields: TableFieldEdit[] = [];
    for (const column of columns) {
      const value = input(column.number);
      if (value.mode === "omit") continue;
      if (value.mode === "null" && !column.nullable) {
        invalid(column, column.name + " requires a value.");
        return;
      }
      const kind = column.kind ?? gridValueKind(column.nativeType);
      if (value.mode === "value" && (!value.text.length && !allowsEmpty(column, kind) ||
          column.accepts && !column.accepts(value.text))) {
        invalid(column, "Enter a valid " + column.nativeType + " value for " + column.name + ".");
        return;
      }
      fields.push({ column: column.number, value: value.mode === "null" ? null : value.text });
    }
    await save(fields);
  }
  return <TableDialog title="Insert row" subtitle={subtitle} className="grid-insert-dialog" close={close}
    footer={<>
      <span className="grid-insert-summary" aria-live="polite">{missing > 0 ?
        missing + " required " + (missing === 1 ? "field remaining" : "fields remaining") :
        setCount ? setCount + (setCount === 1 ? " value set" : " values set") : "Use database defaults"}</span>
      <button type="button" onClick={close} disabled={busy}>Cancel</button>
      <button className="td-primary" type="submit" form={formId} disabled={busy}>Review insert</button>
    </>}>
    <form id={formId} onSubmit={submit} className="grid-insert-form" data-wide={columns.length > 8}>
      <div className="grid-insert-tools">
        <input type="search" aria-label="Find an insert field" placeholder="Find a field…" spellCheck={false}
          data-dialog-autofocus value={search} onChange={event => setSearch(event.target.value)}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) {
              event.preventDefault();
              const first = shown[0];
              if (first) fieldInputs.current.get(first.number)?.focus();
            }
          }}/>
        <div className="grid-insert-scopes" role="group" aria-label="Show insert fields">
          <button type="button" aria-pressed={scope === "all"} onClick={() => setScope("all")}>All <small>{columns.length}</small></button>
          <button type="button" aria-pressed={scope === "required"} onClick={() => setScope("required")}>Required <small>{requiredCount}</small></button>
          <button type="button" aria-pressed={scope === "set"} onClick={() => setScope("set")}>Set <small>{setCount}</small></button>
        </div>
      </div>
      {(error || problem) && <p className="td-form-error grid-insert-error" role="alert">{error?.message || problem}</p>}
      <div className="grid-insert-fields">
        {!shown.length && <p className="td-help">{needle ? "No matching fields." :
          scope === "required" ? "No required fields." : scope === "set" ? "No values set." : "This row uses database defaults."}</p>}
        {shown.map(column => {
          const value = input(column.number);
          const explicit = value.mode === "value";
          const kind = column.kind ?? gridValueKind(column.nativeType);
          const text = allowsEmpty(column, kind);
          const omitLabel = column.hasDefault ? "Default" : "Omit";
          const placeholder = value.mode === "null" ? "SQL NULL" :
            value.mode === "omit" ? column.hasDefault ? "Database default" : required(column) ? "Enter a value" : "Omitted" : undefined;
          return <div className="grid-insert-row" key={column.number} data-mode={value.mode} data-invalid={error?.number === column.number}>
            <div className="grid-insert-name">
              <bdi>{column.name}</bdi>
              <small>{column.nativeType}</small>
              {required(column) && <span>Required</span>}
            </div>
            <div className="grid-insert-value">
              <GridValueInput label={column.name + " value"} nativeType={column.nativeType} kind={kind} options={column.options}
                maxLength={column.maxLength} disabled={busy} value={explicit ? value.text : ""} unselected={!explicit} pickerIcons
                singleLine={kind !== "json" && !/(?:^|\b)(?:text|tinytext|mediumtext|longtext|ntext)(?:$|\b)/i.test(column.nativeType)}
                placeholder={placeholder} invalid={error?.number === column.number}
                inputRef={element => {
                  if (element) fieldInputs.current.set(column.number, element);
                  else fieldInputs.current.delete(column.number);
                }}
                onChange={value => update(column.number, { mode: "value", text: value })}/>
            </div>
            <div className="grid-insert-modes" role="group" aria-label={"Input mode for " + column.name}>
              {!required(column) && <button type="button" disabled={busy} aria-pressed={value.mode === "omit"}
                onClick={() => update(column.number, omitted)}>{omitLabel}</button>}
              {column.nullable && <button type="button" disabled={busy} aria-pressed={value.mode === "null"}
                onClick={() => update(column.number, { mode: "null", text: "" })}>SQL NULL</button>}
              {text && kind !== "enum" && <button type="button" disabled={busy} aria-pressed={explicit && !value.text.length}
                onClick={() => update(column.number, { mode: "value", text: "" })}>Empty text</button>}
            </div>
          </div>;
        })}
      </div>
    </form>
  </TableDialog>;
}

function allowsEmpty(column: GridInsertColumn, kind: GridValueKind) {
  return column.emptyText ?? (kind === "long_text" || kind === "enum" && column.options?.includes("") === true);
}
