import { spawnSync } from "node:child_process";
import { arch, cpus, platform, release, totalmem } from "node:os";
import { resolve } from "node:path";

const [path, option] = process.argv.slice(2);
if (!path || (option !== undefined && option !== "--raw")) {
  throw new Error("Usage: node ipc-benchmark.mjs <native-ipc executable> [--raw]");
}
const executable = resolve(path);
const combinations = [["narrow", "json"], ["wide", "binary"], ["narrow", "binary"], ["wide", "json"]];
const launches = [];
const rounds = 3;
for (let round = 0; round < rounds; round++) {
  for (let i = 0; i < combinations.length; i++) {
    const [shape, transport] = combinations[(i + round) % combinations.length];
    const args = ["--ipc-benchmark", shape, transport];
    const mac = platform() === "darwin";
    const child = spawnSync(mac ? "/usr/bin/time" : executable, mac ? ["-l", executable, ...args] : args, {
      encoding: "utf8", maxBuffer: 1024 * 1024, timeout: 45_000, windowsHide: true,
    });
    if (child.error || child.status !== 0) {
      throw new Error(shape + "/" + transport + " failed: " + (child.error || child.stderr || "no native report"));
    }
    const line = child.stdout.split("\n").find((text) => text.startsWith("DATASTRATUM_IPC "));
    if (!line) throw new Error("native benchmark did not attest to the WebView samples");
    const data = JSON.parse(line.slice("DATASTRATUM_IPC ".length));
    if (data.settings.shape !== shape || data.settings.transport !== transport ||
        data.report.samples.length !== data.settings.repeats + 1) throw new Error("unexpected report");
    const rss = child.stderr.match(/(\d+)\s+maximum resident set size/);
    launches.push({ round, ...data, hostPeakRssBytes: rss ? Number(rss[1]) : null });
  }
}

function percentile(values, fraction) {
  const ordered = [...values].sort((a, b) => a - b);
  return ordered[Math.ceil(fraction * ordered.length) - 1];
}
function rounded(number) { return Number(number.toFixed(3)); }

const results = combinations.map(([shape, transport]) => {
  const cases = launches.filter((run) => run.settings.shape === shape && run.settings.transport === transport);
  const first = cases.map((run) => run.report.samples[0].decodedMs);
  const warm = cases.flatMap((run) => run.report.samples.slice(1));
  const bytes = warm.map((sample) => sample.bytes);
  const decoded = warm.map((sample) => sample.decodedMs);
  const rss = cases.map((run) => run.hostPeakRssBytes).filter((value) => value !== null);
  return {
    shape, transport, firstSamples: first.length, repeatedSamples: warm.length,
    payloadBytes: [Math.min(...bytes), Math.max(...bytes)],
    firstDecodedMs: first, firstMedianMs: rounded(percentile(first, 0.5)),
    repeatedReceiveMedianMs: rounded(percentile(warm.map((sample) => sample.receivedMs), 0.5)),
    repeatedDecodedMedianMs: rounded(percentile(decoded, 0.5)),
    repeatedDecodedP95Ms: rounded(percentile(decoded, 0.95)),
    decodedMiBPerSecond: rounded(bytes.reduce((a, b) => a + b) / 1048576 / (decoded.reduce((a, b) => a + b) / 1000)),
    hostPeakRssMiB: rss.length ? rounded(Math.max(...rss) / 1048576) : null,
  };
});
const environment = { platform: platform(), release: release(), arch: arch(), cpu: cpus()[0]?.model,
  memoryGiB: rounded(totalmem() / 2 ** 30), userAgent: launches[0].report.userAgent };
console.log(JSON.stringify({ environment, results, ...(option === "--raw" ? { launches } : {}) }, null, 2));
