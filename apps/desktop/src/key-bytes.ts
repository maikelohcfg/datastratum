export const byteCount = (count: number) => count + (count === 1 ? " byte" : " bytes");
const byteHex = (n: number) => n.toString(16).padStart(2, "0").toUpperCase();
export const hex = (bytes: number[]) => bytes.map(byteHex).join(" ");
export const base64 = (bytes: number[]) => btoa(String.fromCharCode(...bytes));
export const sameBytes = (a: number[], b: number[]) => a.length === b.length && a.every((v, i) => v === b[i]);
export const boundedBytes = (v: unknown): v is number[] => Array.isArray(v) && v.length <= 4096 && v.every(n => Number.isInteger(n) && n >= 0 && n <= 255);
export function escapedKey(bytes: number[]) {
  return bytes.length ? bytes.map(b => b === 92 ? "\\\\" : b >= 32 && b <= 126 ? String.fromCharCode(b) : "\\x" + byteHex(b)).join("") : "Empty key";
}
// Space-only keys and repeated spaces are distinct byte sequences.
export function reviewKey(bytes: number[]) {
  return escapedKey(bytes).replace(/^ +| {2,}| +$/g, spaces => "\\x20".repeat(spaces.length));
}
export function decodedText(bytes: number[]) {
  try { return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(Uint8Array.from(bytes)); }
  catch { return null; }
}

// Textareas normalize CR. Also keep invisible controls and directional marks in byte mode.
export function editableText(bytes: number[]) {
  const text = decodedText(bytes);
  return text !== null && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(text.replace(/[\t\n]/g, "")) ? text : null;
}

export type ByteFormat = "Hex" | "Base64" | "UTF-8";
export const formatBytes = (bytes: number[], mode: ByteFormat) => mode === "UTF-8" ? editableText(bytes) : mode === "Hex" ? hex(bytes) : base64(bytes);
export function replacementBytes(text: string, mode: ByteFormat, empty: boolean): { bytes: number[]; problem?: undefined } | { problem: string; bytes?: undefined } {
  if (empty) return { bytes: [] };
  if (mode === "UTF-8" && text) {
    const bytes = [...new TextEncoder().encode(text)];
    if (bytes.length > 4096) return { problem: "Replacement exceeds 4,096 bytes." };
    return editableText(bytes) === text ? { bytes } : { problem: "Use Hex or Base64 for control characters or invalid text." };
  }
  if (!text.trim()) return { problem: "Enter bytes or select Use empty string." };
  const limit = "Replacement exceeds 4,096 bytes.";
  if (mode === "Hex") {
    if (/[^\da-f\t\n\r ]/i.test(text)) return { problem: "Use hexadecimal digits 0–9 and A–F." };
    const groups = text.trim().split(/[\t\n\r ]+/);
    if (groups.some(part => part.length % 2)) return { problem: "Complete each hexadecimal byte with two digits." };
    const cleaned = groups.join("");
    if (cleaned.length > 8192) return { problem: limit };
    return { bytes: (cleaned.match(/../g) ?? []).map(s => parseInt(s, 16)) };
  }
  if (!/^[A-Za-z\d+/]*={0,2}$/.test(text) || /[\r\n]/.test(text)) return { problem: "Use standard Base64 on one line with padding at the end." };
  if (text.length % 4) return { problem: "Complete the Base64 group and add its required padding." };
  if (text.length > 4 * Math.ceil(4096 / 3)) return { problem: limit };
  try {
    const bytes = Array.from(atob(text), c => c.charCodeAt(0));
    if (base64(bytes) !== text) return { problem: "Use canonical Base64 with zero unused padding bits." };
    return bytes.length > 4096 ? { problem: limit } : { bytes };
  } catch { return { problem: "Enter valid padded Base64." }; }
}
