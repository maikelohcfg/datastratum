import { useId, useState } from "react";
import type { FormEvent, ReactNode } from "react";
import type {
  BuilderAggregate,
  BuilderField,
  BuilderJoin,
  BuilderMetadata,
  FilterOperator,
} from "../../../packages/contracts/src/index";
import { fieldInfo, filterError, outputLabel } from "./builder-model";
import type { BuilderDraft, DraftFilter, DraftProjection, DraftSort } from "./builder-model";
import { aggregateNames, comparisonNames, fieldKey, fieldsOf, isNullTest, sortable } from "./builder-view";
import { Icon } from "./icons";
import { TableDialog } from "./table-forms";

type BaseProps = { metadata: BuilderMetadata; draft: BuilderDraft; close: () => void };
type ChangeProps = BaseProps & { change: (next: BuilderDraft) => void };
function Form({
  title,
  subtitle,
  close,
  save,
  submitLabel,
  remove,
  children,
  error,
}: {
  title: string;
  subtitle?: string;
  close: () => void;
  save: () => void;
  submitLabel: string;
  remove?: { label: string; action: () => void };
  children: ReactNode;
  error?: string;
}) {
  const id = useId();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    save();
  };
  return (
    <TableDialog
      compact
      className="qb-dialog"
      title={title}
      subtitle={subtitle}
      close={close}
      footer={
        <>
          {remove && (
            <button type="button" className="qb-remove" onClick={remove.action}>
              {remove.label}
            </button>
          )}
          <button type="button" onClick={close}>
            Cancel
          </button>
          <button className="td-primary" type="submit" form={id}>
            {submitLabel}
          </button>
        </>
      }
    >
      <form id={id} className="qb-form" noValidate onSubmit={submit}>
        {children}
        {error && (
          <p className="qb-form-error" role="alert">
            {error}
          </p>
        )}
      </form>
    </TableDialog>
  );
}

function FieldSelect({
  metadata,
  fields,
  value,
  onChange,
  label,
  autoFocus,
}: {
  metadata: BuilderMetadata;
  fields: ReturnType<typeof fieldsOf>;
  value: BuilderField | null;
  onChange: (field: BuilderField) => void;
  label: string;
  autoFocus?: boolean;
}) {
  return (
    <label>
      {label}
      <select
        aria-label={label}
        autoFocus={autoFocus}
        value={value ? fieldKey(value) : ""}
        onChange={e => {
          const match = fields.find(f => fieldKey(f.field) === e.target.value);
          if (match) onChange(match.field);
        }}
      >
        {!fields.length && <option value="">No compatible fields</option>}
        {fields.map(f => (
          <option value={fieldKey(f.field)} key={fieldKey(f.field)}>
            {f.table}.{f.info.name} · {f.info.nativeType}
            {metadata.source.name === metadata.target?.name
              ? f.field.side === "source"
                ? " (s)"
                : " (r)"
              : ""}
          </option>
        ))}
      </select>
    </label>
  );
}
export function JoinForm({
  metadata,
  draft,
  close,
  changeJoin,
}: BaseProps & { changeJoin: (join: BuilderJoin | null) => void }) {
  const [fk, setFk] = useState<number | null>(
    draft.join?.foreignKey ?? (metadata.relationships.length === 1 ? metadata.relationships[0].id : null),
  );
  const [kind, setKind] = useState<BuilderJoin["kind"]>(draft.join?.kind ?? "inner");
  const link = metadata.relationships.find(r => r.id === fk);
  const removing = !!draft.join && draft.join.foreignKey !== fk;
  const outputs = draft.projections.filter(p => p.field?.side === "target"),
    outputIds = new Set(outputs.map(p => p.id));
  const filters = draft.filters.filter(f => f.field.side === "target"),
    sorts = draft.order.filter(s => outputIds.has(s.projectionId));
  const dependencies = removing && outputs.length + filters.length + sorts.length > 0;
  const label = dependencies
    ? fk === null
      ? "Remove join and dependent items"
      : "Change join and remove dependent items"
    : "Apply join";
  return (
    <Form
      title="Join a related table"
      subtitle={metadata.source.schema + "." + metadata.source.name + " · Outgoing foreign keys"}
      close={close}
      submitLabel={label}
      save={() => {
        changeJoin(fk === null ? null : { foreignKey: fk, kind });
        close();
      }}
    >
      <label>
        Relationship
        <select
          autoFocus
          aria-label="Relationship"
          value={fk ?? ""}
          onChange={e => setFk(e.target.value === "" ? null : Number(e.target.value))}
        >
          <option value="">No join</option>
          {metadata.relationships.map(r => (
            <option key={r.id} value={r.id}>
              {r.targetSchema}.{r.targetTable} · {r.name}
            </option>
          ))}
        </select>
      </label>
      {link && (
        <>
          <label>
            Join type
            <select
              aria-label="Join type"
              value={kind}
              onChange={e => setKind(e.target.value as BuilderJoin["kind"])}
            >
              <option value="inner">INNER JOIN</option>
              <option value="left">LEFT JOIN</option>
            </select>
          </label>
          <div className="qb-join-pairs">
            {link.columns.map((p, i) => (
              <div key={i}>
                <code>
                  {metadata.source.name}.{p.sourceName}
                </code>
                <Icon name="chevron" />
                <code>
                  {link.targetTable}.{p.targetName}
                </code>
              </div>
            ))}
          </div>
          <p>
            {kind === "left"
              ? "Keep all visible source rows, including those without a visible match."
              : "Keep source rows with a matching visible related row."}
          </p>
        </>
      )}
      {!link && <p>Use the source table alone.</p>}
      {dependencies && (
        <p className="qb-warning" role="status">
          Changing this relationship removes {outputs.length} output column(s), {filters.length} filter(s) and{" "}
          {sorts.length} sort(s).
        </p>
      )}
    </Form>
  );
}

