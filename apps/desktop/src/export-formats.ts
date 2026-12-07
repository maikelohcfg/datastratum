import type {
  ExportFormat,
  FilterOperator,
  TableDataInfo,
  TableQuery,
} from "../../../packages/contracts/src/index";
import type { IconName } from "./icons";
import type { Target } from "./native";
import { valueLabel } from "./table-values";

export type ExportSource = { target: Target; table: TableDataInfo; query: TableQuery };

type FormatGuide = {
  name: string;
  extension: string;
  icon: IconName;
  subtitle: string;
  heading: string;
  fields: [string, string][];
};

export const formatGuides: Record<ExportFormat, FormatGuide> = {
  spreadsheet_csv: {
    name: "Spreadsheet CSV",
    extension: ".csv",
    icon: "table",
    subtitle: "For spreadsheets",
    heading: "UTF-8 · Comma separated · Column headers",
    fields: [
      ["Formula protection", "Formula-like headers and text start with an added apostrophe."],
      ["Numbers", "Numeric columns retain their exact exported values."],
      ["NULL / empty text", 'Unquoted empty field / quoted empty field ("").'],
    ],
  },
  csv: {
    name: "CSV",
    extension: ".csv",
    icon: "table",
    subtitle: "Exact data exchange",
    heading: "UTF-8 · Comma separated · Column headers",
    fields: [
      ["Text", "Keeps original headers and values. Spreadsheet apps may evaluate them as formulas."],
      ["NULL / empty text", 'Unquoted empty field / quoted empty field ("").'],
      ["Numbers", "Integers and exact decimals use text."],
      ["Timestamps", "Timestamps with a time zone are written in UTC."],
    ],
  },
  json: {
    name: "JSON",
    extension: ".json",
    icon: "json",
    subtitle: "Row objects",
    heading: "UTF-8 · One JSON array of row objects",
    fields: [
      ["NULL / empty text", 'JSON null / empty string ("").'],
      ["Numbers", "bigint and exact numeric values use strings."],
      ["Timestamps", "Timestamps with a time zone use UTC strings."],
    ],
  },
  parquet: {
    name: "Parquet",
    extension: ".parquet",
    icon: "columns",
    subtitle: "Typed columns",
    heading: "Typed schema · Columnar row groups",
    fields: [
      ["NULL / empty text", "Null value / present, zero-length UTF-8 string."],
      ["Numbers", "bigint uses INT64. Supported fixed-scale numerics use DECIMAL."],
      ["Timestamps", "UTC-adjusted microseconds for timestamps with a time zone."],
    ],
  },
};

const operators: Record<FilterOperator, string> = {
  contains: "Contains",
  eq: "=",
  ne: "≠",
  lt: "<",
  le: "≤",
  gt: ">",
  ge: "≥",
  is_null: "IS NULL",
  is_not_null: "IS NOT NULL",
};

export function filterLabels({ table, query }: ExportSource) {
  return query.filters.map(f => {
    const column = table.columns.find(c => c.number === f.column);
    return [column?.name ?? "Column " + f.column, operators[f.operator], f.value ? valueLabel(f.value) : ""]
      .filter(Boolean)
      .join(" ");
  });
}

export function exactCount(text: string) {
  if (!/^\d+$/.test(text)) return "Unavailable";
  return BigInt(text).toLocaleString();
}

export function byteSize(text: string | null) {
  if (text === null) return "Pending";
  if (!/^\d+$/.test(text)) return "Unavailable";
  const bytes = BigInt(text);
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let unit = 0,
    divisor = 1n;
  while (unit < units.length - 1 && bytes >= divisor * 1024n) {
    unit++;
    divisor *= 1024n;
  }
  if (!unit) return bytes.toLocaleString() + " B";
  const hundredths = (bytes * 100n + divisor / 2n) / divisor;
  return `${hundredths / 100n}.${(hundredths % 100n).toString().padStart(2, "0")} ${units[unit]}`;
}
