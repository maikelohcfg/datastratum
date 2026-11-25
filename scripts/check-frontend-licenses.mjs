import { readFileSync } from "node:fs";

// Exact SPDX expressions reviewed for the runtime packages in the lockfile.
const accepted = new Set(["MIT", "Apache-2.0", "Apache-2.0 OR MIT", "MIT OR Apache-2.0"]);
const inventory = JSON.parse(readFileSync(0, "utf8"));
let checked = 0;
for (const [license, packages] of Object.entries(inventory)) {
  if (!Array.isArray(packages) || packages.length === 0) {
    throw new Error("pnpm did not return a license inventory. Run a frozen install first.");
  }
  for (const pkg of packages) {
    if (!pkg.name || !Array.isArray(pkg.versions) || !pkg.versions.length) {
      throw new Error("Incomplete runtime dependency license record");
    }
    if (!accepted.has(license) || pkg.license !== license) {
      throw new Error(`License review required for ${pkg.name} ${pkg.versions.join(", ")} (${license})`);
    }
    checked++;
  }
}
if (checked === 0) throw new Error("Runtime license inventory was empty");
console.log(`Verified license expressions for ${checked} runtime packages.`);
