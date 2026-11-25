import type {
  TableDataInfo,
  TableFieldEdit,
  TableQuery,
  TableStagedChange,
  Value,
} from "../../../packages/contracts/src/index";

export const initialTableQuery: TableQuery = { filters: [], order: [], limit: 100 };
export const actionNames = { insert: "Insert", update: "Update", delete: "Delete" };

export function postgresInput(value: Value): string | null {
  switch (value.kind) {
    case "null":
      return null;
    case "bool":
      return String(value.value);
    case "bytes":
    case "native_binary":
      return "\\x" + value.value.map(n => n.toString(16).padStart(2, "0")).join("");
    default:
      return value.value;
  }
}

export function valueLabel(value: Value, full = false): string {
  if (value.kind === "null") return "SQL NULL";
  if (value.kind === "bool") return String(value.value);
  if (value.kind === "bytes" || value.kind === "native_binary") {
    if (!value.value.length) return "0 bytes";
    const bytes = full ? value.value : value.value.slice(0, 18);
    return (
      bytes.map(n => n.toString(16).padStart(2, "0").toUpperCase()).join(" ") +
      (bytes.length < value.value.length ? " …" : "")
    );
  }
  return textLabel(value.value, full);
}

export function textLabel(value: string | null, full = false) {
  if (value === null) return "SQL NULL";
  if (!value.length) return "Empty text";
  return full || value.length <= 120 ? value : value.slice(0, 120) + "…";
}

export function identityLabel(table: TableDataInfo, values: Value[] | null, fields: TableFieldEdit[] = []) {
  const pieces = table.keyColumns.flatMap(number => {
    const index = table.columns.findIndex(c => c.number === number);
    if (index < 0) return [];
    const field = fields.find(f => f.column === number);
    const value = values?.[index];
    return [
      table.columns[index].name +
        " = " +
        (value ? valueLabel(value) : field ? textLabel(field.value) : "database default"),
    ];
  });
  return pieces.join(", ") || "Row identity unavailable";
}

export function changeSummary(table: TableDataInfo, change: TableStagedChange) {
  if (change.action === "delete") return "Delete the captured row";
  if (!change.fields.length) return "Use database defaults";
  const field = change.fields[0];
  const index = table.columns.findIndex(c => c.number === field.column);
  const original = change.original?.[index];
  return (
    (table.columns[index]?.name ?? "Column") +
    " · " +
    (original ? valueLabel(original) + " → " : "") +
    textLabel(field.value) +
    (change.fields.length > 1 ? " · +" + (change.fields.length - 1) + " more" : "")
  );
}

export function tableError(error: unknown) {
  if (
    typeof error === "object" &&
    error !== null &&
    "kind" in error &&
    (error.kind === "session_closed" || error.kind === "read_failed") &&
    "message" in error &&
    typeof error.message === "string"
  ) {
    return error.message.slice(0, 800);
  }
  return typeof error === "string" && error.trim()
    ? error.slice(0, 800)
    : error instanceof Error && error.message
      ? error.message.slice(0, 800)
      : "The native table session did not return a usable response.";
}
