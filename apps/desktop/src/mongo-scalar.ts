const encoder = new TextEncoder();
const integer = (value: unknown, low: bigint, high: bigint) =>
  typeof value === "string" && /^(?:0|-?[1-9]\d*)$/.test(value) && BigInt(value) >= low && BigInt(value) <= high;
const int64 = (value: unknown) => integer(value, -9223372036854775808n, 9223372036854775807n);
const shape = (value: unknown, keys: string[]): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).length === keys.length
    && keys.every(key => Object.hasOwn(value, key));

// bson 2.x serializes finite doubles without an exponent and keeps ".0"
// on integers. Normalize spelling only when no significant digit is lost.
function expandedDouble(text: string): string | null {
  const match = /^([+-]?)(\d+(?:\.\d*)?|\.\d+)(?:[Ee]([+-]?\d+))?$/.exec(text);
  if (!match) return null;
  const exponent = Number(match[3] ?? "0");
  if (Math.abs(exponent) > 1024) return null;
  const [whole, fraction = ""] = match[2].split(".");
  const digits = whole + fraction;
  const point = whole.length + exponent;
  const left = (point <= 0 ? "" : digits.slice(0, point).padEnd(point, "0")).replace(/^0+/, "");
  const right = ("0".repeat(Math.max(-point, 0)) + digits.slice(Math.max(point, 0))).replace(/0+$/, "");
  return (match[1] === "-" ? "-" : "") + (left || "0") + "." + (right || "0");
}

function doubleText(text: string) {
  if (["NaN", "Infinity", "-Infinity"].includes(text)) return text;
  const exact = expandedDouble(text), value = Number(text);
  if (!exact || !Number.isFinite(value) || (value && Math.abs(value) < 2.2250738585072014e-308)) return null;
  const roundTrip = expandedDouble(Object.is(value, -0) ? "-0" : String(value));
  return exact === roundTrip ? exact : null;
}

export function fieldLabel(name: string) {
  if (name && name === name.trim() && !/["\\]|\s{2}|\p{C}/u.test(name)) return name;
  return JSON.stringify(name).replace(/[\p{Cf}\p{Z}]/gu, c =>
    c.split("").map(unit => "\\u" + unit.charCodeAt(0).toString(16).padStart(4, "0")).join(""));
}

export function scalarType(raw: string) {
  if (!raw.trim()) throw new Error("Enter one canonical Extended JSON scalar.");
  if (encoder.encode(raw).length > 8192) throw new Error("Use at most 8 KiB for the canonical value.");
  let value;
  try { value = JSON.parse(raw); } catch { throw new Error("Enter valid JSON. Enclose string values in double quotes."); }
  if (value === null) return "Null";
  if (typeof value === "boolean") return "Boolean";
  if (typeof value === "string") return "String";
  if (typeof value === "number") throw new Error('Use a tagged BSON number, such as {"$numberInt":"1"}.');
  if (Array.isArray(value) || Object.keys(value).length !== 1) throw new Error("Enter a single scalar value.");
  const names = new Set<string>();
  for (const token of raw.matchAll(/("(?:\\.|[^"\\])*")\s*:/g)) {
    const name = JSON.parse(token[1]);
    if (names.has(name)) throw new Error("Enter each canonical BSON property once.");
    names.add(name);
  }
  const [tag] = Object.keys(value), body = value[tag];
  switch (tag) {
    case "$oid": if (typeof body === "string" && /^[a-f\d]{24}$/.test(body)) return "ObjectId"; break;
    case "$numberInt": if (integer(body, -2147483648n, 2147483647n)) return "Int32"; break;
    case "$numberLong": if (int64(body)) return "Int64"; break;
    case "$date": if (shape(body, ["$numberLong"]) && int64(body.$numberLong)) return "Date"; break;
    case "$numberDouble":
      if (typeof body === "string" && doubleText(body) === body) return "Double";
      throw new Error("Use an exact Double in canonical form, for example 1.0 or 0.5. For more precision use Decimal128.");
    case "$numberDecimal":
      if (typeof body === "string" && /^(?:[+-]?(?:\d+(?:\.\d*)?|\.\d+)(?:[Ee][+-]?\d+)?|[+-]?Infinity|NaN)$/.test(body)) {
        return "Decimal128";
      }
      break;
    case "$binary":
      if (shape(body, ["base64", "subType"]) && typeof body.subType === "string" && /^[\da-f]{2}$/.test(body.subType)
        && typeof body.base64 === "string" && /^(?:[A-Za-z\d+/]{4})*(?:[A-Za-z\d+/]{2}==|[A-Za-z\d+/]{3}=)?$/.test(body.base64)
        && btoa(atob(body.base64)) === body.base64) return "Binary";
      break;
    default: throw new Error("This tag is outside the supported BSON scalar types.");
  }
  throw new Error("Check the canonical value for " + tag + ".");
}

const tags: Record<string, string> = {
  Int32: "$numberInt", Int64: "$numberLong", Double: "$numberDouble",
  Decimal128: "$numberDecimal", ObjectId: "$oid",
};
export const scalarKinds = ["String", "Boolean", "Int32", "Int64", "Double", "Decimal128", "Date", "ObjectId", "Binary", "Null"];

function milliseconds(text: string) {
  // Only allow unambiguous UTC dates. Preserve signed 64-bit epoch input as text.
  if (!/^\d{4}-\d{2}-\d{2}(?:T\d\d:\d\d:\d\d(?:\.\d{3})?Z)?$/.test(text)) return text;
  const normalized = text.length === 10 ? text + "T00:00:00.000Z" : text.length === 20 ? text.slice(0,-1) + ".000Z" : text;
  const date = new Date(normalized);
  if (!Number.isFinite(date.getTime()) || date.toISOString() !== normalized) return text;
  return String(date.getTime());
}

export function decode(text: string, type: string) {
  if (type === "Date") {
    const raw = String(JSON.parse(text).$date.$numberLong);
    const date = new Date(Number(raw));
    // Only display a timestamp if it round-trips exactly through our UTC parser.
    if (Number.isFinite(date.getTime()) && milliseconds(date.toISOString()) === raw) return date.toISOString();
    return raw;
  }
  if (type === "Boolean") return text.trim();
  if (tags[type]) return String(JSON.parse(text)[tags[type]]);
  if (type === "String") return String(JSON.parse(text));
  return text;
}

export function encode(value: string, type: string) {
  if (type === "Date") return JSON.stringify({ $date: { $numberLong: milliseconds(value) } });
  if (type === "ObjectId") return JSON.stringify({ $oid: value.toLowerCase() });
  if (type === "Double") return JSON.stringify({ $numberDouble: doubleText(value) ?? value });
  if (tags[type]) return JSON.stringify({ [tags[type]]: value });
  if (type === "String") return JSON.stringify(value);
  if (type === "Null") return "null";
  return value;
}

export function draftError(entered: string, type: string) {
  try { if (scalarType(entered) === type) return ""; }
  catch (error) {
    if (type === "ObjectId") return "Enter 24 hexadecimal characters for an ObjectId.";
    if (type === "Date") return "Use a UTC date (YYYY-MM-DD), a UTC time ending in Z or signed 64-bit milliseconds.";
    if (type === "Int32" || type === "Int64") return "Enter a valid " + type + " integer.";
    if (error instanceof Error) return error.message;
  }
  return "Enter a valid " + type + " value.";
}
