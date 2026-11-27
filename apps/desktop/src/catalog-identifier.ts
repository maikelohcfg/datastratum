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

// PostgreSQL quotes these keywords in object identifiers. Includes the
// non-unreserved entries from the PostgreSQL 16 and 18 parser keyword tables.
const pgIdentifierKeywords = new Set(`all analyse analyze and any array as asc asymmetric authorization between bigint binary bit boolean both
case cast char character check coalesce collate collation column concurrently constraint create cross
current_catalog current_date current_role current_schema current_time current_timestamp current_user dec
decimal default deferrable desc distinct do else end except exists extract false fetch float for foreign
freeze from full grant greatest group grouping having ilike in initially inner inout int integer
intersect interval into is isnull join json json_array json_arrayagg json_exists json_object
json_objectagg json_query json_scalar json_serialize json_table json_value lateral leading least left
like limit localtime localtimestamp merge_action national natural nchar none normalize not notnull null
nullif numeric offset on only or order out outer overlaps overlay placing position precision primary
real references returning right row select session_user setof similar smallint some substring symmetric
system_user table tablesample then time timestamp to trailing treat trim true union unique user using
values varchar variadic verbose when where window with xmlattributes xmlconcat xmlelement xmlexists
xmlforest xmlnamespaces xmlparse xmlpi xmlroot xmlserialize xmltable`.split(/\s+/u));

export function displayPgIdentifier(name: string) {
  if (/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(name)) return catalogText(name).text;
  return /^[a-z_][a-z0-9_]*$/.test(name) && !pgIdentifierKeywords.has(name) ? name : '"' + name.replaceAll('"', '""') + '"';
}
