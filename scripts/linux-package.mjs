// The build machine can run a newer glibc than the oldest one the binaries need.
// Read version requests from the linked files, including the two companion tools.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import path from "node:path";

export function glibcRequirement(info) {
  let provider;
  let highest;
  for (const line of info.split("\n")) {
    const file = /\bFile: (\S+)/.exec(line);
    if (file) provider = file[1];
    const version = /\bName: GLIBC_(\d+(?:\.\d+)+)\b/.exec(line)?.[1];
    if (!version || !provider) continue;
    if (!highest || version.localeCompare(highest.version, "en", { numeric: true }) > 0) {
      highest = { provider, version };
    }
  }
  if (!highest) throw new Error("Cannot determine the glibc requirement for this Linux package.");
  return highest;
}

export function linuxDependencies(directory, binaries) {
  const read = file => JSON.parse(readFileSync(path.join(directory, file), "utf8")).bundle.linux;
  const { deb } = read("tauri.conf.json");
  const { rpm } = read("tauri.linux.conf.json");
  const info = execFileSync("readelf", ["--version-info", "--wide", ...binaries], {
    encoding: "utf8", env: { ...process.env, LC_ALL: "C" }, maxBuffer: 32 * 1024 * 1024,
  });
  const { provider, version } = glibcRequirement(info);
  console.log(`Linux packages require glibc ${version} or newer.`);
  return {
    deb: { depends: [...deb.depends, `libc6 (>= ${version})`] },
    rpm: { depends: [...rpm.depends, `${provider}(GLIBC_${version})(64bit)`] },
  };
}

// "tauri bundle" reuses the build's target, features, format and configuration.
// It does not accept a Cargo runner or the arguments after "--".
export function bundleOptions(options) {
  const flags = [];
  for (let i = 1; i < options.length; i++) {
    const flag = options[i];
    if (flag === "--runner" || flag === "-r") { i++; continue; }
    if (/^(--runner=|-r.)/.test(flag) || flag === "--ignore-version-mismatches") continue;
    flags.push(flag);
  }
  return flags;
}
