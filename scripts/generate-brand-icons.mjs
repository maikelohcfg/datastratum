import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const root = new URL("../", import.meta.url);
const brand = new URL("apps/desktop/src/brand/", root);
const icons = new URL("apps/desktop/src-tauri/icons/", root);
const mark = readFileSync(new URL("datastratum-mark.svg", brand), "utf8");
const dimensions = mark.match(/viewBox="0 0 (\d+) (\d+)"/);
const outline = mark.match(/<path d="([^"]+)"\s*\/>/);
if (!dimensions || !outline) throw new Error("The DataStratum mark must contain a viewBox and a single path.");

const tileSize = 48;
const x = (tileSize - Number(dimensions[1])) / 2;
const y = (tileSize - Number(dimensions[2])) / 2;
const launcher = `<!-- Generated from datastratum-mark.svg by scripts/generate-brand-icons.mjs. -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${tileSize} ${tileSize}">
  <rect width="${tileSize}" height="${tileSize}" rx="11" fill="#14244A"/>
  <path d="${outline[1]}" transform="translate(${x} ${y})" fill="#BCD3FF"/>
</svg>
`;

const check = process.argv.includes("--check");
function publish(target, content) {
  if (!check) writeFileSync(target, content);
  else if (!readFileSync(target).equals(content)) {
    console.error(`Regenerate ${fileURLToPath(target)}`);
    process.exitCode = 1;
  }
}

function orderIcnsElements(icon) {
  const headerSize = 8;
  if (icon.toString("ascii", 0, 4) !== "icns" || icon.readUInt32BE(4) !== icon.length) {
    throw new Error("Tauri generated an invalid ICNS header.");
  }
  const elements = [];
  for (let offset = headerSize; offset < icon.length;) {
    const size = icon.readUInt32BE(offset + 4);
    if (size < headerSize || offset + size > icon.length) throw new Error("Tauri generated an invalid ICNS element.");
    elements.push(icon.subarray(offset, offset + size));
    offset += size;
  }
  // Tauri uses a map for these records, so record order can change on each run.
  elements.sort((left, right) => Buffer.compare(left.subarray(0, 4), right.subarray(0, 4)));
  return Buffer.concat([icon.subarray(0, headerSize), ...elements]);
}

const temp = mkdtempSync(join(tmpdir(), "datastratum-icons-"));
try {
  const source = join(temp, "datastratum-icon.svg");
  writeFileSync(source, launcher);

  const tauri = fileURLToPath(new URL("scripts/tauri.mjs", root));
  for (const options of [[], ["--png", "16"]]) {
    const result = spawnSync(process.execPath, [tauri, "icon", source, "--output", temp, ...options], { encoding: "utf8" });
    if (result.error) throw result.error;
    if (result.status !== 0) throw new Error(result.stderr || "Tauri icon generation failed.");
  }

  publish(new URL("datastratum-icon.svg", brand), Buffer.from(launcher));
  for (const name of ["16x16.png", "32x32.png", "64x64.png", "128x128.png", "128x128@2x.png", "icon.png", "icon.ico"]) {
    publish(new URL(name, icons), readFileSync(join(temp, name)));
  }
  publish(new URL("icon.icns", icons), orderIcnsElements(readFileSync(join(temp, "icon.icns"))));
} finally {
  rmSync(temp, { recursive: true, force: true });
}
