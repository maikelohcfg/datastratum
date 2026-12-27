// Keep Markdown usable both on GitHub and on Pages. Only publish the curated
// catalog and referenced, project-owned screenshots. Never copy the repo root.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join, posix } from "node:path";
import { sections, repository } from "../../site/pages.mjs";

const version = JSON.parse(readFileSync("package.json", "utf8")).version;
const release = process.env.DOCS_RELEASE;
if (release && release !== "v" + version) throw new Error("The tag must match the app version.");
const ref = release || "main";
const pages = new Map(sections.flatMap(([, items]) => items.map(([slug, , source = "docs/" + slug + ".md"]) => [source, slug])));
const out = "site/generated";
rmSync(out, { recursive: true, force: true });
mkdirSync(out + "/public/images", { recursive: true });
copyFileSync("apps/desktop/src/brand/datastratum-icon.svg", out + "/public/icon.svg");
writeFileSync(out + "/index.md", "---\nlayout: page\ntitle: User guide\n---\n\n<GuideHome />\n");

function screenshot(name, alt) {
  for (const theme of ["light", "dark"]) {
    const file = name + "-" + theme + ".png";
    copyFileSync("docs/images/" + file, out + "/public/images/" + file);
  }
  // Reserve space before lazy images load, so deep links stay on their heading.
  const png = readFileSync("docs/images/" + name + "-light.png");
  const width = png.readUInt32BE(16), height = png.readUInt32BE(20);
  return `<GuideShot name="${name}" alt="${alt}" :width="${width}" :height="${height}" />`;
}

function versions() {
  // Older releases always have their own Markdown at the immutable tag, even
  // if they predate Pages. Never label an unreleased main build as published.
  const tags = execFileSync("git", ["tag", "--merged", "HEAD", "--sort=-version:refname"], { encoding: "utf8" })
    .split("\n").filter(tag => /^v\d+\.\d+\.\d+$/.test(tag));
  return tags.map(tag => "- **" + tag + "** · [User guide](" + repository + "/tree/" + tag +
    "/docs/guide) · [Release notes and downloads](" + repository + "/releases/tag/" + tag + ")").join("\n");
}

for (const [source, slug] of pages) {
  let md = readFileSync(source, "utf8");
  md = md.replace(/\]\(([^()\s]+)\)/g, (original, target) => {
    if (/^(?:#|[a-z]+:)/i.test(target)) return original;
    const [file, part] = target.split("#");
    const path = posix.normalize(posix.join(posix.dirname(source), file));
    const destination = pages.has(path) ? "/" + pages.get(path) + ".md" : repository + "/blob/" + ref + "/" + path;
    return "](" + destination + (part ? "#" + part : "") + ")";
  });
  md = md.replace(/<picture>[^]*?<\/picture>/g, block => {
    const match = block.match(/<img src="(?:\.\.\/)*(?:docs\/)?images\/([a-z0-9-]+)-light\.png"[^>]*alt="([^"]+)"/);
    if (!match || !block.includes("/" + match[1] + "-dark.png")) throw new Error("Invalid guide image in " + source);
    return screenshot(match[1], match[2]);
  });
  if (slug === "guide/versions") md += "\n" + versions() + "\n";
  const target = join(out, slug + ".md");
  mkdirSync(dirname(target), { recursive: true });
  writeFileSync(target, md);
}
console.log("Prepared " + pages.size + " guide pages from " + ref);
