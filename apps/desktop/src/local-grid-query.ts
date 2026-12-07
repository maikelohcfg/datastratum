import type { Value } from "../../../packages/contracts/src/index";
import {gridValueKind, type GridValueKind} from "./grid-edit-controls";

export function localFilterValue({nativeType}: {nativeType: string}, text: string, sqlite = false): Value | null {
  const type = nativeType.trim().toUpperCase();
  const kind = gridValueKind(nativeType);
  if (kind === "boolean") return /^(?:true|false)$/i.test(text) ? {kind: "bool", value: text.toLowerCase() === "true"} : null;
  if (type === "BLOB") {
    const hex = text.replace(/^\\x/i, "");
    return /^(?:[0-9a-f]{2})*$/i.test(hex)
      ? {kind: "bytes", value: (hex.match(/../g) ?? []).map(pair => Number.parseInt(pair, 16))}
      : null;
  }
  if (kind === "integer" || /^(?:U?HUGEINT|BIGNUM|TINYINT|UTINYINT|USMALLINT|UINTEGER|UBIGINT)$/.test(type)) {
    if (!/^[+-]?\d+$/.test(text)) return null;
    if (!sqlite) return {kind: "text", value: text};
    try {
      const value = BigInt(text);
      return BigInt.asIntN(64, value) === value ? {kind: "int64", value: value.toString()} : null;
    } catch { return null; }
  }
  if (kind === "decimal") {
    if (!/^[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(text)) return null;
    return sqlite ? {kind: "float", value: text} : {kind: "decimal", value: text};
  }
  return {kind: "text", value: text};
}

export function sqliteEditKind(type: string, value: Value | null): GridValueKind {
  const declared = gridValueKind(type);
  if (type.toUpperCase().includes("BOOL")) return "boolean";
  if (value?.kind === "int64") return "integer";
  if (value?.kind === "float") return "decimal";
  if (value?.kind === "text" && (declared === "integer" || declared === "decimal")) return "text";
  return declared;
}
