// Tauri expects a target-suffixed executable when it bundles a sidecar.
// Stage the matching Rust binaries before launching the desktop build or dev server.
import { spawnSync } from "node:child_process";
import { copyFileSync, mkdirSync, renameSync } from "node:fs";
import { randomUUID } from "node:crypto";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { bundleOptions, linuxDependencies } from "./linux-package.mjs";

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

if (["dev", "build", "bundle"].includes(args[0]) && !options.some(a => ["--help", "-h", "--version", "-V"].includes(a))) {
  const host = /^host: (\S+)$/m.exec(run("rustc", ["-vV"], root, true))[1];
  const target = option("--target", "-t") ?? host;
  const runner = option("--runner", "-r") ?? "cargo";
  const release = args[0] === "dev" ? options.includes("--release") : !options.some(a => ["--debug", "-d"].includes(a));
  const profile = release ? "release" : "debug";
  const names = ["datastratum-mcp", "datastratum"];
  const staging = "../../../target/mcp-sidecars/" + profile;
  mkdirSync(path.resolve(desktop, "src-tauri", staging), {recursive: true});
  const suffix = target.includes("windows") ? ".exe" : "";
  const triples = target === "universal-apple-darwin" ? ["aarch64-apple-darwin", "x86_64-apple-darwin"] : [target];
  const built = triples.map(triple => {
    const cross = triple !== host || option("--target", "-t");
    const flags = ["--locked", ...(cargoArgs.includes("--offline") ? ["--offline"] : [])];
    const stdout = run(runner, ["build", "-p", "datastratum-mcp-bridge", "-p", "datastratum-cli", "--bins",
      "--message-format=json-render-diagnostics", ...flags, ...(release ? ["--release"] : []),
      ...(cross ? ["--target", triple] : [])], root, true);
    return stdout.trim().split("\n").filter(line => line.startsWith("{")).map(line => JSON.parse(line));
  });
  function executable(artifacts, name) {
    const exe = artifacts.find(a => a.reason === "compiler-artifact" && a.target.name === name && a.executable)?.executable;
    if (!exe) throw new Error("Cargo did not report the " + name + " executable.");
    return exe;
  }
  const stems = names.map(name => {
    const stem = staging + "/" + name;
    const staged = path.resolve(desktop, "src-tauri", stem + "-" + target + suffix);
    const executables = built.map(artifacts => executable(artifacts, name));
    const partial = staged + "." + randomUUID();
    if (executables.length === 1) copyFileSync(executables[0], partial);
    else run("lipo", ["-create", ...executables, "-output", partial]);
    renameSync(partial, staged);
    return stem;
  });
  const bundle = {externalBin: stems};
  if (args[0] !== "dev") {
    // Vite writes the renderer's third-party notices beside the built assets.
    // Ship them as readable files too. Development runs have no built renderer.
    bundle.resources = Object.fromEntries(["third-party-licenses.md", "monaco-third-party-notices.txt",
      "sql-format-worker-licenses.txt"].map(name => ["../dist/" + name, name]));
  }
  if (release && target.endsWith("-apple-darwin") && target !== "universal-apple-darwin") {
    // Upstream distributes a universal DuckDB. Ship only the slice this app can load.
    run("python3", ["scripts/prepare_duckdb.py", "--target", target, ...(cargoArgs.includes("--offline") ? ["--offline"] : [])]);
    const library = "../../../target/duckdb-runtime/" + target + "/libduckdb.dylib";
    const output = path.resolve(desktop, "src-tauri", library);
    mkdirSync(path.dirname(output), {recursive:true});
    const partial = output + "." + randomUUID();
    const architecture = target.startsWith("aarch64-") ? "arm64" : "x86_64";
    run("lipo", [path.join(root, "target/duckdb-runtime/macos/libduckdb.dylib"), "-thin", architecture, "-output", partial]);
    renameSync(partial, output);
    bundle.macOS = {frameworks: [library]};
  }
  if (/^(x86_64|aarch64)-unknown-linux-gnu$/.test(target) &&
      ["build", "bundle"].includes(args[0]) && !options.includes("--no-bundle")) {
    // Link once, then package those exact binaries. The dependency can differ
    // between an Ubuntu CI build and a local build in the Debian smoke image.
    if (args[0] === "build") {
      const build = ["build", "--no-bundle", ...options.slice(1), "--config", JSON.stringify({bundle})];
      if (split !== -1) build.push("--", ...cargoArgs);
      run(process.execPath, [cli, ...build], desktop);
    }
    const binDir = path.dirname(executable(built[0], names[0]));
    const tauri = path.join(desktop, "src-tauri");
    bundle.linux = linuxDependencies(tauri, [
      path.join(binDir, "datastratum-desktop"),
      ...stems.map(stem => path.resolve(tauri, stem + "-" + target)),
      path.join(root, "target/duckdb-runtime/linux/libduckdb.so"),
    ]);
    args.splice(0, args.length, "bundle", ...bundleOptions(options));
  }
  const cargo = args.indexOf("--");
  args.splice(cargo === -1 ? args.length : cargo, 0, "--config", JSON.stringify({bundle}));
}

run(process.execPath, [cli, ...args], desktop);