export function OutputForm({
  metadata,
  draft,
  existing,
  close,
  change,
}: ChangeProps & { existing?: DraftProjection }) {
  const fields = fieldsOf(metadata);
  const [aggregate, setAggregate] = useState<BuilderAggregate>(existing?.aggregate ?? "field");
  const [field, setField] = useState<BuilderField | null>(existing?.field ?? fields[0]?.field ?? null);
  const [alias, setAlias] = useState(existing?.alias ?? "");
  const [error, setError] = useState("");
  const [id] = useState(() => existing?.id ?? crypto.randomUUID());
  const supported = (a: BuilderAggregate) =>
    a === "field" || a === "count_rows" || fields.some(f => f.info.aggregates.includes(a));
  const compatible = fields.filter(f =>
    aggregate === "field" ? !draft.grouped || f.info.comparable : f.info.aggregates.includes(aggregate),
  );
  const selected =
    aggregate === "count_rows"
      ? null
      : (compatible.find(f => field && fieldKey(f.field) === fieldKey(field))?.field ??
        compatible[0]?.field ??
        null);
  const item: DraftProjection = { id, aggregate, field: selected, alias: alias || null };
  const sortCount = draft.order.filter(o => o.projectionId === id).length;
  const ungroupable =
    aggregate !== "field" &&
    draft.projections.some(p => p.id !== id && p.aggregate === "field" && !sortable(metadata, p));
  function save() {
    if (aggregate !== "count_rows" && !selected) {
      setError("Choose a compatible field.");
      return;
    }
    if (ungroupable) {
      setError("Remove projected fields that cannot be grouped before adding an aggregate.");
      return;
    }
    const name = outputLabel(metadata, item);
    if (
      !name ||
      name.includes("\0") ||
      new TextEncoder().encode(name).length > 63 ||
      draft.projections.some(p => p.id !== id && outputLabel(metadata, p) === name)
    ) {
      setError("Choose a distinct output name of up to 63 UTF-8 bytes.");
      return;
    }
    if (sortCount && !sortable(metadata, item)) {
      setError("Remove this output’s sort before selecting a field without a sort order.");
      return;
    }
    change({
      ...draft,
      grouped: draft.grouped || aggregate !== "field",
      projections: existing
        ? draft.projections.map(p => (p.id === id ? item : p))
        : [...draft.projections, item],
    });
    close();
  }
  return (
    <Form
      title={existing ? "Edit output column" : "Add output column"}
      subtitle="Choose the expression and its output name."
      close={close}
      submitLabel={existing ? "Save column" : "Add column"}
      save={save}
      error={error}
      remove={
        existing
          ? {
              label: sortCount ? "Remove column and sort" : "Remove column",
              action: () => {
                change({
                  ...draft,
                  projections: draft.projections.filter(p => p.id !== id),
                  order: draft.order.filter(s => s.projectionId !== id),
                });
                close();
              },
            }
          : undefined
      }
    >
      <label>
        Expression
        <select
          autoFocus
          aria-label="Expression"
          value={aggregate}
          onChange={e => {
            setAggregate(e.target.value as BuilderAggregate);
            setError("");
          }}
        >
          {(Object.keys(aggregateNames) as BuilderAggregate[]).filter(supported).map(k => (
            <option value={k} key={k}>
              {aggregateNames[k]}
            </option>
          ))}
        </select>
      </label>
      {aggregate !== "count_rows" && (
        <FieldSelect
          metadata={metadata}
          fields={compatible}
          value={selected}
          label="Field"
          onChange={f => {
            setField(f);
            setError("");
          }}
        />
      )}
      <label>
        Output name <small>Optional</small>
        <input
          aria-label="Output name"
          value={alias}
          placeholder={outputLabel(metadata, { ...item, alias: null })}
          onChange={e => {
            setAlias(e.target.value);
            setError("");
          }}
        />
      </label>
      {!draft.grouped && aggregate !== "field" && (
        <p>Adding this aggregate turns on grouping for the projected fields.</p>
      )}
      {!!sortCount && <p>Removing this column also removes its sort condition.</p>}
    </Form>
  );
}

