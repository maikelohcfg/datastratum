import test from "node:test";
import assert from "node:assert/strict";
import { bundleOptions, glibcRequirement } from "./linux-package.mjs";

test("the highest numeric import across executables determines the runtime", () => {
  const result = glibcRequirement(`
    File: /tmp/datastratum-desktop
    000000: Version: 1 File: libc.so.6 Cnt: 2
    0x0010: Name: GLIBC_2.9 Flags: none Version: 3
    0x0020: Name: GLIBC_2.3.4 Flags: none Version: 4
    File: /tmp/datastratum-mcp
    000000: Version: 1 File: libc.so.6 Cnt: 2
    0x0010: Name: GLIBC_2.39 Flags: none Version: 13
    0x0020: Name: GLIBC_ABI_DT_RELR Flags: none Version: 14
    0x0030: Version: 1 File: libstdc++.so.6 Cnt: 1
    0x0040: Name: GLIBCXX_3.4.31 Flags: none Version: 15`);
  assert.deepEqual(result, { provider: "libc.so.6", version: "2.39" });
});

test("the RPM dependency names the actual provider of the newest version", () => {
  const info = "Version: 1 File: libc.so.6 Cnt: 1\nName: GLIBC_2.3\nVersion: 1 File: libm.so.6 Cnt: 1\nName: GLIBC_2.3.4";
  assert.deepEqual(glibcRequirement(info), { provider: "libm.so.6", version: "2.3.4" });
  assert.throws(() => glibcRequirement("No version information found"), /Cannot determine/);
});

test("the second phase keeps format, feature and target choices and drops build-only options", () => {
  const flags = ["--ci", "--bundles", "deb,rpm", "-t", "x86_64-unknown-linux-gnu", "-f", "fixtures", "--config", "custom.json"];
  for (const runner of [["--runner", "cargo"], ["-r", "cargo"], ["--runner=cargo"], ["-rcargo"]]) {
    assert.deepEqual(bundleOptions(["build", ...runner, "--ignore-version-mismatches", ...flags]), flags);
  }
});
