import type { Command } from "./command-search";
import type { HomeConnection, LocalFileKind } from "./workbench-home";
import type { ExplorerAction } from "./workspace-documents";

type Tools = {
  menu: (command: string) => void;
  file?: (format: LocalFileKind) => void;
  home: HomeConnection | null;
  postgres: boolean;
  scope: string;
  open: (action: ExplorerAction) => void;
  migrate: () => void;
};

// These are navigation destinations. Always enter the existing connection,
// review or editor flow. No database operation is submitted by the launcher.
export function workbenchTools({ menu, file, home, postgres, scope, open, migrate }: Tools): Command[] {
  const items: Command[] = [];
  const add = (group: string, label: string, detail: string, run: () => void, keywords?: string) =>
    items.push({ group, label, detail, run, keywords });
  const here = scope || "Current connection";
  if (home) {
    const keys = home.icon === "keys";
    const documents = home.icon === "collection";
    const parquet = home.icon === "file";
    if (!home.database && !keys) {
      add(here, "Choose a database", "Select a database on this server.", () => menu("browse-current"));
    } else {
      if (keys && home.browse) add(here, "Browse keys", "Scan one batch in this database. Search, add or edit a key.", home.browse);
      else if (parquet && home.browse) add(here, "Browse data", "Open this Parquet file’s rows.", home.browse);
      else add(here, documents ? "Browse collections" : "Find a table",
        documents ? "Find a collection and open its documents." : "Find tables and views, then open their rows.",
        () => menu("browse-current"), "browse open table data rows find collections documents");
      if (home.newSql) add(here, "New SQL", "Open an editor for this database.", home.newSql);
      add(here, "Database diagram", keys ? "Explore key prefixes." : documents ? "Explore collection fields." :
        "See objects and relationships.", () => open({ kind: "diagram" }), "file collections keyspace");
      if (postgres) {
        add(here, "Query history", "Find previous queries or manage history.", () => open({ kind: "history" }), "recent statements");
        add(here, "Private drafts", "Reopen saved SQL on this device.", () => open({ kind: "drafts" }), "saved queries");
        add(here, "Database overview", "View PostgreSQL details and database tools.", () => open({ kind: "database" }));
        add(here, "Administration", "Inspect PostgreSQL activity, sessions and locks.", () => open({ kind: "administration" }));
        add(here, "Backup & restore", "Choose an archive or prepare a PostgreSQL backup.", () => open({ kind: "backup" }), "pg_dump pg_restore");
      }
    }
  }
  add("Connections and files", "Find data", "Search loaded objects across open connections.", () => menu("find-data"), "find object tables collections files");
  add("Connections and files", "All connections", "Switch connections or open a local file.", () => menu("connections"));
  add("Connections and files", "New connection", "Choose an engine and enter its connection details.", () => menu("new-connection"));
  if (file) {
    add("Connections and files", "Open SQLite file…", "Start with read-only access.", () => file("sqlite"));
    add("Connections and files", "Open DuckDB file…", "Choose an analytical database.", () => file("database"));
    add("Connections and files", "Open Parquet file…", "Preview rows or query a local file.", () => file("parquet"));
  }
  add("Connections and files", "Try a sample database", "Explore a temporary shop on this device.", () => menu("sample"));
  add("Data and activity", "Transfer data…", "Review a copy between databases.", () => menu("transfer"));
  add("Data and activity", "Migrate database…", "Choose databases, review steps or check a migration receipt.", migrate);
  add("Data and activity", "Show activity", "Check export jobs, transfer receipts and pending reviews.", () => menu("activity"));
  add("Data and activity", "Join DuckDB & Parquet", "Join local data and chart grouped totals.", () => menu("analytics"));
  add("Data and activity", "Saved schema snapshots", "Compare PostgreSQL schemas or plan a migration.", () => menu("snapshots"));
  add("Workspace and integrations", "Open workspace…", "Open a folder with saved queries and jobs.", () => menu("open-workspace"));
  add("Workspace and integrations", "Export formatters", "Manage optional formatter plugins.", () => menu("formatters"));
  add("Workspace and integrations", "AI integrations", "Pair assistants and review or revoke their access.", () => menu("mcp"));
  return items;
}
