import type {
  BuilderColumnInfo,
  BuilderField,
  BuilderJoin,
  BuilderMetadata,
  BuilderProjection,
  BuilderQuery,
  FilterOperator,
  Value,
} from "../../../packages/contracts/src/index";

export type DraftProjection = BuilderProjection & { id: string };
export type DraftFilter = { id: string; field: BuilderField; operator: FilterOperator; value: string };
export type DraftSort = { projectionId: string; descending: boolean; nullsFirst: boolean };
export type BuilderDraft = {
  join: BuilderJoin | null;
  projections: DraftProjection[];
  filters: DraftFilter[];
  order: DraftSort[];
  grouped: boolean;
  limit: number;
};

export function emptyDraft(): BuilderDraft {
  return { join: null, projections: [], filters: [], order: [], grouped: false, limit: 100 };
}

export function fieldInfo(metadata: BuilderMetadata | null, field: BuilderField | null) {
  if (!metadata || !field) return undefined;
  const relation = field.side === "source" ? metadata.source : metadata.target;
  return relation?.columns.find(column => column.number === field.column);
}

export function outputLabel(metadata: BuilderMetadata | null, projection: DraftProjection) {
  if (projection.alias !== null) return projection.alias;
  if (projection.aggregate === "count_rows") return "count_rows";
  const name = fieldInfo(metadata, projection.field)?.name ?? "";
  return projection.aggregate === "field" ? name : name && projection.aggregate + "_" + name;
}

function unary(operator: FilterOperator) {
  return operator === "is_null" || operator === "is_not_null";
}

