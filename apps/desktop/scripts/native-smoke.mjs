import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";

const [binary, ...args] = process.argv.slice(2);
const connected = ["--fixture", "--connect-env"].includes(args[0]);
const mongo = connected && args.length === 3 && args[1] === "--engine" && args[2] === "mongodb";
if (!binary || (args.length && !(connected && args.length === 1) && !mongo)) {
  console.error("Pass the executable path and optionally --fixture or --connect-env, followed by --engine mongodb for MongoDB.");
  process.exit(1);
}

const smokeReadyCode = 42;
const timeoutMs = 45_000;
const child = spawn(resolve(binary), ["--smoke-test", ...args], { stdio: "inherit" });
// Once the timeout fires the smoke has failed, even if the app signals readiness while it
// is being diagnosed: the exit handler then reports the failure, never the success line.
let timedOut = false;
const timeout = setTimeout(() => {
  timedOut = true;
  process.exitCode = 1;
  console.error("Timed out waiting for the native WebView and React readiness handshake.");
  try {
    diagnose(child.pid);
  } catch {
    console.error("The diagnosis failed.");
  } finally {
    child.kill("SIGKILL");
  }
}, timeoutMs);

/**
 * Before the kill: what the stuck app is doing, so one CI run tells a page that never
 * asked from a host that never answered or an exit that hung. Best effort and bounded
 * (about 20 s at most); a missing tool prints nothing. The app's own milestones are on
 * stderr above.
 */
function diagnose(pid) {
  if (!pid) return;
  const run = (command, argv, ms) => spawnSync(command, argv, { encoding: "utf8", timeout: ms, maxBuffer: 32 << 20 });
  const processes = (argv) => {
    // The app, its children and any WebKit helper (launchd starts the macOS ones).
    const listed = run("ps", argv, 5_000).stdout ?? "";
    // The last column is the command, which on macOS is a full path and may hold spaces.
    const fields = process.platform === "linux" ? 5 : 4;
    const rows = listed.split("\n").map(line => line.trim().split(/\s+/)).filter(row => row.length > fields)
      .map(row => [...row.slice(0, fields), row.slice(fields).join(" ")]);
    // Elapsed time is [[days-]hours:]minutes:seconds; a helper started before the app is not its own.
    const seconds = (elapsed) => elapsed.split(/[-:]/).map(Number).reverse().reduce((sum, n, at) => sum + n * [1, 60, 3600, 86400][at], 0);
    const app = rows.find(row => row[0] === String(pid));
    const lines = rows.filter(row => row === app || row[1] === String(pid)
      || (/WebKit/i.test(row.at(-1)) && (!app || seconds(row[3]) <= seconds(app[3]))))
      .map(row => [...row.slice(0, -1), basename(row.at(-1))].join(" "));
    console.error(`Processes (pid ppid state elapsed${process.platform === "linux" ? " wchan" : ""} name):\n${lines.join("\n") || "none found"}`);
  };
  if (process.platform === "darwin") {
    const folder = mkdtempSync(join(tmpdir(), "ds-smoke-sample-"));
    try {
      const file = join(folder, "sample.txt");
      run("sample", [String(pid), "2", "-mayDie", "-file", file], 15_000);
      const report = readFileSync(file, "utf8").split("\n");
      const graph = report.indexOf("Call graph:");
      const threads = report.slice(graph + 1).findIndex(line => !line.startsWith("    "));
      const calls = report.slice(graph + 1, graph + 1 + (threads < 0 ? report.length : threads));
      const heads = calls.map((line, at) => [line, at]).filter(([line]) => /^ {4}\d+ Thread_/.test(line));
      const main = heads.length ? calls.slice(0, heads[1]?.[1] ?? calls.length) : [];
      const top = report.slice(report.findIndex(line => line.startsWith("Sort by top of stack")));
      console.error(["Main thread, sampled for 2 s:", ...main.slice(0, 120),
        "Other threads:", ...heads.slice(1).map(([line]) => line),
        ...top.slice(0, top.findIndex((line, at) => at > 0 && !line.trim()) + 1 || 40)].join("\n"));
    } catch {
      console.error("The app could not be sampled.");
    } finally {
      rmSync(folder, { recursive: true, force: true });
    }
    processes(["-A", "-o", "pid=,ppid=,stat=,etime=,comm="]);
  } else if (process.platform === "linux") {
    processes(["-e", "-o", "pid=,ppid=,stat=,etime=,wchan:32=,comm="]);
  }
}

child.once("error", (error) => {
  clearTimeout(timeout);
  console.error(error.message);
  process.exitCode = 1;
});

child.once("exit", (code, signal) => {
  clearTimeout(timeout);
  if (code === smokeReadyCode && !timedOut) {
    if (mongo) console.log("The workbench displayed a real MongoDB collection and confirmed its native session.");
    else if (connected) console.log("The workbench displayed a real PostgreSQL object and confirmed its native session.");
    else console.log("The packaged WebView mounted React and signalled the Rust host.");
    return;
  }
  console.error(`Native smoke failed (exit ${code}, signal ${signal}${timedOut ? ", after the timeout" : ""}).`);
  process.exitCode = 1;
});
