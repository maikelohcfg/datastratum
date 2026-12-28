// One catalog for navigation and the list of Markdown sources we publish.
// Each item names a URL, sidebar title and optionally a different source.
export const engines = [
  ["engines/postgresql", "PostgreSQL"], ["engines/mysql", "MySQL"],
  ["engines/mariadb", "MariaDB"], ["engines/sql-server", "SQL Server"],
  ["engines/mongodb", "MongoDB"], ["engines/redis", "Redis"],
  ["engines/valkey", "Valkey"], ["engines/sqlite", "SQLite"],
  ["engines/duckdb", "DuckDB"], ["engines/parquet", "Parquet"],
];

export const sections = [
  ["First steps", [
    ["guide/install", "Install and update"],
    ["getting-started", "Try the sample shop"],
    ["guide/navigation", "Navigate the workbench"],
    ["guide/connections", "Connect to a database"],
  ]],
  ["Engines and files", engines],
  ["Work with data", [
    ["guide/sql-editor", "Write and run SQL"],
    ["guide/table-data", "Browse and edit tables"],
    ["guide/documents-and-keys", "Documents and keys"],
    ["guide/local-files", "Files and local analytics"],
    ["guide/data-movement", "Import, transfer and migrate"],
    ["guide/postgresql-schema", "Schema, backup and admin"],
  ]],
  ["Tools and automation", [
    ["guide/workspaces", "Workspaces, jobs and plugins"],
    ["cli", "Command line", "apps/cli/README.md"],
    ["guide/assistant", "Built-in assistant"],
    ["ai-integrations", "Connect an assistant"],
    ["guide/mcp-clients", "MCP permissions"],
  ]],
  ["Help and reference", [
    ["guide/troubleshooting", "Troubleshooting"],
    ["guide/tasks", "All desktop tasks", "docs/guide/README.md"],
    ["privacy", "Privacy", "PRIVACY.md"],
    ["usage-statistics", "Usage statistics"],
    ["guide/versions", "Versions and updates"],
  ]],
];
export const repository = "https://github.com/maikelohcfg/datastratum";
export const base = "/datastratum/";
export const youtube = "https://www.youtube.com/@DataStratum-desktop";