function typedValue(column: BuilderColumnInfo, raw: string): Value {
  const type = column.nativeType;
  const input = raw.trim();
  if (type === "boolean") {
    if (/^(true|t|yes|on|1)$/i.test(input)) return { kind: "bool", value: true };
    if (/^(false|f|no|off|0)$/i.test(input)) return { kind: "bool", value: false };
    throw new Error("Enter a PostgreSQL boolean value.");
  }
  if (["smallint", "integer", "bigint", "oid"].includes(type)) {
    if (!/^[+-]?\d+$/.test(input)) throw new Error("Enter a whole number for " + type + ".");
    const bounds: Record<string, [bigint, bigint]> = {
      smallint: [-32768n, 32767n],
      integer: [-2147483648n, 2147483647n],
      bigint: [-9223372036854775808n, 9223372036854775807n],
      oid: [0n, 4294967295n],
    };
    const value = BigInt(input);
    const [min, max] = bounds[type];
    if (value < min || value > max) throw new Error("This value is outside the range of " + type + ".");
    return { kind: type === "oid" ? "uint64" : "int64", value: input };
  }
  if (/^numeric(?:\(|$)/.test(type) || type === "real" || type === "double precision") {
    if (
      !/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:e[+-]?\d+)?$/i.test(input) &&
      !/^(?:nan|[+-]?infinity)$/i.test(input)
    ) {
      throw new Error("Enter a numeric value for " + type + ".");
    }
    return { kind: type.startsWith("numeric") ? "decimal" : "float", value: input };
  }
  if (type === "bytea") {
    if (!/^\\x(?:[0-9a-f]{2})*$/i.test(input))
      throw new Error("Enter a hexadecimal bytea value beginning with \\x.");
    return { kind: "bytes", value: Array.from(input.slice(2).match(/../g) ?? [], pair => parseInt(pair, 16)) };
  }
  if (type === "uuid") {
    if (!input) throw new Error("Enter a UUID.");
    return { kind: "uuid", value: input };
  }
  if (type === "date" || /^time(?:stamp)?(?:\(|\s|$)/.test(type)) {
    if (!input) throw new Error("Enter a value for " + type + ".");
    return { kind: "temporal", value: input };
  }
  return { kind: "text", value: raw };
}

export function filterError(metadata: BuilderMetadata | null, filter: DraftFilter): string | null {
  const column = fieldInfo(metadata, filter.field);
  if (!column) return "Choose a visible filter column.";
  if (unary(filter.operator)) return null;
  if (!column.comparable) return "Only NULL conditions are available for this column.";
  if (filter.value.includes("\0")) return "PostgreSQL values cannot contain a zero byte.";
  if (filter.value.length > 65536 || new TextEncoder().encode(filter.value).length > 65536) {
    return "Filter values can use up to 64 KiB.";
  }
  try {
    typedValue(column, filter.value);
    return null;
  } catch (failure) {
    return failure instanceof Error ? failure.message : "Enter a value of the column's type.";
  }
}

export function queryFor(metadata: BuilderMetadata, draft: BuilderDraft): BuilderQuery {
  if (!draft.projections.length) throw new Error("Add an output column to preview the query.");
  if (draft.projections.length > 64 || draft.filters.length > 16 || draft.order.length > 8) {
    throw new Error("Choose up to 64 outputs, 16 filters and 8 sorts.");
  }
  if (!Number.isInteger(draft.limit) || draft.limit < 1 || draft.limit > 1000) {
    throw new Error("Enter a row limit from 1 to 1,000.");
  }
  if ((draft.join?.foreignKey ?? null) !== metadata.foreignKey) throw new Error("Reload this relationship.");
  const names = new Set<string>();
  const ids = new Set<string>();
  const projections = draft.projections.map(projection => {
    const { id, field, alias, aggregate } = projection;
    const column = fieldInfo(metadata, field);
    if (!id || ids.has(id)) throw new Error("Choose distinct output positions.");
    ids.add(id);
    if (aggregate === "count_rows" ? field !== null : !column)
      throw new Error("Choose a visible output field.");
    if (aggregate !== "field" && !draft.grouped) throw new Error("Enable grouping to use aggregates.");
    if (aggregate === "field" && draft.grouped && !column?.comparable) {
      throw new Error("Choose a comparable column as a group key.");
    }
    if (aggregate !== "field" && aggregate !== "count_rows" && !column?.aggregates.includes(aggregate)) {
      throw new Error("Choose an aggregate supported by this column.");
    }
    const label = outputLabel(metadata, projection);
    if (
      !label ||
      label.length > 63 ||
      label.includes("\0") ||
      new TextEncoder().encode(label).length > 63 ||
      names.has(label)
    ) {
      throw new Error("Give each output a distinct name of 1–63 UTF-8 bytes.");
    }
    names.add(label);
    return { aggregate, field, alias };
  });
  const filters = draft.filters.map(filter => {
    const error = filterError(metadata, filter);
    if (error) throw new Error(error);
    return {
      field: filter.field,
      operator: filter.operator,
      value: unary(filter.operator) ? null : typedValue(fieldInfo(metadata, filter.field)!, filter.value),
    };
  });
  const sorted = new Set<string>();
  const order = draft.order.map(sort => {
    const index = draft.projections.findIndex(p => p.id === sort.projectionId);
    const selected = draft.projections[index];
    if (
      !selected ||
      sorted.has(selected.id) ||
      (selected.aggregate === "field" && !fieldInfo(metadata, selected.field)?.comparable)
    ) {
      throw new Error("Choose a distinct sortable output for each sort.");
    }
    sorted.add(selected.id);
    return { projection: index + 1, descending: sort.descending, nullsFirst: sort.nullsFirst };
  });
  return { join: draft.join, projections, filters, order, grouped: draft.grouped, limit: draft.limit };
}

export function changeRelationship(draft: BuilderDraft, join: BuilderJoin | null): BuilderDraft {
  if ((draft.join?.foreignKey ?? null) === (join?.foreignKey ?? null)) return { ...draft, join };
  const projections = draft.projections.filter(p => p.field?.side !== "target");
  const ids = new Set(projections.map(p => p.id));
  return {
    ...draft,
    join,
    projections,
    filters: draft.filters.filter(f => f.field.side !== "target"),
    order: draft.order.filter(s => ids.has(s.projectionId)),
  };
}

export function sameRelationship(old: BuilderMetadata, next: BuilderMetadata, id: number) {
  const before = old.relationships.find(r => r.id === id);
  const after = next.relationships.find(r => r.id === id);
  return (
    !!before &&
    !!after &&
    before.name === after.name &&
    before.targetSchema === after.targetSchema &&
    before.targetTable === after.targetTable &&
    before.columns.length === after.columns.length &&
    before.columns.every((p, i) => {
      const q = after.columns[i];
      return (
        p.source === q.source &&
        p.target === q.target &&
        p.sourceName === q.sourceName &&
        p.targetName === q.targetName
      );
    })
  );
}

export function reconcileDraft(
  draft: BuilderDraft,
  prior: BuilderMetadata | null,
  metadata: BuilderMetadata,
): BuilderDraft {
  const current =
    metadata.foreignKey === (draft.join?.foreignKey ?? null) ? draft : changeRelationship(draft, null);
  const visible = (field: BuilderField) => {
    const next = fieldInfo(metadata, field);
    const previous = fieldInfo(prior, field);
    if (!next || (previous && (previous.name !== next.name || previous.nativeType !== next.nativeType)))
      return undefined;
    return next;
  };
  const projections = current.projections.filter(p => {
    if (!p.field) return p.aggregate === "count_rows";
    const column = visible(p.field);
    return (
      !!column &&
      (p.aggregate === "field"
        ? !current.grouped || column.comparable
        : column.aggregates.includes(p.aggregate))
    );
  });
  const filters = current.filters.filter(f => {
    const column = visible(f.field);
    return !!column && (unary(f.operator) || column.comparable);
  });
  const sortable = new Set(
    projections.filter(p => p.aggregate !== "field" || fieldInfo(metadata, p.field)?.comparable).map(p => p.id),
  );
  const order = current.order.filter(s => sortable.has(s.projectionId));
  return { ...current, projections, filters, order };
}
