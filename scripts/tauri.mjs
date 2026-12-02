// Tauri expects a target-suffixed executable when it bundles a sidecar.
// Stage the matching Rust binary before launching the desktop build or dev server.
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, renameSync } from "node:fs";
import { randomUUID } from "node:crypto";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const desktop = path.join(root, "apps", "desktop");
const cli = path.join(desktop, "node_modules", "@tauri-apps", "cli", "tauri.js");
const args = process.argv.slice(2);
const split = args.indexOf("--");
const options = split === -1 ? args : args.slice(0, split);
const cargoArgs = split === -1 ? [] : args.slice(split + 1);

function run(program, argv, cwd = root, capture = false) {
  const result = spawnSync(program, argv, {
    cwd, maxBuffer: 64 * 1024 * 1024, encoding: "utf8", stdio: capture ? ["ignore", "pipe", "inherit"] : "inherit",
  });
  if (result.error) throw result.error;
  if (result.status !== 0) process.exit(result.status ?? 1);
  return result.stdout;
}

function option(long, short) {
  for (const [i, arg] of options.entries()) {
    if (arg === long || arg === short) return options[i + 1];
    if (arg.startsWith(long + "=")) return arg.slice(long.length + 1);
  }
}

if (["dev", "build", "bundle"].includes(args[0]) && !options.some(a => ["--help", "-h"].includes(a))) {
  const host = /^host: (\S+)$/m.exec(run("rustc", ["-vV"], root, true))[1];
  const target = option("--target", "-t") ?? host;
  const runner = option("--runner", "-r") ?? "cargo";
  const release = args[0] === "dev" ? options.includes("--release") : !options.some(a => ["--debug", "-d"].includes(a));
  const profile = release ? "release" : "debug";
  const stem = "../../../target/mcp-sidecars/" + profile + "/datastratum-mcp";
  const stage = path.resolve(desktop, "src-tauri", stem);
  mkdirSync(path.dirname(stage), {recursive: true});
  const suffix = target.includes("windows") ? ".exe" : "";
  const triples = target === "universal-apple-darwin" ? ["aarch64-apple-darwin", "x86_64-apple-darwin"] : [target];
  const outputs = triples.map(triple => {
    const cross = triple !== host || option("--target", "-t");
    const flags = ["--locked", ...(cargoArgs.includes("--offline") ? ["--offline"] : [])];
    const stdout = run(runner, ["build", "-p", "datastratum-mcp-bridge", "--bin", "datastratum-mcp",
      "--message-format=json-render-diagnostics", ...flags, ...(release ? ["--release"] : []),
      ...(cross ? ["--target", triple] : [])], root, true);
    const artifacts = stdout.trim().split("\n").filter(line => line.startsWith("{")).map(line => JSON.parse(line));
    const exe = artifacts.find(a => a.reason === "compiler-artifact" && a.target.name === "datastratum-mcp" && a.executable)?.executable;
    if (!exe) throw new Error("Cargo did not report the MCP bridge executable.");
    return exe;
  });
  const staged = stage + "-" + target + suffix;
  const partial = staged + "." + randomUUID();
  if (outputs.length === 1) copyFileSync(outputs[0], partial);
  else run("lipo", ["-create", ...outputs, "-output", partial]);
  renameSync(partial, staged);
  args.splice(split === -1 ? args.length : split, 0, "--config", JSON.stringify({bundle: {externalBin: [stem]}}));
}

run(process.execPath, [cli, ...args], desktop);
