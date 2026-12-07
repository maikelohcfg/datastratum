import { useLayoutEffect, useRef, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import type {
  TableDataInfo,
  TableEditRequest,
  TableFieldEdit,
  TableStagedChange,
  Value,
} from "../../../packages/contracts/src/index";
import { GridValueInput, type GridValueKind } from "./grid-edit-controls";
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
  formatValue = postgresInput,
  valueKind,
}: {
  table: TableDataInfo;
  form: EditFormState;
  busy: boolean;
  problem: string;
  save: (edit: TableEditRequest) => Promise<void>;
  close: () => void;
  formatValue?: (value: Value) => string | null;
  valueKind?: (column: TableDataInfo["columns"][number]) => GridValueKind;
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
                          ? (formatValue(old) ?? "")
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
                  <GridValueInput label={c.name + " value"} nativeType={c.nativeType}
                    kind={valueKind?.(c) ?? (c.enumOptions ? "enum" : undefined)} options={c.enumOptions} value={v.text}
                    disabled={busy} onChange={text => update(c.number, { ...v, text })}/>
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
                            : "Required unless supplied by the database"}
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
