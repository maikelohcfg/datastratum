import { spawn } from "node:child_process";
import { resolve } from "node:path";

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
const timeout = setTimeout(() => {
  console.error("Timed out waiting for the native WebView and React readiness handshake.");
  child.kill("SIGKILL");
}, timeoutMs);

child.once("error", (error) => {
  clearTimeout(timeout);
  console.error(error.message);
  process.exitCode = 1;
});

child.once("exit", (code, signal) => {
  clearTimeout(timeout);
  if (code === smokeReadyCode) {
    if (mongo) console.log("The workbench displayed a real MongoDB collection and confirmed its native session.");
    else if (connected) console.log("The workbench displayed a real PostgreSQL object and confirmed its native session.");
    else console.log("The packaged WebView mounted React and signalled the Rust host.");
    return;
  }
  console.error(`Native smoke failed (exit ${code}, signal ${signal}).`);
  process.exitCode = 1;
});
