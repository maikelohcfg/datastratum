import type { MongoDocumentSummary } from "../../../packages/contracts/src/index";
import { decode, draftError, encode, scalarKinds, scalarType } from "./mongo-scalar";

export type Op = "equals" | "contains" | "between";
export type Entry = { raw: boolean; kind: string; text: string; upper: string };
const ranges = ["String", "Int32", "Int64", "Double", "Decimal128", "Date"];
export const options = (op: Op) => op === "contains" ? ["String"] : op === "between" ? ranges : scalarKinds.filter(k => k !== "Binary");

export function fieldsOnPage(docs: MongoDocumentSummary[]) {
  const fields = new Map<string, string>();
  for (const doc of docs) {
    for (const { field, nativeType } of doc.cells ?? []) {
      if (fields.has(field) && fields.get(field) !== nativeType) fields.set(field, "Mixed");
      else fields.set(field, nativeType);
    }
  }
  return fields;
}

export function blank(kind: string): Entry {
  return { raw: false, kind, text: kind === "Boolean" ? "false" : "", upper: "" };
}

// Retain exact tokens, binary subtypes and strings that a textarea would
// normalize. An existing filter must survive opening and applying unchanged.
export function asTyped(value: string, upper: string, op: Op): Entry | null {
  try {
    const kind = scalarType(value);
    if (!options(op).includes(kind) || (op === "between" && upper && scalarType(upper) !== kind)) return null;
    const text = decode(value, kind);
    const high = op === "between" && upper ? decode(upper, kind) : "";
    if (/[\r\0]/.test(text + high)) return null;
    return { raw: false, kind, text, upper: high };
  } catch { return null; }
}

export function canonical(text: string, { raw, kind }: Entry) {
  if (raw) return text;
  return encode(text, kind);
}

export function checkEntry(entry: Entry, op: Op, identity: boolean) {
  const value = canonical(entry.text, entry);
  const upper = canonical(entry.upper, entry);
  const check = (raw: string) => {
    if (entry.raw && identity && /^bson:(?:[0-9a-f]{2})+$/i.test(raw) && raw.length <= 8192) return "BSON identity";
    if (!entry.raw) {
      const problem = draftError(raw, entry.kind);
      if (problem) throw new Error(entry.kind === "Date" ? "Use a valid UTC date or signed 64-bit milliseconds." : problem);
    }
    return scalarType(raw);
  };
  const type = check(value);
  if (op === "contains" && type !== "String") throw new Error("Contains uses a BSON string.");
  if (op === "between" && (!ranges.includes(type) || check(upper) !== type)) {
    throw new Error("Use matching BSON number, string or date bounds.");
  }
  return type;
}
