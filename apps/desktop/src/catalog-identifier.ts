const whitespaceNames: Record<string, string> = { " ": "space", "\t": "tab", "\n": "line feed", "\r": "carriage return", "\u00a0": "nonbreaking space" };

// Accessibility APIs can collapse the whitespace of distinct quoted identifiers.
export function accessibleIdentifier(name: string): string | undefined {
  const details: string[] = [];
  let offset = 0, points = 0;
  for (const match of name.matchAll(/(\s)\1*/gu)) {
    const [run, character] = match, start = match.index;
    const position = points + Array.from(name.slice(offset, start)).length + 1;
    offset = start + run.length;
    points = position - 1 + run.length;
    if (run === " " && /\S/u.test(name[start - 1] ?? "") && /\S/u.test(name[start + 1] ?? "")) continue;
    const whitespace = whitespaceNames[character] ?? "U+" + character.charCodeAt(0).toString(16).toUpperCase().padStart(4, "0") + " space";
    details.push((run.length === 1 ? whitespace : run.length + " " + whitespace + "s") + " at character " + position);
  }
  return details.length ? name + " · " + details.join(", ") : undefined;
}

// Keep control characters (including bidi controls) from changing the shape or direction
// of a metadata label. Quote strings that could themselves resemble an escaped label.
export function catalogText(value: string) {
  const escape = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}\u00a0\u1680\u2000-\u200a\u202f\u205f\u3000]/gu;
  const quote = !value || value.startsWith('"') || value.startsWith(" ") || value.endsWith(" ") || escape.test(value);
  const text = quote ? JSON.stringify(value).replace(escape, character =>
    "\\u{" + character.codePointAt(0)!.toString(16).toUpperCase() + "}") : value;
  const accessible = accessibleIdentifier(value);
  return {text, label: accessible ? text + accessible.slice(value.length) : text};
}
