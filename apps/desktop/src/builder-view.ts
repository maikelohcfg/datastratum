import type {
  BuilderAggregate,
  BuilderColumnInfo,
  BuilderField,
  BuilderMetadata,
  BuilderProjection,
  FilterOperator,
} from "../../../packages/contracts/src/index";
import { fieldInfo } from "./builder-model";

export const aggregateNames: Record<BuilderAggregate, string> = {
  field: "Field",
  count_rows: "COUNT(*)",
  count: "COUNT",
  sum: "SUM",
  avg: "AVG",
  min: "MIN",
  max: "MAX",
};
export const comparisonNames: Record<FilterOperator, string> = {
  contains: "Contains",
  eq: "=",
  ne: "<>",
  lt: "<",
  le: "<=",
  gt: ">",
  ge: ">=",
  is_null: "IS NULL",
  is_not_null: "IS NOT NULL",
};
export const isNullTest = (op: FilterOperator) => op === "is_null" || op === "is_not_null";
export const fieldKey = (field: BuilderField) => field.side + ":" + field.column;

export function fieldsOf(metadata: BuilderMetadata) {
  return (["source", "target"] as const).flatMap(side => {
    const relation = metadata[side];
    return relation
      ? relation.columns.map(info => ({
          field: { side, column: info.number },
          info,
          table: relation.name,
        }))
      : [];
  });
}
export function fieldText(metadata: BuilderMetadata, field: BuilderField) {
  return (field.side === "source" ? "s." : "r.") + (fieldInfo(metadata, field)?.name ?? "Unavailable column");
}
export function expressionText(metadata: BuilderMetadata, item: BuilderProjection) {
  const field = item.field ? fieldText(metadata, item.field) : "";
  if (item.aggregate === "field") return field;
  if (item.aggregate === "count_rows") return aggregateNames.count_rows;
  return aggregateNames[item.aggregate] + "(" + field + ")";
}
export function sortable(metadata: BuilderMetadata, item: BuilderProjection) {
  return item.aggregate !== "field" || (!!item.field && !!fieldInfo(metadata, item.field)?.comparable);
}
export function fieldSymbol(column?: BuilderColumnInfo) {
  if (column?.aggregates.includes("sum")) return "#";
  return column && /^(?:text|varchar|character|bpchar|name)/i.test(column.nativeType) ? "Aa" : "·";
}
