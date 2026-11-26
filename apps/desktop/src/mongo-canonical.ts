// Lex the native projection directly. Parsing and serializing JS objects reorders integer-like field names.
export function canonicalTokens(raw: string) {
  if (raw.length > 32000) return null;
  const tokens = raw.match(/"(?:\\.|[^"\\])*"|[{}\[\],:]|[^\s{}\[\],:"]+/g) ?? [];
  return tokens.length <= 3000 ? tokens : null;
}
