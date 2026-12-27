export type Command = {
  label: string;
  run: () => void;
  shortcut?: string;
  detail?: string;
  keywords?: string;
  group?: string;
  production?: boolean;
  // Data-derived names must never inherit the behavior of a similarly named command.
  identity?: string;
};

const vocabulary = new Map<string, string>([
  ["home", "start browse data objects dashboard"],
  ["show explorer", "sidebar databases tables collections tree"],
  ["show sql", "open editors queries"],
  ["show activity", "jobs receipts past transfers exports status running cancel"],
  ["new sql", "new query sql editor write run query"],
  ["new sql editor", "new query write run query"],
  ["new query", "new sql editor write run query"],
  ["new connection", "add create setup set up database server login"],
  ["connect to a saved database", "connect reconnect server profile"],
  ["all connections", "saved profiles switch database server login"],
  ["try a sample database", "demo tutorial sqlite shop practice"],
  ["browse tables", "find open table view data rows"],
  ["browse collections", "find open collection mongodb documents"],
  ["browse keys", "find key redis valkey"],
  ["database diagram", "relationships tables diagram erd foreign keys"],
  ["open query history", "recent sql queries statements"],
  ["open private drafts", "saved sql queries drafts"],
  ["open workspace", "portable folder saved queries schedules jobs"],
  ["join duckdb parquet", "local analytics files group chart graph"],
  ["transfer data", "copy move database migration tables"],
  ["saved schema snapshots", "compare diff schema migration plan"],
  ["open saved schema snapshots", "compare diff schema migration plan"],
  ["export", "save download results csv json parquet file"],
  ["import", "load append csv json file"],
  ["ai integrations", "assistant mcp clients pairing grants access revoke"],
  ["export formatters", "extensions plugins formatter packages"],
  ["workbench guide", "help documentation manual F1 tools tasks"],
  ["new table", "create table designer"],
  ["administration", "postgres sessions locks roles"],
  ["results", "show hide output messages"],
]);

function words(value: string) {
  return value.normalize("NFKC").toLowerCase().replace(/[^\p{L}\p{N}\p{M}]+/gu, " ").trim();
}

// A title or whole word takes precedence over a synonym. In particular,
// typing “connect” must never promote “disconnect”, or “export” a plugin.
export function searchCommands(commands: Command[], input: string) {
  const raw = input.trim().toLowerCase();
  if (!raw) return { items: commands, primary: false };
  const query = words(raw);
  const terms = query.split(" ");
  const matches = commands.flatMap(command => {
    const label = words(command.label);
    const fields = [command.label, command.detail, command.keywords];
    const literal = fields.some(value => value?.toLowerCase().includes(raw));
    const aliases = command.identity ? "" : vocabulary.get(label);
    const index = words([label, aliases, command.keywords, command.detail].join(" ")).split(" ");
    const begins = (list: string[]) => terms.every(term => list.some(token => token.startsWith(term)));
    const score = command.label.toLowerCase() === raw || query && label === query ? 0
      : query && label.startsWith(query) ? 1
      : query && begins(label.split(" ")) ? 2
      : query && begins(index) ? 3
      : literal ? 4 : -1;
    if (score < 0) return [];
    // Substring matching is useful for object names, but is misleading for opposite actions.
    if (!command.identity && label.startsWith("disconnect") && "connect".startsWith(query)) return [];
    return [{ command, score }];
  }).sort((a, b) => a.score - b.score);
  // Let the user choose between equally good matches instead of guessing a target.
  const primary = matches.length > 0 && (matches.length === 1 || matches[0].score < matches[1].score);
  return { items: matches.map(match => match.command), primary };
}
