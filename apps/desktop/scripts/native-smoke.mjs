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
 * (50 s at most: a sample, and its sudo retry if it was refused, at 20 s each, then
 * two ps listings at 5 s each); a failed sample prints why. The app's own milestones
 * are on stderr above.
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
      // Say why a sample failed: its exit, its signal (a timeout ends it with SIGTERM) and
      // the first line it wrote, with any folder names removed.
      const why = (result) => {
        const said = `${result.stderr ?? ""}\n${result.stdout ?? ""}`.split("\n")
          .map(line => line.replace(/\/\S*\//g, "").trim()).find(Boolean);
        return `exit ${result.status}, signal ${result.signal}${result.error ? `, ${result.error.code}` : ""}${said ? `: ${said}` : ""}`;
      };
      const wrote = () => { try { return readFileSync(file, "utf8").includes("Call graph:"); } catch { return false; } };
      const argv = [String(pid), "2", "-mayDie", "-file", file];
      let result = run("sample", argv, 20_000);
      if (!wrote()) {
        console.error(`sample wrote no report (${why(result)}).`);
        // GitHub's hosted macOS runners allow sudo without a password; a refused task port
        // is the usual reason, and it fails at once. Never on another machine (GITHUB_ACTIONS
        // alone can be set on a contributor's Mac, where a sudo timestamp would make this
        // run as root), never after a timeout.
        const hostedRunner = process.env.GITHUB_ACTIONS === "true"
          && process.env.RUNNER_ENVIRONMENT === "github-hosted" && process.platform === "darwin";
        if (hostedRunner && result.signal === null && !result.error) {
          result = run("sudo", ["-n", "sample", ...argv], 20_000);
          if (!wrote()) console.error(`sudo sample wrote no report (${why(result)}).`);
        }
      }
      if (!wrote()) {
        // Without a task port: each thread's CPU, state, priority and times, which needs no rights.
        const rows = (run("ps", ["-M", "-p", String(pid)], 5_000).stdout ?? "").split("\n")
          .map(line => line.match(/(\d+\.\d)\s+(\S+)\s+(\d+\S*)\s+(\d+:\d+\.\d+)\s+(\d+:\d+\.\d+)/))
          .filter(Boolean).map(([, cpu, state, priority, system, user]) => `${cpu} ${state} ${priority} ${system} ${user}`);
        console.error(`Threads (cpu state priority system user):\n${rows.join("\n") || "none listed"}`);
        throw new Error("no sample");
      }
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
    } catch (error) {
      if (error?.message !== "no sample") console.error(`The sample could not be read: ${error?.code ?? error?.message}.`);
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