export function FilterForm({
  metadata,
  draft,
  existing,
  close,
  change,
}: ChangeProps & { existing?: DraftFilter }) {
  const fields = fieldsOf(metadata);
  const [field, setField] = useState<BuilderField>(existing?.field ?? fields[0].field);
  const [operator, setOperator] = useState<FilterOperator>(
    existing?.operator ?? (fields[0].info.comparable ? "eq" : "is_null"),
  );
  const [value, setValue] = useState(existing?.value ?? "");
  const [id] = useState(() => existing?.id ?? crypto.randomUUID());
  const [error, setError] = useState("");
  const column = fieldInfo(metadata, field),
    nullTest = isNullTest(operator);
  const item: DraftFilter = { id, field, operator, value: nullTest ? "" : value };
  function save() {
    const invalid = filterError(metadata, item);
    if (invalid) {
      setError(invalid);
      return;
    }
    change({
      ...draft,
      filters: existing ? draft.filters.map(f => (f.id === id ? item : f)) : [...draft.filters, item],
    });
    close();
  }
  return (
    <Form
      title={existing ? "Edit filter" : "Add filter"}
      subtitle="All filters are combined with AND."
      close={close}
      submitLabel={existing ? "Save filter" : "Add filter"}
      save={save}
      error={error}
      remove={
        existing
          ? {
              label: "Remove filter",
              action: () => {
                change({ ...draft, filters: draft.filters.filter(f => f.id !== id) });
                close();
              },
            }
          : undefined
      }
    >
      <FieldSelect
        metadata={metadata}
        fields={fields}
        value={field}
        label="Column"
        autoFocus
        onChange={f => {
          setField(f);
          if (!fieldInfo(metadata, f)?.comparable) setOperator("is_null");
          setError("");
        }}
      />
      <label>
        Comparison
        <select
          aria-label="Comparison"
          value={operator}
          onChange={e => {
            setOperator(e.target.value as FilterOperator);
            setError("");
          }}
        >
          {(Object.keys(comparisonNames) as FilterOperator[])
            .filter(op => op !== "contains")
            .filter(op => column?.comparable || isNullTest(op))
            .map(op => (
              <option value={op} key={op}>
                {comparisonNames[op]}
              </option>
            ))}
        </select>
      </label>
      {nullTest ? (
        <p>This comparison takes no value.</p>
      ) : (
        <>
          <label>
            Value <small>{column?.nativeType}</small>
            <textarea
              aria-label="Filter value"
              rows={2}
              spellCheck={false}
              value={value}
              onChange={e => {
                setValue(e.target.value);
                setError("");
              }}
            />
          </label>
          {column?.nativeType && /^(?:text|varchar|character|bpchar|name)/i.test(column.nativeType) && (
            <p>An empty value represents empty text. Use IS NULL to match SQL NULL.</p>
          )}
        </>
      )}
    </Form>
  );
}

