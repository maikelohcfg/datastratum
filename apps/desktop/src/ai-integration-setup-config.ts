export const assistants = {
  codex: "Codex", claudeCode: "Claude Code", claudeDesktop: "Claude Desktop",
  cursor: "Cursor", vscode: "VS Code", other: "Other MCP client",
};
export type Assistant = keyof typeof assistants;

function localPath(value: unknown): value is string {
  return typeof value === "string" && /^(?:\/|[a-z]:[\\/]|\\\\)/i.test(value)
    && !/[\x00-\x1f\x7f-\x9f\u2028-\u202e\u2066-\u2069]/.test(value);
}

// Only translate the desktop's local STDIO invocation. Never forward arbitrary
// environment fields or turn unrecognized configuration into a shell command.
export function bridgeConfig(configuration: string | null) {
  if (!configuration) return null;
  try {
    const {command, args} = JSON.parse(configuration).mcpServers.datastratum;
    if (!localPath(command) || !/[\\/]datastratum-mcp(?:\.exe)?$/i.test(command) ||
        !Array.isArray(args) || args[0] !== "serve" || args[1] !== "--transport" || args[2] !== "stdio" ||
        !(args.length === 3 || (args.length === 5 && args[3] === "--state-dir" && localPath(args[4])))) return null;
    return {command, args: args as string[]};
  } catch {return null;}
}

export function setupInstructions(app: Assistant, bridge: NonNullable<ReturnType<typeof bridgeConfig>>, localHarness = false) {
  const {command, args} = bridge;
  const windows = !command.startsWith("/");
  const terminal = windows ? "PowerShell 7" : "a Bash or Zsh terminal";
  // PowerShell also recognizes typographic quotes as string delimiters.
  const unsafeShell = windows && [command, ...args].some(s => /[“”‘’‚‛]/.test(s));
  const quote = (s: string) => "'" + s.replaceAll("'", windows ? "''" : "'\\''") + "'";
  const invocation = [command, ...args].map(quote).join(" ");
  const json = JSON.stringify({mcpServers: {datastratum: bridge}}, null, 2);
  const remove = "Remove just the datastratum entry from the same file and restart the assistant.";
  switch (app) {
    case "codex":
      return {
        title: "Codex CLI", step: "Run this once in " + terminal + ", then start a new Codex session. Use /mcp to check the server.",
        command: unsafeShell ? undefined : "codex mcp add datastratum -- " + invocation,
        alternative: "[mcp_servers.datastratum]\ncommand = " + JSON.stringify(command) + "\nargs = " + JSON.stringify(args),
        remove: "Run codex mcp remove datastratum or delete only the [mcp_servers.datastratum] section from the file you edited. Restart Codex.",
      };
    case "claudeCode":
      return {
        title: "Claude Code CLI", step: "Run this in " + terminal + " outside Claude Code. This adds the server to your user settings. Start Claude Code and check /mcp.",
        command: unsafeShell ? undefined : "claude mcp add --transport stdio --scope user datastratum -- " + invocation,
        remove: "Run claude mcp remove --scope user datastratum and restart Claude Code.",
      };
    case "claudeDesktop":
      return {title: "Claude Desktop settings", step: "Open Settings → Developer → Edit Config. Update claude_desktop_config.json, then fully quit and reopen Claude Desktop.", json, remove};
    case "cursor":
      return {title: "Cursor settings", step: "Edit .cursor/mcp.json in your home directory. Save the file, restart Cursor and enable datastratum in MCP settings.", json, remove};
    case "vscode":
      return localHarness
        ? {title: "VS Code legacy settings", step: "For the Local harness, run MCP: Open User Configuration in the Command Palette. Update mcp.json, then start datastratum using MCP: List Servers.",
          json: JSON.stringify({servers: {datastratum: {type: "stdio", ...bridge}}}, null, 2), remove}
        : {title: "Copilot settings", step: "In VS Code, choose Copilot Global. Update mcp-config.json in your Copilot home folder (normally .copilot under your home directory). Restart VS Code and open a local Copilot session.",
          json: JSON.stringify({mcpServers: {datastratum: {type: "stdio", ...bridge}}}, null, 2), remove};
    case "other":
      return {title: "Local MCP settings", step: "Choose a local STDIO server named datastratum. Use the command and separate arguments below, then start the server from the app.", json,
        remove: "Remove the datastratum server in the app’s MCP settings and restart the app."};
  }
}
