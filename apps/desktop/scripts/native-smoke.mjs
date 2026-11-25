import { spawn } from "node:child_process";
import { resolve } from "node:path";

const [binary, ...args] = process.argv.slice(2);
if (!binary || (args.length && (args.length !== 1 || !["--fixture", "--connect-env"].includes(args[0])))) {
  console.error("Pass the executable path and optionally --fixture or --connect-env.");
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
    console.log(args.length
      ? "The workbench displayed a real PostgreSQL object and confirmed its native session."
      : "The packaged WebView mounted React and signalled the Rust host.");
    return;
  }
  console.error(`Native smoke failed (exit ${code}, signal ${signal}).`);
  process.exitCode = 1;
});