export function OptionsForm({ metadata, draft, change, close }: ChangeProps) {
  const [grouped, setGrouped] = useState(draft.grouped),
    [order, setOrder] = useState<DraftSort[]>(draft.order),
    [limit, setLimit] = useState(String(draft.limit)),
    [error, setError] = useState("");
  const aggregate = draft.projections.some(p => p.aggregate !== "field");
  const options = draft.projections.filter(p => sortable(metadata, p));
  const canGroup = draft.projections.every(p => p.aggregate !== "field" || sortable(metadata, p));
  function modify(index: number, patch: Partial<DraftSort>) {
    setOrder(all => all.map((s, i) => (i === index ? { ...s, ...patch } : s)));
    setError("");
  }
  function save() {
    if (!/^\d+$/.test(limit) || Number(limit) < 1 || Number(limit) > 1000) {
      setError("Set a row limit from 1 to 1,000.");
      return;
    }
    if (new Set(order.map(s => s.projectionId)).size !== order.length) {
      setError("Use each output column only once in the sort order.");
      return;
    }
    change({ ...draft, grouped, order, limit: Number(limit) });
    close();
  }
  return (
    <Form
      title="Grouping and order"
      subtitle="Sort by an output column, in the order shown."
      close={close}
      submitLabel="Apply options"
      save={save}
      error={error}
    >
      <label className="qb-check">
        <input
          type="checkbox"
          checked={grouped}
          disabled={aggregate || !canGroup}
          onChange={e => setGrouped(e.target.checked)}
        />
        Group projected fields
      </label>
      <p>
        {aggregate
          ? "Aggregates group all projected fields without an aggregate."
          : !canGroup
            ? "A projected field does not support grouping."
            : grouped
              ? "Rows are grouped by the projected fields."
              : "Each matching row is kept."}
      </p>
      <fieldset className="qb-sorts">
        <legend>Sort order</legend>
        {order.map((s, i) => (
          <div className="qb-sort-row" key={i}>
            <label>
              Output {i + 1}
              <select
                aria-label={"Sort output " + (i + 1)}
                value={s.projectionId}
                onChange={e => modify(i, { projectionId: e.target.value })}
              >
                {options.map(o => (
                  <option key={o.id} value={o.id}>
                    {outputLabel(metadata, o)}
                  </option>
                ))}
              </select>
            </label>
            <label>
              Direction
              <select
                aria-label={"Sort direction " + (i + 1)}
                value={s.descending ? "desc" : "asc"}
                onChange={e => modify(i, { descending: e.target.value === "desc" })}
              >
                <option value="asc">ASC</option>
                <option value="desc">DESC</option>
              </select>
            </label>
            <label>
              NULL position
              <select
                aria-label={"NULL placement " + (i + 1)}
                value={s.nullsFirst ? "first" : "last"}
                onChange={e => modify(i, { nullsFirst: e.target.value === "first" })}
              >
                <option value="first">NULLS FIRST</option>
                <option value="last">NULLS LAST</option>
              </select>
            </label>
            <button
              type="button"
              className="qb-sort-remove"
              aria-label={"Remove sort " + (i + 1)}
              onClick={() => {
                setOrder(all => all.filter((_, j) => i !== j));
                setError("");
              }}
            >
              <Icon name="close" />
            </button>
          </div>
        ))}
        <button
          type="button"
          disabled={order.length >= Math.min(8, options.length)}
          onClick={() => {
            const next = options.find(p => !order.some(s => s.projectionId === p.id));
            if (next) setOrder([...order, { projectionId: next.id, descending: false, nullsFirst: false }]);
          }}
        >
          <Icon name="plus" />
          Add sort
        </button>
      </fieldset>
      <label>
        Row limit
        <input
          aria-label="Row limit"
          type="number"
          min="1"
          max="1000"
          step="1"
          value={limit}
          onChange={e => {
            setLimit(e.target.value);
            setError("");
          }}
        />
        <small>1–1,000 rows</small>
      </label>
    </Form>
  );
}
